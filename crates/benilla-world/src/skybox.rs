//! The skyboxes: authored sky M2s drawn over or instead of the `Light.dbc` gradient dome, camera
//! anchored at the far depth ([`crate::sky_order`]) through the ordinary M2 material lane
//! ([`M2BatchMaterials::skybox`]).
//!
//! 12340 keeps three blend skies, filled each frame from the area-light blend (`0x7f3230`) with a
//! seen WMO's MOSB sky overwriting slot 0 (`0x7f31c0`), and one override sky, the ghost's. The sky
//! render (`0x7f09b0`) draws them in that order; a non-combining sky above 0.99 hides the celestial
//! pass, and the glares fade by the strongest sky's weight (`0x7ef6e0`).
//!
//! Each sky is a whole animated M2 on its own scene clock, which runs only while the sky renders;
//! a flag-`0x1` sky is pinned to the time of day (`0x7ecf20`). This lane evaluates the model on the
//! CPU ([`benilla_formats::SkyRig`]) and writes positions, coordinates, tint and alpha itself.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, MeshTag, PrimitiveTopology};
use bevy::prelude::*;

use crate::model_render::{M2BatchMaterials, SkyboxBatch};
use crate::view::WorldCamera;
use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_assets::materials::WowModelMaterial;
use benilla_assets::WmoModel;
use benilla_assets::{LockRecover, WorldAssets};
use benilla_formats::{RenderSubmesh, SkyRig, SkyboxDraw};

/// The MOGP/MOGI group flag asking for the root's MOSB sky; the loader keeps the MOGP copy in
/// `WmoGroupNav::flags`.
const SHOW_SKYBOX: u32 = 0x40000;

/// The draw rungs, blend slots 0 to 2 then the override sky, each its own pipeline-key integer so
/// the skies stack in the sky render's order (`0x7f09b0`).
pub const SKY_RUNGS: usize = 4;
/// The override sky's rung, drawn last.
const OVERRIDE_RUNG: usize = 3;

/// A sky above this weight hides the celestial pass and restarts the draw list (`0.99000001f`).
const FULL_WEIGHT: f32 = 0.99;

/// One sky the frame asks for, at a weight.
#[derive(Clone, Debug, PartialEq)]
pub struct SkyboxSlot {
    /// The model's chain path; empty for an unnamed record's null sky, which holds its slot.
    pub path: String,
    pub weight: f32,
    /// The record's [`benilla_formats::SKYBOX_FLAG_COMBINE`] bit; clear for the WMO and ghost sky.
    pub combine: bool,
    /// The record's `Flags`, kept on the model when first built (`0x7f30c0`).
    pub flags: u32,
}

impl SkyboxSlot {
    fn from_draw(d: &SkyboxDraw) -> Self {
        Self {
            path: d.path.clone(),
            weight: d.weight,
            combine: d.combines(),
            flags: d.flags,
        }
    }

    /// A named model, not a null sky.
    fn is_sky(&self) -> bool {
        !self.path.is_empty()
    }
}

/// The skies this frame asks for, after the blend (`0x7f3230`) and the WMO overwrite (`0x7f31c0`).
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub struct CameraSkybox {
    /// The three blend skies, `None` for a cleared slot.
    pub blend: [Option<SkyboxSlot>; 3],
    /// The override (ghost) sky.
    pub over: Option<SkyboxSlot>,
}

impl CameraSkybox {
    /// The sky render's draws with their rungs (`0x7f09b0`): the blend skies unless the override is
    /// at full weight, then the override; a weightless or null sky draws nothing (`0x7f08c0`).
    pub fn draws(&self) -> Vec<(usize, &SkyboxSlot)> {
        let mut out = Vec::with_capacity(SKY_RUNGS);
        let over_full = self
            .over
            .as_ref()
            .is_some_and(|o| o.is_sky() && o.weight >= 1.0);
        if !over_full {
            for (rung, slot) in self.blend.iter().enumerate() {
                if let Some(s) = slot.as_ref().filter(|s| s.is_sky() && s.weight > 0.0) {
                    out.push((rung, s));
                }
            }
        }
        if let Some(o) = self.over.as_ref().filter(|o| o.is_sky() && o.weight > 0.0) {
            out.push((OVERRIDE_RUNG, o));
        }
        out
    }

    /// Every named sky the frame holds, drawn or not: the ones the sky render syncs.
    fn held(&self) -> impl Iterator<Item = &SkyboxSlot> {
        self.blend
            .iter()
            .flatten()
            .chain(self.over.iter())
            .filter(|s| s.is_sky())
    }

    /// The model leaves of what draws, `+`-joined, for the debug panel and the census; `None` for
    /// the gradient dome alone.
    pub fn summary(&self) -> Option<String> {
        let parts: Vec<String> = self
            .draws()
            .iter()
            .map(|(_, s)| {
                let leaf = s.path.rsplit('\\').next().unwrap_or(&s.path);
                format!("{leaf} w {:.2}", s.weight)
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join(" + "))
    }
}

/// What the skies do to the celestial pass this frame.
#[derive(Resource, Default, PartialEq)]
pub struct SkyboxWeight {
    /// The celestial pass is off (`0x7f09b0`): a drawable non-combining sky above 0.99.
    hides: bool,
    /// The glare fade's weight (`0x7ef6e0`): the override sky's, else the strongest blend sky's.
    glare: f32,
}

impl SkyboxWeight {
    /// Whether a sky replaces the whole celestial pass: stars, sun disc, both moons, gradient band
    /// and cloud dome. Below it they draw under the sky.
    pub fn replaces_celestial(&self) -> bool {
        self.hides
    }

    /// The glares' skybox fade: their target takes `(1 − w)`.
    pub fn glare_weight(&self) -> f32 {
        self.glare
    }
}

/// The sky scene's clock in seconds, advanced only while the sky renders (`0x7f09b0`); frozen at 0
/// for a deterministic capture.
#[derive(Resource, Default)]
struct SkyScene {
    now: f64,
}

/// One built sky model, shared by every slot that names its path.
struct SkyModel {
    rig: SkyRig,
    /// The `LightSkybox` flags of the request that first built it, kept for every later one.
    flags: u32,
    /// The scene clock when created: the global sequences' attach time.
    born: f64,
    /// The armed sequence's clock: `base_ms` at scene time `base_at`, advancing at `speed`.
    /// Created playing from 0 at speed 1; a time-of-day sync reseeks and slows it.
    base_ms: f64,
    base_at: f64,
    speed: f64,
    /// The sync's last minute of day, 0 at creation (`0x7ecf20`).
    last_minutes: u32,
    /// GPU skin palette `(slot, base)` allocated in [`crate::rig_palette::RigPalettes`] when the
    /// sky has moving bones, so skinned sky batches animate on the GPU (`WOW_RIG_SKIN`) without
    /// mutating mesh assets.
    rig_slot: Option<(u16, u32)>,
    /// Reusable scratch buffer for Bevy-space bone rows uploaded to `RigPalettes`.
    bone_rows: Vec<[[f32; 4]; 3]>,
    parts: Vec<Entity>,
}

impl SkyModel {
    /// The armed sequence's band time and the global-sequence cursor, in seconds, at `now`.
    fn clocks(&self, now: f64) -> (f32, f64) {
        let anim_ms = self.base_ms + (now - self.base_at) * 1000.0 * self.speed;
        (
            benilla_formats::sky_band_time(&self.rig, anim_ms / 1000.0),
            now - self.born,
        )
    }
}

/// Built skies by path; `None` is a failed or batchless load, never retried.
#[derive(Resource, Default)]
struct SkyModels(HashMap<String, Option<SkyModel>>);

impl SkyModels {
    /// Loaded with something to draw.
    fn drawable(&self, path: &str) -> bool {
        self.0.get(path).is_some_and(Option::is_some)
    }
}

/// GPU `MatAnimTable` slot indices for one skybox batch (`0` = static / unused).
#[derive(Default, Clone, Copy)]
struct SkyAnimSlots {
    uv0_t: u16,
    uv0_aff: u16,
    uv1_t: u16,
    uv1_aff: u16,
    rgb: u16,
}

impl SkyAnimSlots {
    fn as_tuple(self) -> (u16, u16, u16, u16, u16) {
        (self.uv0_t, self.uv0_aff, self.uv1_t, self.uv1_aff, self.rgb)
    }
}

/// One batch of a built sky model.
#[derive(Component)]
struct SkyboxPart {
    path: String,
    sub: Arc<RenderSubmesh>,
    /// The authored batch order + 1; the rung is added at material build.
    order: u16,
    texture: Option<Handle<Image>>,
    texture2: Option<Handle<Image>>,
    /// The batch's combiner with stage 1's transform taken out: this lane writes stage 1's
    /// coordinates through [`crate::mat_anim_table::MatAnimTable`], so the material must not fold
    /// a seed in again.
    combiner: Option<benilla_formats::Combiner>,
    /// The material pair per rung, built on first draw there.
    mats: [Option<SkyboxBatch>; SKY_RUNGS],
    /// `MatAnimTable` slots driving UV0, UV1 and RGB tint on the GPU.
    anim_slots: SkyAnimSlots,
}

/// [`CameraSkybox`] is settled after this set; the dome's gate runs after it, so the two backdrops
/// agree within a frame.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SkyboxResolve;

/// Resolves the wanted skies, builds them on first need, animates and shows them, and pins them to
/// the camera.
pub(crate) struct SkyboxPlugin;

impl Plugin for SkyboxPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CameraSkybox>()
            .init_resource::<SkyboxWeight>()
            .init_resource::<SkyModels>()
            .init_resource::<SkyScene>()
            .add_systems(
                Update,
                (
                    resolve_camera_skybox,
                    build_skyboxes,
                    resolve_skybox_weight,
                    animate_skyboxes,
                )
                    .chain()
                    // After the PVS pass, whose flood this reads the same frame.
                    .after(crate::wmo_portal::WmoPvsSet)
                    // After the lighting resolve: this frame's crossfade, clock and overrides.
                    .after(crate::lighting::LightingResolveSet)
                    // The blend skies read the last render's viewer liquid (`0x7f3245`).
                    .before(crate::liquid::SubmersionVerdict)
                    .in_set(SkyboxResolve),
            )
            // Camera-anchored placement runs after the animate, off this frame's camera pose.
            .add_systems(
                PostUpdate,
                follow_camera.in_set(crate::schedule::SkyDraw::Skybox),
            );
    }
}

/// The blend skies (`0x7f3230`), the WMO overwrite (`0x7f31c0`), then the override sky.
#[allow(clippy::too_many_arguments)]
fn resolve_camera_skybox(
    instances: Query<&crate::wmo_portal::WmoPortalInstance>,
    wmos: Res<Assets<WmoModel>>,
    sampler: Option<Res<crate::lighting::LightSampler>>,
    overrides: Res<crate::lighting::LightOverrides>,
    eye_liquid: crate::liquid::EyeLiquid,
    viewer: Res<crate::view::Viewer>,
    current_map: Option<Res<crate::world_map::CurrentMap>>,
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    crossfade: Res<crate::lighting::WmoCrossfade>,
    mut want: ResMut<CameraSkybox>,
) {
    let map = current_map.as_ref().map_or(0, |m| m.0);
    // The camera eye, as the area-light blend samples it.
    let pos = cam.single().ok().map(|t| bevy_to_wow(t.translation()));
    let mut next = CameraSkybox::default();

    // The zone skies: the blend's pairs, compacted.
    if let (Some(s), Some(pos)) = (sampler.as_ref(), pos) {
        let draws = s.0.skybox_blend(
            map,
            pos,
            eye_liquid.submersion(),
            &overrides.current(),
            eye_liquid.light(),
        );
        for (slot, d) in next.blend.iter_mut().zip(&draws) {
            *slot = Some(SkyboxSlot::from_draw(d));
        }
    }

    // The WMO sky: a group of the placement's flood PVS, not the camera's own group, carries
    // [`SHOW_SKYBOX`] (`ebx` the group visited) and its root names a MOSB. `min()`, not the first
    // match: query order is unstable across frames, and two overlapping Caverns of Time shells
    // both qualify.
    let interior = instances
        .iter()
        .filter_map(|inst| {
            let model = wmos.get(&inst.handle)?;
            // The MOSB test first: 810 of the game's 815 WMO roots name no skybox.
            let sky = model.skybox.as_deref()?;
            model
                .group_nav
                .iter()
                .enumerate()
                .any(|(i, nav)| {
                    // Fail closed, unlike the cull: a lookup miss here would paint a sky over the
                    // whole world.
                    nav.flags & SHOW_SKYBOX != 0 && inst.visible.get(i).copied().unwrap_or(false)
                })
                .then(|| sky.to_owned())
        })
        .min();
    if let Some(sky) = interior {
        // Slot 0 takes the WMO sky at the crossfade, even at 0; slot 1 empties (`0x7f31c0`).
        next.blend[0] = Some(SkyboxSlot {
            path: sky,
            weight: crossfade.t(),
            combine: false,
            flags: 0,
        });
        next.blend[1] = None;
    }

    // The override sky: the ghost's, at weight 1.0, off the same ghost flag (`PLAYER_FLAGS` 0x10)
    // the atmosphere switches on, so the two switch together. A liquid's `LightID` row skips both
    // (`0x7f3336` jumps past `0x7f345a`).
    if viewer.ghost {
        if let (Some(s), Some(pos)) = (sampler.as_ref(), pos) {
            let sky =
                s.0.ghost_skybox(map, pos)
                    .filter(|_| !s.0.has_param(eye_liquid.light()));
            if let Some(sky) = sky {
                next.over = Some(SkyboxSlot {
                    path: sky.to_owned(),
                    weight: 1.0,
                    combine: false,
                    flags: s.0.ghost_skybox_flags(map, pos),
                });
            }
        }
    }

    if *want != next {
        *want = next;
    }
}

/// Build each named sky on its first request, as `0x7f30c0` does; the few models stay built.
#[allow(clippy::too_many_arguments)]
fn build_skyboxes(
    mut commands: Commands,
    want: Res<CameraSkybox>,
    scene: Res<SkyScene>,
    mut models: ResMut<SkyModels>,
    world_assets: Option<ResMut<WorldAssets>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut rig_palettes: Option<ResMut<crate::rig_palette::RigPalettes>>,
    mut mat_anim: Option<ResMut<crate::mat_anim_table::MatAnimTable>>,
) {
    let Some(mut world_assets) = world_assets else {
        return; // assetless run: the gradient dome stays the backdrop
    };
    for slot in want.held() {
        let path = slot.path.as_str();
        if models.0.contains_key(path) {
            continue;
        }
        let loaded = benilla_formats::load_sky_model(&mut world_assets.chain.lock_recover(), path);
        let (subs, rig) = match loaded {
            Ok((subs, rig)) if !subs.is_empty() => (subs, rig),
            Ok(_) => {
                warn!("skybox '{path}' has no render batches — keeping the gradient dome");
                models.0.insert(path.to_owned(), None);
                continue;
            }
            Err(e) => {
                warn!("skybox '{path}' failed to load, keeping the gradient dome: {e:#}");
                models.0.insert(path.to_owned(), None);
                continue;
            }
        };
        let moving = rig.moving_bones();
        let any_skinned = !rig.is_static()
            && rig.bone_count() > 0
            && subs.iter().any(|sub| {
                sub.joints.iter().zip(&sub.weights).any(|(j, w)| {
                    (0..4).any(|k| {
                        w[k] > 0.0 && moving.get(usize::from(j[k])).copied().unwrap_or(false)
                    })
                })
            });
        // Allocate one extra identity bone at index `rig.bone_count()` for unweighted or
        // out-of-range joint influences, matching `benilla_formats::skin_point`.
        let rig_slot = if any_skinned {
            rig_palettes.as_deref_mut().and_then(|p| {
                let bones = u32::try_from(rig.bone_count() + 1).ok()?;
                p.alloc_with_riders(bones, 0)
            })
        } else {
            None
        };
        let ranks = sky_draw_ranks(&subs);
        let mut parts = Vec::with_capacity(subs.len());
        for (i, sub) in subs.into_iter().enumerate() {
            let sub = Arc::new(sub);
            // The batch's authored address mode: Caverns of Time's belts wrap their UVs.
            let texture = sub
                .texture
                .as_deref()
                .map(|t| world_assets.texture(t, (sub.wrap_x, sub.wrap_y), &mut images));
            let combiner = sub.combiner.clone().map(|mut c| {
                c.uv1 = None;
                c
            });
            let texture2 = combiner
                .as_ref()
                .and_then(|c| c.texture2.as_deref().map(|t| (t, c.wrap2)))
                .map(|(t, wrap)| world_assets.texture(t, wrap, &mut images));
            let skinned = rig_slot.is_some()
                && sub.joints.iter().zip(&sub.weights).any(|(j, w)| {
                    (0..4).any(|k| {
                        w[k] > 0.0 && moving.get(usize::from(j[k])).copied().unwrap_or(false)
                    })
                });
            let has_uv0_t = !sub.env_map && (sub.uv_seq.is_some() || sub.uv_anim.is_some());
            let has_uv0_aff =
                !sub.env_map && (sub.uv_rot_seq.is_some() || sub.uv_scale_seq.is_some());
            let uv1_meta = combiner
                .is_some()
                .then(|| sub.combiner.as_ref()?.uv1.as_ref())
                .flatten();
            let has_uv1_t = uv1_meta.is_some_and(|u| u.seq.is_some() || u.anim.is_some());
            let has_uv1_aff =
                uv1_meta.is_some_and(|u| u.rot_seq.is_some() || u.scale_seq.is_some());
            let has_rgb = sub.rgb_seq.is_some() || sub.rgb_anim.is_some();
            let mut anim_slots = SkyAnimSlots::default();
            if let Some(table) = mat_anim.as_deref_mut() {
                if has_uv0_t {
                    anim_slots.uv0_t = table.alloc().unwrap_or(0);
                }
                if has_uv0_aff {
                    anim_slots.uv0_aff = table.alloc().unwrap_or(0);
                }
                if has_uv1_t {
                    anim_slots.uv1_t = table.alloc().unwrap_or(0);
                }
                if has_uv1_aff {
                    anim_slots.uv1_aff = table.alloc().unwrap_or(0);
                }
                if has_rgb {
                    anim_slots.rgb = table.alloc().unwrap_or(0);
                }
            }
            let skinned_bones = skinned.then(|| rig.bone_count());
            let mesh = meshes.add(sky_mesh(&sub, skinned_bones, anim_slots.rgb != 0));
            let part_rig_slot = if skinned {
                rig_slot.map_or(0, |(s, _)| s)
            } else {
                0
            };
            let part = commands
                .spawn((
                    Mesh3d(mesh),
                    Transform::default(),
                    Visibility::Hidden, // `animate_skyboxes` turns on exactly the drawn ones
                    // The bones move the vertices on the GPU, which the bind-pose AABB does not
                    // follow; a sky surrounds the eye, so there is nothing to cull.
                    bevy::camera::visibility::NoFrustumCulling,
                    // Rig slot (bits 19..=29) + batch alpha (bits 0..=5), alpha updated by
                    // `animate_skyboxes`.
                    MeshTag(crate::mesh_tag::spawn_tag(part_rig_slot, 1.0)),
                    SkyboxPart {
                        path: path.to_owned(),
                        sub,
                        // The batch's place in the reference's transparent order, + 1.
                        order: ranks[i],
                        texture,
                        texture2,
                        combiner,
                        mats: Default::default(),
                        anim_slots,
                    },
                ))
                .id();
            parts.push(part);
        }
        let bone_rows_cap = rig_slot.map_or(0, |_| rig.bone_count() + 1);
        models.0.insert(
            path.to_owned(),
            Some(SkyModel {
                rig,
                flags: slot.flags,
                born: scene.now,
                base_ms: 0.0,
                base_at: scene.now,
                speed: 1.0,
                last_minutes: 0,
                rig_slot,
                bone_rows: Vec::with_capacity(bone_rows_cap),
                parts,
            }),
        );
    }
}

/// Each batch's draw order + 1 inside its sky: the reference's transparent sort (`0x81ef30`,
/// [`crate::model_render::sort`]) with the eye at the model's origin, where a camera-anchored sky
/// always has it. That makes the key the same in every view:
///
/// - Under global flag `0x10` (41 of the 48 shipped skies) every batch shares the model's sort
///   depth, so the order is the priority plane, then the section centre farther first (its squared
///   distance from the eye, here from the origin), then the material layer and the batch index.
///   `NagrandSkyBox.m2` puts its stars (plane −7) over its night dome (plane −8, a later batch).
/// - Without it a batch's sort depth is its section centre pushed by its radius along the eye ray
///   (toward the eye for batch flag `0x1`, away for `0x2`), farther first, then the same keys.
///   The reference measures that along the view axis; this takes the distance from the eye, which
///   stays put as the view turns. Only the auroras, `Stars`, `DeathClouds`, `AzjolNerub_SkyA` and
///   `StratholmeSkybox` sort this way.
///
/// The centre is the static section centre; the reference carries it by the section's centre bone.
/// A batch with no key (none in a sky) keeps its file place after the keyed ones.
fn sky_draw_ranks(subs: &[RenderSubmesh]) -> Vec<u16> {
    let depth = |k: &benilla_formats::BatchSort| -> f32 {
        let c = k.center;
        let d = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
        if k.model_depth {
            return 0.0;
        }
        match k.push {
            1 => d - k.radius,
            2 => d + k.radius,
            _ => d,
        }
    };
    let centre_sq = |k: &benilla_formats::BatchSort| -> f32 {
        let c = k.center;
        c[0] * c[0] + c[1] * c[1] + c[2] * c[2]
    };
    let mut order: Vec<usize> = (0..subs.len()).collect();
    order.sort_by(
        |&a, &b| match (subs[a].sort.as_ref(), subs[b].sort.as_ref()) {
            (Some(ka), Some(kb)) => depth(kb)
                .total_cmp(&depth(ka))
                .then(ka.priority_plane.cmp(&kb.priority_plane))
                .then(centre_sq(kb).total_cmp(&centre_sq(ka)))
                .then(ka.material_layer.cmp(&kb.material_layer))
                .then(ka.index.cmp(&kb.index)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.cmp(&b),
        },
    );
    let mut ranks = vec![0u16; subs.len()];
    for (rank, &i) in order.iter().enumerate() {
        ranks[i] = u16::try_from(rank + 1).unwrap_or(u16::MAX);
    }
    ranks
}

/// A batch's mesh in the sky's layout: position, normal, both UV sets and colour, plus our
/// palette-skinning joint attributes (`WOW_RIG_SKIN`) when `skinned_bone_count` is `Some`.
/// The second UV set copies the first where the batch has none; colour is white when animated
/// via `MatAnimTable`, else the static M2Color tint (or white).
fn sky_mesh(sub: &RenderSubmesh, skinned_bone_count: Option<usize>, animated_rgb: bool) -> Mesh {
    let n = sub.positions.len();
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        sub.positions
            .iter()
            .map(|p| wow_to_bevy(*p).to_array())
            .collect::<Vec<_>>(),
    );
    // Unread by the unlit sky, but the shared shader's vertex layout needs it.
    let normals: Vec<[f32; 3]> = if sub.normals.len() == n {
        sub.normals
            .iter()
            .map(|v| wow_to_bevy(*v).to_array())
            .collect()
    } else {
        vec![[0.0, 0.0, 1.0]; n]
    };
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, sub.uvs.clone());
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, second_uvs(sub));
    let colors = if animated_rgb {
        vec![[1.0; 4]; n]
    } else {
        static_colors(sub)
    };
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    if let Some(bone_count) = skinned_bone_count {
        let id_bone = u16::try_from(bone_count).unwrap_or(0);
        let mut joints = Vec::with_capacity(n);
        let mut weights = Vec::with_capacity(n);
        for i in 0..n {
            let raw_j = sub.joints.get(i).copied().unwrap_or([0; 4]);
            let raw_w = sub.weights.get(i).copied().unwrap_or([0.0; 4]);
            let mut total = 0.0f32;
            let mut j = [id_bone; 4];
            let mut w = [0.0f32; 4];
            for k in 0..4 {
                if raw_w[k] > 0.0 {
                    j[k] = if usize::from(raw_j[k]) < bone_count {
                        raw_j[k]
                    } else {
                        id_bone
                    };
                    w[k] = raw_w[k];
                    total += raw_w[k];
                }
            }
            if total <= 0.0 {
                joints.push([id_bone; 4]);
                weights.push([1.0, 0.0, 0.0, 0.0]);
            } else {
                let inv = 1.0 / total;
                joints.push(j);
                weights.push([w[0] * inv, w[1] * inv, w[2] * inv, w[3] * inv]);
            }
        }
        mesh.insert_attribute(
            benilla_assets::ATTRIBUTE_WOW_JOINT_INDEX,
            bevy::mesh::VertexAttributeValues::Uint16x4(joints),
        );
        mesh.insert_attribute(
            benilla_assets::ATTRIBUTE_WOW_JOINT_WEIGHT,
            bevy::mesh::VertexAttributeValues::Float32x4(weights),
        );
    }
    mesh.insert_indices(Indices::U32(sub.indices.clone()));
    mesh
}

/// A one-triangle mesh in the unskinned sky lane's layout, for the pipeline warm pass.
pub fn warm_mesh() -> Mesh {
    sky_mesh(
        &RenderSubmesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            indices: vec![0, 1, 2],
            ..RenderSubmesh::default()
        },
        None,
        false,
    )
}

/// A one-triangle mesh in the GPU-skinned sky lane's layout (`WOW_RIG_SKIN`), for `pipe_warm`.
pub fn warm_skinned_mesh() -> Mesh {
    sky_mesh(
        &RenderSubmesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            indices: vec![0, 1, 2],
            ..RenderSubmesh::default()
        },
        Some(1),
        false,
    )
}

fn second_uvs(sub: &RenderSubmesh) -> Vec<[f32; 2]> {
    if sub.uvs2.len() == sub.positions.len() {
        sub.uvs2.clone()
    } else {
        sub.uvs.clone()
    }
}

fn static_colors(sub: &RenderSubmesh) -> Vec<[f32; 4]> {
    if sub.vertex_colors.len() == sub.positions.len() {
        sub.vertex_colors.clone()
    } else {
        vec![[1.0; 4]; sub.positions.len()]
    }
}

/// The celestial gate (`0x7f09b0`) and the glare fade's weight (`0x7ef6e0`) for this frame.
fn resolve_skybox_weight(
    want: Res<CameraSkybox>,
    models: Res<SkyModels>,
    mut weight: ResMut<SkyboxWeight>,
) {
    let drawable = |s: &SkyboxSlot| s.is_sky() && models.drawable(&s.path);
    let over_hides = want
        .over
        .as_ref()
        .is_some_and(|o| drawable(o) && o.weight > FULL_WEIGHT);
    let blend_hides = want
        .blend
        .iter()
        .flatten()
        .any(|s| drawable(s) && s.weight > FULL_WEIGHT && !s.combine);
    // The glare reads the named skies, loaded or not: a sky still loading dims it too.
    let glare = match want.over.as_ref().filter(|o| o.is_sky() && o.weight > 0.0) {
        Some(o) => o.weight,
        None => want
            .blend
            .iter()
            .flatten()
            .filter(|s| s.is_sky())
            .fold(0.0f32, |m, s| m.max(s.weight)),
    };
    weight.set_if_neq(SkyboxWeight {
        hides: over_hides || blend_hides,
        glare,
    });
}

/// Identity bone rows in `RigPalettes` format (3 `vec4` rows of the affine).
const IDENTITY_BONE_ROWS: [[f32; 4]; 3] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

/// Convert a WoW-space `BoneMatrix` (`p_wow' = L · p_wow + t`) into a Bevy-space rig-relative
/// 3×4 affine row triplet matching `wow_to_bevy([x, y, z]) = [-y, z, -x]`.
fn wow_bone_to_bevy_rows(m: &benilla_formats::BoneMatrix) -> [[f32; 4]; 3] {
    let l = m.linear;
    let t = m.translation;
    [
        [l[1][1], -l[1][2], l[1][0], -t[1]],
        [-l[2][1], l[2][2], -l[2][0], t[2]],
        [l[0][1], -l[0][2], l[0][0], -t[0]],
    ]
}

/// The sky render's model half (`0x7f09b0`): advance the scene clock, sync, animate and show the
/// drawn skies; the sole writer of these entities' visibility, material, tag and GPU animation
/// slots.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn animate_skyboxes(
    time: Res<Time>,
    clock: Res<crate::lighting::GameClock>,
    underwater: Res<crate::liquid::Underwater>,
    portals: Res<crate::wmo_portal::ScenePortalViews>,
    want: Res<CameraSkybox>,
    mut scene: ResMut<SkyScene>,
    mut models: ResMut<SkyModels>,
    mut rig_palettes: Option<ResMut<crate::rig_palette::RigPalettes>>,
    mut mat_anim: Option<ResMut<crate::mat_anim_table::MatAnimTable>>,
    mut mats: M2BatchMaterials,
    // A sky model's batches, never a part the interior light writes.
    mut parts: Query<
        (
            Entity,
            &mut SkyboxPart,
            &mut Visibility,
            Option<&mut MeshMaterial3d<WowModelMaterial>>,
            &mut MeshTag,
        ),
        Without<crate::interior::InteriorLit>,
    >,
    mut commands: Commands,
) {
    // The sky render, and its scene clock, stop under liquid and in a room with no exterior portal
    // view (`0x7f09b0` at `0x79acbc`, skipped from `0x79ac4c`).
    let rendering = !underwater.0.any() && portals.sky();
    if rendering && !crate::dev_state::deterministic_run() {
        scene.now += f64::from(time.delta_secs());
    }
    let now = scene.now;

    // The time-of-day sync on each held sky, before any draws (`0x7ecf20`).
    if rendering {
        for slot in want.held() {
            let Some(Some(model)) = models.0.get_mut(&slot.path) else {
                continue;
            };
            let (flags, rig) = (model.flags, &model.rig);
            if let Some(sync) =
                benilla_formats::sync_sky_anim(rig, flags, clock.minute, &mut model.last_minutes)
            {
                model.base_ms = f64::from(sync.seek_ms);
                model.base_at = now;
                model.speed = f64::from(sync.speed);
            }
        }
    }

    // Each drawn part's rung and alpha: the slot weight is the model's fade alpha (`0x7f08c0`).
    // Skinned skies upload their bone pose once per model into `RigPalettes`.
    let mut drawn: HashMap<Entity, (usize, f32, f32, f64)> = HashMap::new();
    if rendering {
        for (rung, slot) in want.draws() {
            let Some(Some(model)) = models.0.get_mut(&slot.path) else {
                continue;
            };
            let (band_t, gseq_now) = model.clocks(now);
            if let (Some((rig_slot, rig_base)), Some(palettes)) =
                (model.rig_slot, rig_palettes.as_deref_mut())
            {
                let pose = model.rig.pose(band_t, gseq_now);
                model.bone_rows.clear();
                model
                    .bone_rows
                    .extend(pose.iter().map(wow_bone_to_bevy_rows));
                model.bone_rows.push(IDENTITY_BONE_ROWS);
                palettes.write_raw_rows(rig_slot, rig_base, &model.bone_rows);
            }
            for &e in &model.parts {
                // A sky named in two slots draws once, in the earlier: the reference's one model
                // draws in each, at the later one's state.
                drawn
                    .entry(e)
                    .or_insert((rung, slot.weight, band_t, gseq_now));
            }
        }
    }

    for (entity, mut part, mut vis, mat, mut tag) in &mut parts {
        let Some((rung, weight, band_t, gseq_now)) = drawn.get(&entity) else {
            vis.set_if_neq(Visibility::Hidden);
            continue;
        };
        let slot = models
            .0
            .get(&part.path)
            .and_then(Option::as_ref)
            .and_then(|m| m.rig.slot);
        let sample = SkySample::of(&part.sub, part.combiner.is_some(), slot, *band_t, *gseq_now);
        // `A = fadeAlpha · colourAlpha · weight`; `A < 0.0001` skips the batch before its blend mode is
        // read, and an opaque batch with `0 < A < 1` draws blended.
        let alpha = weight * sample.alpha;
        if !benilla_formats::batch_draws(alpha) {
            vis.set_if_neq(Visibility::Hidden);
            continue;
        }
        // The rung's materials, built on first draw there.
        if part.mats[*rung].is_none() {
            let order = crate::model_render::skybox_order(*rung, part.order);
            let built = mats.skybox(
                &part.sub,
                part.texture.clone(),
                part.combiner.as_ref().map(|c| (c, part.texture2.as_ref())),
                order,
                part.anim_slots.as_tuple(),
            );
            let Some(built) = built else {
                continue; // the light buffer is not resident yet; retry next frame
            };
            part.mats[*rung] = Some(built);
        }
        let Some(pair) = part.mats[*rung].as_ref() else {
            continue;
        };
        let handle = if crate::model_render::is_partial_alpha(alpha) {
            &pair.fade_blend
        } else {
            &pair.steady
        };
        match mat {
            Some(mut m) => {
                if m.0 != *handle {
                    m.0 = handle.clone();
                }
            }
            None => {
                commands
                    .entity(entity)
                    .insert(MeshMaterial3d(handle.clone()));
            }
        }
        let bits = crate::mesh_tag::with_alpha(tag.0, alpha);
        if tag.0 != bits {
            tag.0 = bits;
        }
        vis.set_if_neq(Visibility::Visible);
        if let Some(table) = mat_anim.as_deref_mut() {
            write_sky_mat_anim(table, part.anim_slots, &sample);
        }
    }
}

/// Push this frame's UV0, UV1 and RGB tint samples into [`crate::mat_anim_table::MatAnimTable`].
/// `MatAnimTable::set` is a no-op when a row is unchanged or its slot is `0`.
fn write_sky_mat_anim(
    table: &mut crate::mat_anim_table::MatAnimTable,
    slots: SkyAnimSlots,
    sample: &SkySample,
) {
    if slots.uv0_t != 0 || slots.uv0_aff != 0 {
        let (t, aff) = match sample.uv0 {
            Some((t, q, s)) => (
                [t[0], t[1], 0.0, 0.0],
                crate::mat_anim_table::affine_row(q, s),
            ),
            None => ([0.0; 4], [0.0; 4]),
        };
        if slots.uv0_t != 0 {
            table.set(slots.uv0_t, t);
        }
        if slots.uv0_aff != 0 {
            table.set(slots.uv0_aff, aff);
        }
    }
    if slots.uv1_t != 0 || slots.uv1_aff != 0 {
        let (t, aff) = match sample.uv1 {
            Some((t, q, s)) => (
                [t[0], t[1], 0.0, 0.0],
                crate::mat_anim_table::affine_row(q, s),
            ),
            None => ([0.0; 4], [0.0; 4]),
        };
        if slots.uv1_t != 0 {
            table.set(slots.uv1_t, t);
        }
        if slots.uv1_aff != 0 {
            table.set(slots.uv1_aff, aff);
        }
    }
    if slots.rgb != 0 {
        let row = match sample.rgb {
            Some([r, g, b]) => [r - 1.0, g - 1.0, b - 1.0, 0.0],
            None => [0.0; 4],
        };
        table.set(slots.rgb, row);
    }
}

/// One batch's material channels at the sky's clocks.
struct SkySample {
    alpha: f32,
    /// Stage 0's texture transform `(t, q, s)`, `None` while it holds the identity.
    uv0: Option<([f32; 2], [f32; 4], [f32; 2])>,
    /// Stage 1's, for a two-stage combiner off the sphere map.
    uv1: Option<([f32; 2], [f32; 4], [f32; 2])>,
    rgb: Option<[f32; 3]>,
}

impl SkySample {
    fn of(
        sub: &RenderSubmesh,
        has_combiner: bool,
        slot: Option<usize>,
        band_t: f32,
        gseq_now: f64,
    ) -> Self {
        let alpha = sub
            .alpha_anim
            .as_ref()
            .map_or(1.0, |a| a.sample(slot, band_t, gseq_now));
        let at2 = |l: &benilla_formats::KeyAnim<[f32; 2]>| l.sample(l.clock(band_t, gseq_now));
        let at3 = |l: &benilla_formats::KeyAnim<[f32; 3]>| l.sample(l.clock(band_t, gseq_now));
        let at4 = |l: &benilla_formats::KeyAnim<[f32; 4]>| l.sample(l.clock(band_t, gseq_now));
        let stage = |t: Option<[f32; 2]>, q: Option<[f32; 4]>, s: Option<[f32; 2]>| {
            (t.is_some() || q.is_some() || s.is_some()).then(|| {
                (
                    t.unwrap_or([0.0, 0.0]),
                    q.unwrap_or([0.0, 0.0, 0.0, 1.0]),
                    s.unwrap_or([1.0, 1.0]),
                )
            })
        };
        // An env-mapped stage 0 takes no texture transform (the shader's sphere-map branch).
        let uv0 = (!sub.env_map)
            .then(|| {
                stage(
                    sub.uv_seq
                        .as_ref()
                        .and_then(|s| s.seq(slot))
                        .or(sub.uv_anim.as_ref())
                        .map(at2),
                    sub.uv_rot_seq.as_ref().and_then(|s| s.seq(slot)).map(at4),
                    sub.uv_scale_seq.as_ref().and_then(|s| s.seq(slot)).map(at2),
                )
            })
            .flatten();
        let uv1 = has_combiner
            .then(|| sub.combiner.as_ref()?.uv1.as_ref())
            .flatten()
            .and_then(|u| {
                stage(
                    u.seq
                        .as_ref()
                        .and_then(|s| s.seq(slot))
                        .or(u.anim.as_deref())
                        .map(at2),
                    u.rot_seq.as_ref().and_then(|s| s.seq(slot)).map(at4),
                    u.scale_seq.as_ref().and_then(|s| s.seq(slot)).map(at2),
                )
            });
        let rgb = sub
            .rgb_seq
            .as_ref()
            .and_then(|s| s.seq(slot))
            .or(sub.rgb_anim.as_ref())
            .map(at3);
        Self {
            alpha,
            uv0,
            uv1,
            rgb,
        }
    }
}

/// Pin every sky to the camera, world-aligned and unscaled, its origin at the eye (`0x7f08c0`);
/// `StratholmeSkybox` is authored off-centre, so it is never recentred.
#[allow(clippy::type_complexity)]
fn follow_camera(
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    models: Res<SkyModels>,
    mut rig_palettes: Option<ResMut<crate::rig_palette::RigPalettes>>,
    mut parts: Query<
        (&mut Transform, &mut GlobalTransform),
        (With<SkyboxPart>, crate::view::SceneObject),
    >,
) {
    let Some(cam_gt) = cam.iter().next() else {
        return;
    };
    let eye = cam_gt.translation();
    if let Some(palettes) = rig_palettes.as_deref_mut() {
        for model in models.0.values().flatten() {
            if let Some((slot, _)) = model.rig_slot {
                palettes.set_slot_origin(slot, eye);
            }
        }
    }
    for (mut tf, mut gt) in &mut parts {
        if tf.translation == eye && tf.rotation == Quat::IDENTITY && tf.scale == Vec3::ONE {
            continue;
        }
        tf.translation = eye;
        tf.rotation = Quat::IDENTITY;
        tf.scale = Vec3::ONE;
        // Past the animate: the direct global write is what renders.
        *gt = GlobalTransform::from(*tf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(path: &str, weight: f32, combine: bool) -> Option<SkyboxSlot> {
        Some(SkyboxSlot {
            path: path.into(),
            weight,
            combine,
            flags: 0,
        })
    }

    #[test]
    fn the_blend_skies_draw_in_slot_order_then_the_override() {
        let sky = CameraSkybox {
            blend: [slot("A", 1.0, false), slot("B", 0.5, false), None],
            over: slot("Ghost", 0.5, false),
        };
        let d: Vec<(usize, &str)> = sky
            .draws()
            .iter()
            .map(|(r, s)| (*r, s.path.as_str()))
            .collect();
        assert_eq!(d, [(0, "A"), (1, "B"), (OVERRIDE_RUNG, "Ghost")]);
    }

    #[test]
    fn a_full_weight_override_alone_draws() {
        let sky = CameraSkybox {
            blend: [slot("A", 1.0, false), None, None],
            over: slot("Ghost", 1.0, false),
        };
        let d: Vec<&str> = sky.draws().iter().map(|(_, s)| s.path.as_str()).collect();
        assert_eq!(d, ["Ghost"]);
    }

    #[test]
    fn a_weightless_or_null_sky_draws_nothing_but_holds_its_slot() {
        let sky = CameraSkybox {
            blend: [
                slot("Wmo", 0.0, false),
                slot("", 1.0, false),
                slot("C", 0.3, false),
            ],
            over: None,
        };
        let d: Vec<(usize, &str)> = sky
            .draws()
            .iter()
            .map(|(r, s)| (*r, s.path.as_str()))
            .collect();
        assert_eq!(d, [(2, "C")]);
        assert_eq!(
            sky.held().count(),
            2,
            "the WMO sky at weight 0 is still held (and synced)"
        );
        assert_eq!(sky.summary().as_deref(), Some("C w 0.30"));
        assert_eq!(
            CameraSkybox::default().summary(),
            None,
            "the gradient dome alone"
        );
    }

    #[test]
    fn a_sky_draws_by_plane_then_farther_centre_then_layer_then_index() {
        let key = |plane: i8, z: f32, layer: u16, index: u16| RenderSubmesh {
            sort: Some(benilla_formats::BatchSort {
                billboard_pivot: None,
                model_depth: true,
                priority_plane: plane,
                center: [0.0, 0.0, z],
                radius: 1.0,
                push: 0,
                material_layer: layer,
                index,
                over_solid: false,
                projected: false,
            }),
            ..RenderSubmesh::default()
        };
        // Nagrand's shape: stars first in the file on plane -7, the night dome later on plane -8.
        let subs = [
            key(-7, 80.0, 0, 0), // stars
            key(3, 5.0, 1, 1),   // a cloud, day layer
            key(3, 5.0, 0, 2),   // the same cloud, night layer
            key(3, 40.0, 0, 3),  // a farther cloud on the same plane
            key(-8, 36.0, 0, 4), // the night dome
        ];
        assert_eq!(sky_draw_ranks(&subs), [2, 5, 4, 3, 1]);
    }

    #[test]
    fn without_model_depth_the_pushed_centre_farther_first_leads() {
        let key = |z: f32, push: u8, plane: i8, index: u16| RenderSubmesh {
            sort: Some(benilla_formats::BatchSort {
                billboard_pivot: None,
                model_depth: false,
                priority_plane: plane,
                center: [0.0, 0.0, z],
                radius: 10.0,
                push,
                material_layer: 0,
                index,
                over_solid: false,
                projected: false,
            }),
            ..RenderSubmesh::default()
        };
        // 50 pushed toward the eye is 40, nearer than 45: it draws after it despite its lower plane;
        // 20 pushed away is 30, nearest of all.
        let subs = [key(50.0, 1, -5, 0), key(45.0, 0, 5, 1), key(20.0, 2, 0, 2)];
        assert_eq!(sky_draw_ranks(&subs), [2, 1, 3]);
    }

    #[test]
    fn the_sky_mesh_has_one_layout_whatever_the_batch_authors() {
        let sub = RenderSubmesh {
            positions: vec![[0.0, 0.0, 0.0]; 3],
            uvs: vec![[0.25, 0.5]; 3],
            indices: vec![0, 1, 2],
            ..RenderSubmesh::default()
        };
        let mesh = sky_mesh(&sub, None, false);
        for attr in [
            Mesh::ATTRIBUTE_POSITION,
            Mesh::ATTRIBUTE_NORMAL,
            Mesh::ATTRIBUTE_UV_0,
            Mesh::ATTRIBUTE_UV_1,
            Mesh::ATTRIBUTE_COLOR,
        ] {
            assert!(mesh.attribute(attr).is_some(), "{} missing", attr.name);
        }
        assert!(mesh
            .attribute(benilla_assets::ATTRIBUTE_WOW_JOINT_INDEX)
            .is_none());
        let skinned = sky_mesh(&sub, Some(2), false);
        assert!(skinned
            .attribute(benilla_assets::ATTRIBUTE_WOW_JOINT_INDEX)
            .is_some());
        assert!(skinned
            .attribute(benilla_assets::ATTRIBUTE_WOW_JOINT_WEIGHT)
            .is_some());
        assert_eq!(
            second_uvs(&sub),
            sub.uvs,
            "no second set: the first stands in"
        );
        assert_eq!(static_colors(&sub), vec![[1.0; 4]; 3], "no tint: white");
    }

    #[test]
    fn a_batch_samples_its_scroll_and_its_alpha_on_the_sky_clock() {
        use benilla_formats::{AlphaAnim, AlphaSeq, KeyAnim};
        let ramp = KeyAnim {
            period: 10.0,
            step: false,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, 0.0), (10.0, 1.0)],
        };
        let scroll = KeyAnim {
            period: 4.0,
            step: false,
            wrap: true,
            gseq: true,
            keys: vec![(0.0, [0.0, 0.0]), (4.0, [1.0, 0.0])],
        };
        let sub = RenderSubmesh {
            alpha_anim: AlphaAnim::new(vec![AlphaSeq {
                color: None,
                weight: Some(ramp),
            }]),
            uv_anim: Some(scroll),
            ..RenderSubmesh::default()
        };
        // Band time 5 s: half the weight ramp. Global cursor 1 s: a quarter of the gseq scroll.
        let s = SkySample::of(&sub, false, Some(0), 5.0, 1.0);
        assert!((s.alpha - 0.5).abs() < 1e-6);
        let (t, q, sc) = s.uv0.expect("the scroll runs");
        assert!((t[0] - 0.25).abs() < 1e-6 && t[1] == 0.0);
        assert_eq!((q, sc), ([0.0, 0.0, 0.0, 1.0], [1.0, 1.0]));
        assert!(s.uv1.is_none() && s.rgb.is_none());
    }

    #[test]
    fn wow_bone_to_bevy_rows_matches_wow_to_bevy_transform() {
        let m = benilla_formats::BoneMatrix {
            linear: [[0.5, -0.8, 0.3], [0.7, 0.4, -0.6], [-0.2, 0.9, 1.1]],
            translation: [12.5, -4.25, 7.75],
        };
        let rows = wow_bone_to_bevy_rows(&m);
        for p_wow in [[1.0, 2.0, 3.0], [-5.5, 0.25, 9.0], [0.0, 0.0, 0.0]] {
            let expected = wow_to_bevy(m.transform_point(p_wow));
            let pb = wow_to_bevy(p_wow);
            let actual = Vec3::new(
                rows[0][0] * pb.x + rows[0][1] * pb.y + rows[0][2] * pb.z + rows[0][3],
                rows[1][0] * pb.x + rows[1][1] * pb.y + rows[1][2] * pb.z + rows[1][3],
                rows[2][0] * pb.x + rows[2][1] * pb.y + rows[2][2] * pb.z + rows[2][3],
            );
            assert!(
                (expected - actual).length() < 1e-5,
                "expected {expected:?}, got {actual:?}"
            );
        }
    }
}
