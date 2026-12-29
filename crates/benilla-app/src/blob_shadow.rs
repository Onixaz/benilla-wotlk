//! The unit blob shadow: the dark oval under every player, NPC, creature and corpse, drawn by the
//! reference's shadow pass and rebuilt here on the shared surface-decal projector.
//!
//! - Draw path: the per-frame model-node pass gates and draws through the selection ring's decal
//!   chain. Its collector flags `0x220122` (`0x7e49a1`) add the liquid surfaces to the ring's
//!   `0x200122`, terrain and WMO faces: a wading unit's shadow lies on the water and on the bed.
//! - Frame slot: phase 1, among the opaque drains. Per unit the ring ticks first and the shadow
//!   draws second, so the multiply darkens the ring. It lands after terrain and WMO and before
//!   footprints, M2 opaque, water and both M2 transparent passes, so every transparent paints over
//!   it: `Rung::SHADOW_SORT`.
//! - Texture: `Textures\ShadowBlob.blp`, a 32×32 grayscale radial blob, white at the edge, its
//!   first mip alone. A second stage adds a 64×8 trapezoid ramp over the height in the box
//!   ([`EffectBlend::Shadow`](benilla_world::particles::buffer::EffectBlend::Shadow)).
//! - Box: a unit's is its `CreatureModelData` geometry box, joined with its mount's (`0x793aac`,
//!   `0x71ed80`); a corpse's, or a fading body's whose unit is gone, is the drawn model's sequence 0
//!   box (`0x793aeb`). The draw centres it on the model's origin, scales it and holds each corner
//!   within 5 yd (`0x7e4480`). The disc spans that box turned with the model
//!   (`0x7e4792`-`0x7e488d`); the turned box's axis-aligned bounds only gather the ground.
//!   Vertically `+(h/2)` up and `-(5/3)(h/2)` down about the origin.
//! - Appearance: multiply (`(DESTCOLOR, ZERO)`, `EffectBlend::Shadow`), white vertices with
//!   alpha = the model's base alpha (`+0x178`, `0x7e4936`). That carries the appear and despawn
//!   fades, the first-person fade and the stealth or ghost aura fade, but not the M2 colour and
//!   texture-weight tracks, exactly like `UnitRenderAlpha`. Unlit, no fog, no depth write; the texture is
//!   `Rgba8Unorm`, so the multiply runs on raw bytes as the reference's does.
//! - Registration: units, players and flesh corpses cast one; bones (`0x743840`), game objects and
//!   dynamic objects never do. The reference's `shadowLOD` toggle is not built: always on.
//! - Mode: drawn only at `extShadowQuality` 0 (`0x7e4a17`); modes 1 to 5 are the shadow maps
//!   (`benilla_world::ext_shadow`).
//! - Cull: the render draws it from the walk of the entities this frame's cull kept (`0x793980`
//!   over the list head `0xcdb0a0`, linked at `0x7931f3`-`0x7931f8`; drawn at `0x793ab6` and
//!   `0x793af8`). It skips an entity made without the flag `0x800` (`0x793a8e`), a submerged unit
//!   (`0x793a9d`) and a model carrying the flag `0x4000` (`0x7e49fa`).
//! - Deviation: a unit the exterior-scene election hides casts none, as the reference never loads
//!   it and its shadow would stay on the floor below.
//!
//! The world update places each shadow's box; the render projects a drawn one only when its
//! [`ShadowKey`] moved, and copies its triangles onto the effect stream.

use benilla_assets::ModelAnimations;
use benilla_protocol::EntityKind;
use bevy::ecs::entity::EntityHashSet;
use bevy::prelude::*;

use crate::creature_anim::AnimData;
use crate::net::{Embodied, NetEntity};
use benilla_world::decal::{
    DecalFrame, GroundPatch, LiquidDecal, LiquidPatch, LiquidStamp, ReceiverStamp, Receivers,
    WorldDecal,
};
use benilla_world::particles::buffer::EffectVertex;
use benilla_world::view::WorldCamera;

/// The reference's shadow disc.
const SHADOW_TEXTURE: &str = "mpq://textures/shadowblob.blp";
/// Each component of the scaled box's corners is held within 5 yd (`0x7e45a8`-`0x7e45f9`).
const BOX_CLAMP: f32 = 5.0;
/// The stand state the walk casts no blob for (`0x793a9d`).
const SUBMERGED: u8 = 9;
/// The least half width, half length and height drawn, in model units (`0x7e44db`, `0x7e44ec`,
/// `0x7e4501`).
const DEGENERATE_EPS: f32 = 2.384e-7;

/// One unit's shadow record, a top-level entity despawned with its owner.
#[derive(Component)]
struct BlobShadow {
    owner: Entity,
}

/// The rebuild inputs as the world update left them. `receivers` and `liquids` tell the ground, so a
/// tile streaming in or a deck passing under a standing unit still re-arms the rebuild.
#[derive(Component, Default, Clone, Copy)]
struct ShadowKey {
    feet: Vec3,
    rotation: Quat,
    box_min: Vec3,
    box_max: Vec3,
    alpha: f32,
    receivers: ReceiverStamp,
    liquids: LiquidStamp,
    /// Placed by the mount's box and scale, which a dismount takes back.
    mounted: bool,
    /// There is a box to draw.
    placed: bool,
    /// True once a projection ran for these exact inputs (whether ground was hit or not), so a
    /// stationary unit on a non-receiving surface does not re-project every frame.
    projected: bool,
}

impl ShadowKey {
    /// The disc's texture coordinate at a world point: `u` from the box's right side to its left,
    /// `v` from its front to its back. The reference scales by the axis-aligned bounds, turns a
    /// quarter about the vertical (`0x7e2eb0`), takes the bounds' scale back and only then turns
    /// into the model's axes and divides by the box (`0x7e4804`-`0x7e488d`), so a tilted model's
    /// height enters turned too.
    fn disc_uv(&self, frame: &DecalFrame, at: Vec3) -> [f32; 2] {
        let d = at - self.feet - Vec3::Y * ((frame.min_y + frame.max_y) * 0.5);
        let turned = self.rotation.inverse() * Vec3::new(-d.z, d.y, d.x);
        let size = self.box_max - self.box_min;
        [0.5 - turned.z / size.x, 0.5 - turned.x / size.z]
    }

    /// The box the ground is gathered in, about the feet.
    fn frame(&self) -> DecalFrame {
        // The four horizontal corners through the rotation with the vertical term zeroed, as
        // the reference's build does, then axis-aligned-bounded.
        let (bmin, bmax) = (self.box_min, self.box_max);
        let (mut min_x, mut max_x) = (f32::MAX, f32::MIN);
        let (mut min_z, mut max_z) = (f32::MAX, f32::MIN);
        for (x, z) in [
            (bmin.x, bmin.z),
            (bmin.x, bmax.z),
            (bmax.x, bmin.z),
            (bmax.x, bmax.z),
        ] {
            let w = self.rotation * Vec3::new(x, 0.0, z);
            (min_x, max_x) = (min_x.min(w.x), max_x.max(w.x));
            (min_z, max_z) = (min_z.min(w.z), max_z.max(w.z));
        }
        // Vertically `+(h/2)` up, `-(5/3)(h/2)` down.
        let half_v = (bmax.y - bmin.y) * 0.5;
        DecalFrame {
            center: self.feet,
            sin: 0.0,
            cos: 1.0,
            min_x,
            max_x,
            min_z,
            max_z,
            min_y: -half_v * (5.0 / 3.0),
            max_y: half_v,
            // Mode 0 (`0x7e499f`).
            down_faces: false,
            // Mode 0 (`0x7e499f`): no lift takes it.
            lifts: false,
        }
    }
}

/// The world-space triangles of the last projection; empty over no ground.
#[derive(Component, Default)]
struct ShadowVerts(Vec<EffectVertex>);

/// The surfaces around the unit, which most of a walking unit's projections find in here.
#[derive(Component, Default)]
struct ShadowPatch {
    ground: GroundPatch,
    liquid: LiquidPatch,
}

/// The surfaces a shadow falls on, as they stand this frame.
struct Surfaces<'a, 'w, 's> {
    decals: &'a WorldDecal<'w, 's>,
    receivers: Receivers<'a>,
    liquids: &'a LiquidDecal<'w, 's>,
    liquid_stamp: LiquidStamp,
}

/// The shadow texture, kept so the census can report its load state: a missing texture draws the
/// failed load's green ([`benilla_assets::FAILED_TEXTURE_RGBA`]).
#[derive(Resource)]
struct ShadowAssets {
    texture: Handle<Image>,
}

/// The blob shadows' sync and placement, which the quest markers follow.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct BlobShadowSet;

pub(crate) struct BlobShadowPlugin;

impl Plugin for BlobShadowPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_shadow_assets)
            .add_systems(
                Update,
                (sync_shadows, update_shadows)
                    .chain()
                    .run_if(blob_mode)
                    // The objects' display (`0x4d4b30` at `0x4faa74`), after this frame's movement,
                    // on each unit's display as its walk left it: the blob draws in the render
                    // (`0x7e4a17`).
                    .in_set(BlobShadowSet)
                    .in_set(crate::entities::DisplayReadSet)
                    .in_set(crate::game_loop::WorldStep::Objects),
            )
            // After the frame's stream clear, which the world update runs.
            .add_systems(
                PostUpdate,
                // The render's effect stream (`0x4f8ea0`).
                push_shadows
                    .run_if(blob_mode)
                    .in_set(benilla_world::schedule::WorldWork::Render),
            );
    }
}

/// The blob draws only while `extShadowQuality` is 0 or below (`0x7e4a17`); a shadow-map mode
/// draws the unit's own shadow instead.
fn blob_mode(quality: Option<Res<benilla_world::ext_shadow::ExtShadowQuality>>) -> bool {
    quality.is_none_or(|q| q.0 == 0)
}

/// Load the shadow disc once: clamped, bilinear, its first mip at any distance. The reference makes
/// it with filter 1 (`0x7e4a63`), linear with no mip filter (`0xad8f4c`); the disc's smaller mips
/// darken from 160 to 125.
fn setup_shadow_assets(mut commands: Commands, asset_server: Res<AssetServer>) {
    let texture = asset_server
        .load_with_settings::<Image, benilla_assets::BlpLoaderSettings>(SHADOW_TEXTURE, |s| {
            s.variant = benilla_assets::BlpVariant::Effect
        });
    commands.insert_resource(ShadowAssets { texture });
}

/// Keep one shadow record per player, unit or corpse whose animated model has built; despawn the
/// ones whose owner went.
#[allow(clippy::type_complexity)] // the filtered spawn-gate query, commented inline
fn sync_shadows(
    mut commands: Commands,
    // A mount child's `Transform` is parent-relative, so it casts none; the rider's shadow reads
    // the mount's box instead.
    units: Query<
        (Entity, &NetEntity),
        (
            With<ModelAnimations>,
            Without<crate::entities::mount::MountBody>,
        ),
    >,
    shadows: Query<(Entity, &BlobShadow)>,
    // The answer changes only when a unit's model or a mount arrives or leaves; any other frame
    // is skipped. A doodad host's model (thousands in a city, waking as they come into view) is no
    // unit's, and a model leaving matters only to a shadow's owner.
    grew: Query<(), (Added<ModelAnimations>, With<NetEntity>)>,
    mut shrank: RemovedComponents<ModelAnimations>,
    mounted: Query<(), Added<crate::entities::mount::MountBody>>,
    mut unmounted: RemovedComponents<crate::entities::mount::MountBody>,
) {
    let removed: EntityHashSet = shrank.read().collect();
    let lost_owner = !removed.is_empty() && shadows.iter().any(|(_, s)| removed.contains(&s.owner));
    let unmounts = unmounted.read().count();
    if grew.is_empty() && mounted.is_empty() && !lost_owner && unmounts == 0 {
        return;
    }
    let mut shadowed = EntityHashSet::default();
    for (entity, shadow) in &shadows {
        if units.get(shadow.owner).is_err() {
            commands.entity(entity).despawn();
        } else {
            shadowed.insert(shadow.owner);
        }
    }
    for (owner, net) in &units {
        let casts = matches!(
            net.kind,
            EntityKind::Player | EntityKind::Unit | EntityKind::Corpse
        );
        if !casts || shadowed.contains(&owner) {
            continue;
        }
        commands.spawn((
            BlobShadow { owner },
            ShadowKey::default(),
            ShadowVerts::default(),
            ShadowPatch::default(),
        ));
    }
}

/// The box the blob is drawn by (`0x7e4480`) from `raw` in model space: its half extents about the
/// model's origin across and along (`0x7e44b3`-`0x7e44c6`), its own bottom and top, scaled
/// (`0x7e458d`), then held within [`BOX_CLAMP`]. `None` for an empty box (`0x70bd20`).
fn shadow_box([min, max]: [Vec3; 2], scale: f32) -> Option<[Vec3; 2]> {
    let half = (max - min) * 0.5;
    if half.x < DEGENERATE_EPS || half.z < DEGENERATE_EPS || max.y - min.y < DEGENERATE_EPS {
        return None;
    }
    let corner = |x: f32, y: f32, z: f32| {
        (Vec3::new(x, y, z) * scale).clamp(Vec3::splat(-BOX_CLAMP), Vec3::splat(BOX_CLAMP))
    };
    Some([
        corner(-half.x, min.y, -half.z),
        corner(half.x, max.y, half.z),
    ])
}

/// A WoW-axes box in Bevy model space, an inverted axis left inverted.
fn to_model_space([min, max]: [[f32; 3]; 2]) -> [Vec3; 2] {
    let (a, b) = (
        benilla_assets::coords::wow_to_bevy(min),
        benilla_assets::coords::wow_to_bevy(max),
    );
    // Both horizontal axes turn round.
    [Vec3::new(b.x, a.y, b.z), Vec3::new(a.x, b.y, a.z)]
}

/// Place each shadow whose inputs moved; none is left when the box degenerates or the fade reaches
/// zero.
#[allow(clippy::type_complexity)]
fn update_shadows(
    time: Res<Time>,
    catalog: Option<Res<AnimData>>,
    creatures: Option<Res<crate::entities::Creatures>>,
    shadow_assets: Option<Res<ShadowAssets>>,
    images: Res<Assets<Image>>,
    decals: WorldDecal,
    liquids: LiquidDecal,
    unit_alpha: benilla_world::model_fade::UnitRenderAlpha,
    index: Res<crate::net::GuidIndex>,
    owners: Query<
        (
            Ref<Transform>,
            Ref<ModelAnimations>,
            Ref<NetEntity>,
            Option<&crate::entities::mount::MountChild>,
            Option<&crate::net::ObjectStore>,
            Has<crate::entities::NoBlobShadow>,
            Has<benilla_world::model_fade::DespawnFade>,
        ),
        Without<BlobShadow>,
    >,
    // The mounts whose model has landed.
    mounts: Query<
        (&NetEntity, &ModelAnimations),
        (
            With<crate::entities::mount::MountBody>,
            With<ModelAnimations>,
        ),
    >,
    // A unit as the guid lookup finds it, by the guid table and the type alone (`0x4d4db0`,
    // `0x4d4df7`): no model needed.
    by_guid: Query<(&NetEntity, Option<&crate::net::ObjectStore>), Without<BlobShadow>>,
    mut shadows: Query<(&BlobShadow, &mut ShadowKey)>,
    // A once-a-second census of shadows and why the hidden ones hid, at
    // `RUST_LOG=benilla_app::blob_shadow=debug` (a `benilla::` filter matches nothing).
    mut census_at: Local<f32>,
    // The last pass's stamp of every receiver.
    mut last_receivers: Local<ReceiverStamp>,
) {
    let now = time.elapsed_secs();
    let census = now >= *census_at;
    if census {
        *census_at = now + 1.0;
    }
    let (mut n_total, mut n_placed, mut n_no_owner, mut n_flagged, mut n_no_box) =
        (0u32, 0u32, 0u32, 0u32, 0u32);
    let receivers = decals.receivers();
    let liquid_stamp = liquids.stamp();
    // Each pass leaves every placed shadow stamped as its receivers stand, so while none of them
    // changed, a settled one's stamp holds unasked.
    let all_receivers = receivers.stamp_all();
    let same_receivers = std::mem::replace(&mut *last_receivers, all_receivers) == all_receivers;
    for (shadow, mut key) in &mut shadows {
        n_total += 1;
        let Ok((unit, anims, net, mount_child, store, no_blob, fading)) = owners.get(shadow.owner)
        else {
            // `sync_shadows` despawns it next frame.
            hide(&mut key);
            n_no_owner += 1;
            continue;
        };
        let corpse = net.kind == EntityKind::Corpse;
        // The unit the walk finds by the entity's guid (`0x793a80`): none for a corpse, and a torn
        // down unit's guid finds only the unit made again beside its fading body.
        // Each with its display, its mount's display and its descriptor.
        let found = if corpse {
            None
        } else if fading {
            // The mount's row from `UNIT_FIELD_MOUNTDISPLAYID` (`0x71eddc`), its body or none.
            store
                .and_then(|s| index.0.get(&s.0.object_guid()?))
                .and_then(|&e| by_guid.get(e).ok())
                .filter(|(net, _)| matches!(net.kind, EntityKind::Player | EntityKind::Unit))
                .map(|(net, store)| {
                    let ridden = store
                        .map(|s| s.0.unit_mount_display_id())
                        .filter(|&id| id as i32 > 0);
                    (net.display_id, ridden, store)
                })
        } else {
            // The mount's row joins only while `UNIT_FIELD_MOUNTDISPLAYID` is above 0 (`0x71eddc`).
            let seated = store.is_some_and(|s| s.0.unit_mount_display_id() as i32 > 0);
            let ridden = mount_child
                .filter(|_| seated)
                .and_then(|mc| mounts.get(mc.0).ok())
                .and_then(|(m, _)| m.display_id);
            Some((net.display_id, ridden, store))
        };
        // The entity lacks the flag `0x800` (`0x793a8e`, `0x793acf`). Bones are made without it
        // (`0x743840`), and a flags change makes the entity anew (`0x7061c9`), so the live bit tells.
        let flagless = if corpse {
            store.is_some_and(|s| s.0.corpse_is_bones())
        } else {
            no_blob
        };
        // A found unit whose `UNIT_FIELD_BYTES_1` byte 0 is 9, submerged (`0x793a9d`); a rider's is
        // its own.
        let submerged = found
            .and_then(|(_, _, store)| store)
            .is_some_and(|s| s.0.unit_stand_state() == SUBMERGED);
        if flagless || submerged {
            hide(&mut key);
            n_flagged += 1;
            continue;
        }
        // The base model's flag `0x4000` skips the draw (`0x7e49fa`), copied from
        // `UNIT_FIELD_FLAGS_2` bit `0x2` (`0x73e3e1`-`0x73e3fe`); a rider's shadow is its mount's.
        if !corpse && mount_child.is_none() && store.is_some_and(|s| s.0.unit_flags2() & 0x2 != 0) {
            hide(&mut key);
            n_flagged += 1;
            continue;
        }
        // Settled: the shadow of an unmounted owner whose transform, model and display stand still,
        // at the same alpha over the same surfaces, would place the same box (most units in a city
        // stand). A rider reads its mount's scale and a fading body the unit its guid finds, so they
        // still check `key_changed` below.
        let alpha = unit_alpha.get(shadow.owner);
        if key.placed
            && !fading
            && !key.mounted
            && mount_child.is_none()
            && !unit.is_changed()
            && !anims.is_changed()
            && !net.is_changed()
            && (key.alpha - alpha).abs() <= 1.0 / 255.0
            && key.liquids == liquid_stamp
            && (same_receivers || key.receivers == receivers.stamp(&key.frame()))
        {
            n_placed += 1;
            continue;
        }
        // Until the mount's model lands, the rider stands on its feet by its own box.
        let mount = mount_child.and_then(|mc| mounts.get(mc.0).ok());
        let raw = if let Some((display, ridden, _)) = found {
            creatures
                .as_deref()
                .map(|c| to_model_space(c.unit_box(display, ridden)))
        } else {
            // The drawn model's sequence 0 box (`0x793aeb`), by the same fallback a missing one takes
            // (`0x82cf1e`); a mounted body's is its mount's.
            let drawn = mount.map_or(&*anims, |(_, m)| m);
            let stand = catalog.as_deref().map_or(0, |c| drawn.resolve(0, &c.0).id);
            drawn.find(stand).map(|c| [c.bounds_min, c.bounds_max])
        };
        // Mounted, the drawn model is the mount's, at its scale.
        let scale = (unit.scale.x * mount.map_or(1.0, |(m, _)| m.scale)).max(0.0);
        let Some([box_min, box_max]) = raw.and_then(|raw| shadow_box(raw, scale)) else {
            hide(&mut key);
            n_no_box += 1;
            continue;
        };
        // The unit's render alpha from the root (read above), which also tells a pending appear fade
        // (zero) from a settled unit, and carries the first-person fade.
        if alpha <= 0.0 {
            hide(&mut key);
            continue;
        }
        let mut next = ShadowKey {
            feet: unit.translation,
            rotation: unit.rotation,
            box_min,
            box_max,
            alpha,
            receivers: ReceiverStamp::default(),
            liquids: liquid_stamp,
            mounted: mount.is_some(),
            placed: true,
            projected: false,
        };
        next.receivers = receivers.stamp(&next.frame());
        n_placed += 1;
        if !key.placed || key_changed(&key, &next) {
            *key = next;
        }
    }
    if census && n_total > 0 {
        // The texture's content, not just its load: a white-decoded blob multiplies to nothing.
        let tex = shadow_assets.map_or("no-resource".into(), |a| {
            images.get(&a.texture).map_or("MISSING".into(), |img| {
                let (w, h) = (img.width(), img.height());
                let center = img
                    .data
                    .as_ref()
                    .and_then(|d| {
                        let i = ((h / 2) * w + w / 2) as usize * 4;
                        d.get(i..i + 4).map(|p| format!("{p:?}"))
                    })
                    .unwrap_or_else(|| "no-data".into());
                // The whole centre row: how much of the box the disc visibly fills.
                if let Some(d) = img.data.as_ref() {
                    let row: Vec<String> = (0..w as usize)
                        .map(|x| {
                            let i = ((h / 2) as usize * w as usize + x) * 4;
                            d.get(i..i + 4)
                                .map(|p| format!("{}/{}", p[0], p[3]))
                                .unwrap_or_default()
                        })
                        .collect();
                    debug!("blob row {}: {}", h / 2, row.join(" "));
                }
                format!("loaded {w}x{h} center {center} id {:?}", a.texture.id())
            })
        });
        debug!(
            "blob shadows: {n_total} ({n_placed} placed, {n_no_owner} ownerless, {n_flagged} \
             flagged, {n_no_box} without a box; {} surfaces; texture {tex})",
            receivers.count() + liquid_stamp.count()
        );
    }
}

/// The own shadow's once-a-second census lines.
fn log_self_shadow(key: &ShadowKey, frame: &DecalFrame, verts: &[EffectVertex]) {
    let (bmin, bmax) = (key.box_min, key.box_max);
    let (min_x, max_x, min_z, max_z) = (frame.min_x, frame.max_x, frame.min_z, frame.max_z);
    // Where the own shadow's projection went: vertex y against feet y tells the surface
    // stood on from a receiver below.
    let (mut y_min, mut y_max) = (f32::MAX, f32::MIN);
    let (mut x_min, mut x_max) = (f32::MAX, f32::MIN);
    let (mut z_min, mut z_max) = (f32::MAX, f32::MIN);
    for v in verts {
        y_min = y_min.min(v.pos[1]);
        y_max = y_max.max(v.pos[1]);
        x_min = x_min.min(v.pos[0]);
        x_max = x_max.max(v.pos[0]);
        z_min = z_min.min(v.pos[2]);
        z_max = z_max.max(v.pos[2]);
    }
    // Emitted XZ extents against the frame rect: a mismatch indicts the projector.
    debug!(
        "self shadow world span: x [{:.3}, {:.3}] ({:.3}), z [{:.3}, {:.3}] ({:.3}); \
         feet ({:.3}, {:.3}), yaw {:.1} deg",
        x_min,
        x_max,
        x_max - x_min,
        z_min,
        z_max,
        z_max - z_min,
        key.feet.x,
        key.feet.z,
        key.rotation
            .to_euler(bevy::math::EulerRot::YXZ)
            .0
            .to_degrees(),
    );
    debug!(
        "self shadow: feet y {:.3}, box y [{:.3}, {:.3}], {} verts, vert y [{:.3}, \
         {:.3}]",
        key.feet.y,
        key.feet.y + frame.min_y,
        key.feet.y + frame.max_y,
        verts.len(),
        y_min,
        y_max
    );
    // Per-vertex uvs: a span check cannot see a degenerate mapping.
    let uvs: Vec<String> = verts
        .iter()
        .map(|v| format!("({:.3},{:.3})", v.uv[0], v.uv[1]))
        .collect();
    debug!("self shadow uvs: {}", uvs.join(" "));
    // On the reference, HumanFemale's footprint is 0.77x0.74 yd, nearly centred.
    debug!(
        "self shadow box: bmin {:?} bmax {:?} rect x [{:.3}, {:.3}] z [{:.3}, {:.3}] \
         (extent {:.3}x{:.3}, centre offset ({:.3}, {:.3}))",
        bmin,
        bmax,
        min_x,
        max_x,
        min_z,
        max_z,
        max_x - min_x,
        max_z - min_z,
        (min_x + max_x) * 0.5,
        (min_z + max_z) * 0.5,
    );
}

/// Draw the shadow of every unit this frame's cull kept (`0x793980` over the list head
/// `0xcdb0a0`), projecting the ones that moved: one multiply draw per unit at the shadow rung, fog
/// off, the reference's shadow pass state.
#[allow(clippy::too_many_arguments)] // the projection and the draw, one pass
fn push_shadows(
    time: Res<Time>,
    assets: Option<Res<ShadowAssets>>,
    cam: Query<Entity, With<WorldCamera>>,
    (decals, liquids): (WorldDecal, LiquidDecal),
    scene: benilla_world::scene_draw::SceneShown,
    mut draw: benilla_world::particles::buffer::WorldEffectDraw,
    mut shadows: Query<(
        Entity,
        &BlobShadow,
        &mut ShadowKey,
        &mut ShadowVerts,
        &mut ShadowPatch,
    )>,
    own: Query<(), With<Embodied>>,
    // The own shadow's once-a-second census, beside [`update_shadows`]'.
    mut census_at: Local<f32>,
) {
    let Some(assets) = assets else { return };
    let Ok(cam) = cam.single() else { return };
    let mut drawn: Vec<DrawnShadow> = Vec::new();
    for (entity, shadow, key, verts, patch) in &mut shadows {
        if !key.placed || (key.projected && verts.0.is_empty()) || !scene.drawn(shadow.owner) {
            continue;
        }
        drawn.push(DrawnShadow {
            entity,
            owner: shadow.owner,
            key,
            verts,
            patch,
        });
    }
    // The projections, the pass's whole cost, are independent: each reads the shared surfaces and
    // writes only its own record, so several that moved this frame spread over the pool; one or two
    // run here, as a pool dispatch costs more than they do.
    let mut moved: Vec<&mut DrawnShadow> = drawn.iter_mut().filter(|d| !d.key.projected).collect();
    if !moved.is_empty() {
        let on = Surfaces {
            receivers: decals.receivers(),
            decals: &decals,
            liquid_stamp: liquids.stamp(),
            liquids: &liquids,
        };
        if moved.len() <= INLINE_PROJECTIONS {
            moved.iter_mut().for_each(|d| d.project(&on));
        } else {
            benilla_world::fanout::for_each_chunk_mut(&mut moved, 1, |chunk| {
                chunk.iter_mut().for_each(|d| d.project(&on));
            });
        }
    }
    let now = time.elapsed_secs();
    let census = now >= *census_at;
    if census {
        *census_at = now + 1.0;
        debug!("blob shadows: {} units drawn", drawn.len());
    }
    for shadow in &drawn {
        if census && own.contains(shadow.owner) {
            log_self_shadow(&shadow.key, &shadow.key.frame(), &shadow.verts.0);
        }
        // No receiving surface in the box: the reference's no-ground gate.
        if shadow.verts.0.is_empty() {
            continue;
        }
        // Unlit: the scene light is already in the ground it multiplies.
        let mut batch = draw
            .batch(cam, assets.texture.id())
            .shadow()
            .anchored(shadow.key.feet)
            .rung(
                benilla_world::sky_order::Rung::SHADOW_SORT,
                benilla_world::sky_order::Rung::DECAL_RASTER,
            )
            .owner(shadow.entity);
        batch.vertices(&shadow.verts.0);
        batch.tris();
    }
}

/// Up to this many re-projections run on the calling thread rather than the pool.
const INLINE_PROJECTIONS: usize = 2;

/// One shadow this frame draws.
struct DrawnShadow<'a> {
    entity: Entity,
    owner: Entity,
    key: Mut<'a, ShadowKey>,
    verts: Mut<'a, ShadowVerts>,
    patch: Mut<'a, ShadowPatch>,
}

impl DrawnShadow<'_> {
    /// Projects the placed box onto the ground.
    fn project(&mut self, on: &Surfaces) {
        let frame = self.key.frame();
        let span_v = frame.max_y - frame.min_y;
        let out = &mut self.verts.0;
        let patch = &mut *self.patch;
        out.clear();
        if span_v > 0.0 {
            // Each adds what it hits; nothing hit is the reference's no-ground gate.
            let (alpha, uv) = (|_| 1.0, |_, _| [0.0; 2]);
            patch
                .ground
                .project(out, on.decals, &on.receivers, &frame, alpha, uv);
            patch
                .liquid
                .project(out, on.liquids, on.liquid_stamp, &frame, alpha, uv);
        }
        for v in out {
            let at = Vec3::from(v.pos);
            v.uv = self.key.disc_uv(&frame, at);
            // The ramp's coordinate (`0x7e2f85`-`0x7e2fa8`): it bends within a tall face, so the
            // pixels take it, not the vertices.
            let height = (at.y - self.key.feet.y - frame.min_y) / span_v;
            v.color = [height, 0.0, 0.0, self.key.alpha];
        }
        self.key.projected = true;
    }
}

/// Take the box away, so the next eligible frame places it anew.
fn hide(key: &mut Mut<ShadowKey>) {
    // One already away is left unmarked.
    if key.placed {
        key.placed = false;
    }
}

/// Whether an input moved beyond noise: a millimetre, ~0.05°, under one colour step.
fn key_changed(a: &ShadowKey, b: &ShadowKey) -> bool {
    const POS_EPS: f32 = 1e-3;
    a.feet.distance_squared(b.feet) > POS_EPS * POS_EPS
        || a.rotation.angle_between(b.rotation) > 1e-3
        || (a.box_min - b.box_min).abs().max_element() > POS_EPS
        || (a.box_max - b.box_max).abs().max_element() > POS_EPS
        || (a.alpha - b.alpha).abs() > 1.0 / 255.0
        || a.receivers != b.receivers
        || a.liquids != b.liquids
        || a.mounted != b.mounted
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The blob shadow has mode 0 (`0x7e499f`): without bit 0 it stays off the lifts.
    #[test]
    fn the_blob_shadow_stays_off_lifts() {
        let key = ShadowKey {
            box_min: Vec3::splat(-1.0),
            box_max: Vec3::splat(1.0),
            ..Default::default()
        };
        let frame = key.frame();
        assert!(!frame.lifts);
        assert!(!frame.down_faces);
    }

    fn bare_model() -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: Vec::new(),
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    /// A unit's model raises its shadow and the model leaving drops it; a doodad host's model (no
    /// `NetEntity`) raises none.
    #[test]
    fn shadows_follow_unit_models_only() {
        let mut app = App::new();
        app.add_systems(Update, sync_shadows);
        let unit = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                bare_model(),
            ))
            .id();
        app.world_mut().spawn(bare_model());
        app.update();
        let owners = |app: &mut App| {
            let w = app.world_mut();
            w.query::<&BlobShadow>()
                .iter(w)
                .map(|s| s.owner)
                .collect::<Vec<_>>()
        };
        assert_eq!(owners(&mut app), vec![unit]);
        app.world_mut().entity_mut(unit).remove::<ModelAnimations>();
        app.update();
        assert!(owners(&mut app).is_empty(), "the unit's model left");
    }

    /// The frame's blob systems about a cull that keeps the unit when `Keep` says so, over a flat
    /// receiving ground.
    fn blob_scene() -> (App, Entity) {
        use benilla_world::particles::buffer::{begin_effect_frame, EffectQuads};
        use benilla_world::scene_list::SceneKept;
        fn cull(keep: Res<Keep>, mut units: Query<&mut SceneKept, With<NetEntity>>) {
            for mut kept in &mut units {
                kept.set_if_neq(SceneKept(keep.0));
            }
        }
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Image>>()
            .init_resource::<benilla_world::view::Viewer>()
            .init_resource::<EffectQuads>()
            .init_resource::<crate::net::GuidIndex>()
            .insert_resource(ShadowAssets {
                texture: Handle::default(),
            })
            .insert_resource(Keep(true))
            .add_systems(Update, (sync_shadows, update_shadows).chain())
            .add_systems(PostUpdate, (cull, begin_effect_frame, push_shadows).chain());
        app.world_mut().spawn(WorldCamera);
        let q = 50.0;
        app.world_mut().spawn((
            benilla_world::collision::GroundDecalSurface,
            avian3d::prelude::Collider::trimesh(
                vec![
                    Vec3::new(-q, 0.0, -q),
                    Vec3::new(q, 0.0, -q),
                    Vec3::new(q, 0.0, q),
                    Vec3::new(-q, 0.0, q),
                ],
                vec![[0, 2, 1], [0, 3, 2]],
            ),
        ));
        // The display's row holds the Stand clip's box.
        app.insert_resource(rows([(BODY, 0.0, [[-0.5, -0.5, 0.0], [0.5, 0.5, 2.0]])]));
        let unit = app
            .world_mut()
            .spawn((
                net(EntityKind::Unit, BODY, 1.0),
                standing_model(),
                Transform::default(),
                Visibility::Inherited,
                SceneKept(true),
            ))
            .id();
        (app, unit)
    }

    /// The scene's body display.
    const BODY: u32 = 7;

    /// The creature tables with one display per `(id, MountHeight, geometry box)`.
    fn rows<const N: usize>(rows: [(u32, f32, [[f32; 3]; 2]); N]) -> crate::entities::Creatures {
        crate::entities::Creatures::from_catalog(benilla_formats::CreatureCatalog::from_geo_boxes(
            rows,
        ))
    }

    fn net(kind: EntityKind, display: u32, scale: f32) -> NetEntity {
        NetEntity {
            kind,
            display_id: Some(display),
            scale,
        }
    }

    /// A model whose Stand clip's box is a yard square and two high.
    fn standing_model() -> ModelAnimations {
        let mut model = bare_model();
        model.clips.push(benilla_assets::AnimClip {
            anim_id: 0,
            seq_index: 0,
            node: Default::default(),
            looping: true,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 1.0,
            bounds_min: Vec3::new(-0.5, 0.0, -0.5),
            bounds_max: Vec3::new(0.5, 2.0, 0.5),
            events: Default::default(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
        });
        model
    }

    /// The descriptor with one field set.
    fn field(at: u16, value: u32) -> crate::net::ObjectStore {
        crate::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(at, value)]))
    }

    /// The blob's box as `[half width, half length, up, down]`, across and along the facing at
    /// yaw 0; `None` with no box placed.
    fn blob_box(app: &mut App, owner: Entity) -> Option<[f32; 4]> {
        app.update();
        let world = app.world_mut();
        let (_, key) = world
            .query::<(&BlobShadow, &ShadowKey)>()
            .iter(world)
            .find(|(shadow, _)| shadow.owner == owner)?;
        let frame = key.placed.then(|| key.frame())?;
        assert!(
            (frame.min_x + frame.max_x).abs() < 1e-5 && (frame.min_z + frame.max_z).abs() < 1e-5,
            "centred on the model's origin"
        );
        Some([frame.max_x, frame.max_z, frame.max_y, -frame.min_y])
    }

    fn assert_box(got: Option<[f32; 4]>, want: [f32; 4], what: &str) {
        let near = got.is_some_and(|g| g.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-4));
        assert!(near, "{what}: {got:?}, not {want:?}");
    }

    /// The walk takes a unit's box from its model row (`0x793aac`, copied at `0x71edb3`-`0x71edd3`),
    /// and the draw keeps its half extents about the model's origin (`0x7e44b3`-`0x7e44c6`).
    #[test]
    fn a_units_blob_box_is_its_model_rows() {
        let (mut app, unit) = blob_scene();
        app.insert_resource(rows([(BODY, 0.0, [[-1.0, -0.25, -0.5], [3.0, 0.75, 2.5]])]));
        assert_box(blob_box(&mut app, unit), [0.5, 2.0, 1.5, 2.5], "yaw 0");
        app.world_mut().get_mut::<Transform>(unit).unwrap().rotation =
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        assert_box(blob_box(&mut app, unit), [2.0, 0.5, 1.5, 2.5], "yaw 90");
        // A box with no height is empty (`0x7e4a10`), and a unit with no model row has none.
        let (mut app, unit) = blob_scene();
        app.insert_resource(rows([(BODY, 0.0, [[-1.0, -1.0, 1.0], [1.0, 1.0, 1.0]])]));
        assert!(blob_box(&mut app, unit).is_none(), "flat");
        let (mut app, unit) = blob_scene();
        app.insert_resource(rows([]));
        assert!(blob_box(&mut app, unit).is_none(), "no row");
    }

    /// The box is scaled (`0x7e458d`), then each corner is held within 5 yd (`0x7e45a8`-`0x7e45f9`).
    #[test]
    fn a_large_units_blob_box_is_held_within_five_yards() {
        let (mut app, unit) = blob_scene();
        app.insert_resource(rows([(BODY, 0.0, [[-2.0, -1.0, -0.5], [2.0, 1.0, 4.0]])]));
        app.world_mut().get_mut::<Transform>(unit).unwrap().scale = Vec3::splat(3.0);
        // The length's 6 and the top's 12 are held at 5; the width's 3 and the bottom's 1.5 stay.
        let held = [3.0, 5.0, 3.25, 3.25 * 5.0 / 3.0];
        assert_box(blob_box(&mut app, unit), held, "scale 3");
    }

    /// While `UNIT_FIELD_MOUNTDISPLAYID` is above 0 (`0x71eddc`), the rider's box rises by the
    /// mount's `MountHeight` less half its own height (`0x71ee30`-`0x71ee54`) and joins the mount's
    /// (`0x71ee57`), at the mounted model's scale.
    #[test]
    fn a_mounted_units_blob_box_joins_rider_and_mount() {
        use benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        const MOUNT: u32 = 9;
        let (mut app, unit) = blob_scene();
        app.insert_resource(rows([
            (BODY, 0.0, [[-0.5, -0.5, 0.0], [0.5, 0.5, 2.0]]),
            (MOUNT, 1.5, [[-2.0, -0.6, -0.1], [1.0, 0.8, 1.8]]),
        ]));
        let mount = app
            .world_mut()
            .spawn((
                net(EntityKind::Unit, MOUNT, 1.25),
                standing_model(),
                crate::entities::mount::MountBody { host: unit },
            ))
            .id();
        app.world_mut().get_mut::<Transform>(unit).unwrap().scale = Vec3::splat(1.2);
        app.world_mut().entity_mut(unit).insert((
            crate::entities::mount::MountChild(mount),
            field(FIELD_UNIT_MOUNTDISPLAYID, MOUNT),
        ));
        // Joined: length -2 to 1, width -0.6 to 0.8, height -0.1 to 2.5, at 1.2 x 1.25.
        let joined = [1.05, 2.25, 1.95, 3.25];
        assert_box(blob_box(&mut app, unit), joined, "mounted");
        // The field cleared while the mount's model stays, as under passengers.
        app.world_mut()
            .entity_mut(unit)
            .insert(field(FIELD_UNIT_MOUNTDISPLAYID, 0));
        let own = [0.75, 0.75, 1.5, 2.5];
        assert_box(blob_box(&mut app, unit), own, "field cleared");
        // Dismounted, standing still.
        app.world_mut()
            .entity_mut(unit)
            .remove::<crate::entities::mount::MountChild>();
        assert_box(blob_box(&mut app, unit), [0.6, 0.6, 1.2, 2.0], "dismounted");
    }

    /// The scene's body as a corpse with these `CORPSE_FIELD_FLAGS`.
    fn corpse_scene(flags: u32) -> (App, Entity) {
        let (mut app, corpse) = blob_scene();
        app.insert_resource(rows([(BODY, 0.0, [[-3.0, -3.0, 0.0], [3.0, 3.0, 3.0]])]));
        app.world_mut().entity_mut(corpse).insert((
            net(EntityKind::Corpse, BODY, 1.0),
            field(benilla_protocol::field::FIELD_CORPSE_FLAGS, flags),
        ));
        (app, corpse)
    }

    /// The walk finds no unit for a corpse (`0x793a8a`) and draws its blob by the box of the
    /// model's sequence 0 (`0x793aeb`, `0x793af8`), not by its model row.
    #[test]
    fn a_flesh_corpse_casts_a_blob_by_its_stand_box() {
        let (mut app, corpse) = corpse_scene(0x4);
        let stand = [0.5, 0.5, 1.0, 5.0 / 3.0];
        assert_box(blob_box(&mut app, corpse), stand, "flesh");
        assert!(blob_drawn(&mut app, true), "kept");
        assert!(!blob_drawn(&mut app, false), "left out");
    }

    /// A corpse with `CORPSE_FIELD_FLAGS` bit `0x1`, bones, has its map entity made without the
    /// blob's flag (`0x74383c`-`0x743842`, `0x781ac0`), and a change of the flags makes the entity
    /// anew (`0x706153`, `0x7061c9`).
    #[test]
    fn a_corpse_turned_to_bones_casts_no_blob() {
        let (mut app, corpse) = corpse_scene(0);
        assert!(blob_drawn(&mut app, true), "flesh");
        let mut turned = |flags: u32| {
            app.world_mut()
                .entity_mut(corpse)
                .insert(field(benilla_protocol::field::FIELD_CORPSE_FLAGS, flags));
            blob_drawn(&mut app, true)
        };
        assert!(!turned(0x1), "bones");
        assert!(turned(0x4), "flesh again");
        let (mut app, _) = corpse_scene(0x5);
        assert!(!blob_drawn(&mut app, true), "made as bones");
    }

    /// The scene's body with a wide model row, holding `fields`, its blob placed as a live unit's.
    fn wide_scene(fields: &[(u16, u32)]) -> (App, Entity) {
        let (mut app, unit) = blob_scene();
        app.insert_resource(rows([(BODY, 0.0, [[-3.0, -3.0, 0.0], [3.0, 3.0, 3.0]])]));
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(fields),
            ));
        (app, unit)
    }

    /// The blob box of the scene's Stand clip at scale 1.
    const STAND: [f32; 4] = [0.5, 0.5, 1.0, 5.0 / 3.0];
    /// The blob box of [`wide_scene`]'s model row.
    const WIDE: [f32; 4] = [3.0, 3.0, 1.5, 2.5];

    /// A unit's disable leaves its map entity fading (`0x743dcc`) and frees its guid (`0x4d6fe8`),
    /// so the walk finds no unit for it (`0x793a8a`) and draws by the box of the drawn model's
    /// sequence 0 (`0x793aeb`), row or no row.
    #[test]
    fn a_torn_down_units_blob_box_is_its_stand_box() {
        let (mut app, unit) = wide_scene(&[]);
        assert_box(blob_box(&mut app, unit), WIDE, "live");
        crate::net::tear_down(app.world_mut().entity_mut(unit));
        assert_box(blob_box(&mut app, unit), STAND, "torn down");
        assert!(blob_drawn(&mut app, true), "kept");
        assert!(!blob_drawn(&mut app, false), "left out");
        let (mut app, unit) = wide_scene(&[]);
        app.insert_resource(rows([]));
        assert!(blob_box(&mut app, unit).is_none(), "live, no row");
        crate::net::tear_down(app.world_mut().entity_mut(unit));
        assert_box(blob_box(&mut app, unit), STAND, "torn down, no row");
    }

    /// A mounted unit's map entity draws the mount's model (`0x6e6f80`), so torn down its blob goes
    /// by the mount's sequence 0 (`0x793aeb`).
    #[test]
    fn a_torn_down_mounted_units_blob_box_is_its_mounts_stand_box() {
        use benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        let (mut app, unit) = wide_scene(&[(FIELD_UNIT_MOUNTDISPLAYID, BODY)]);
        let mut model = standing_model();
        model.clips[0].bounds_min = Vec3::new(-0.8, 0.0, -1.6);
        model.clips[0].bounds_max = Vec3::new(0.8, 2.4, 1.6);
        let mount = app
            .world_mut()
            .spawn((
                net(EntityKind::Unit, BODY, 1.25),
                model,
                crate::entities::mount::MountBody { host: unit },
            ))
            .id();
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::entities::mount::MountChild(mount));
        let live = blob_box(&mut app, unit).expect("live");
        assert!((live[0] - 3.75).abs() < 1e-4, "live: {live:?}");
        crate::net::tear_down(app.world_mut().entity_mut(unit));
        let stand = [1.0, 2.0, 1.5, 2.5];
        assert_box(blob_box(&mut app, unit), stand, "torn down");
    }

    /// The stand state is a found unit's (`0x793a9d`): a submerged unit torn down casts a blob. The
    /// entity's flag `0x800` (`0x793acf`) and the model's `0x4000` (`0x7e49fa`) still hold it back.
    #[test]
    fn a_torn_down_unit_casts_a_blob_whatever_its_stand_state() {
        use benilla_protocol::field::{FIELD_UNIT_BYTES_1, FIELD_UNIT_FLAGS_2};
        let (mut app, unit) = wide_scene(&[(FIELD_UNIT_BYTES_1, 9)]);
        assert!(!blob_drawn(&mut app, true), "submerged");
        crate::net::tear_down(app.world_mut().entity_mut(unit));
        assert!(blob_drawn(&mut app, true), "submerged, torn down");

        let (mut app, unit) = wide_scene(&[]);
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::entities::NoBlobShadow);
        crate::net::tear_down(app.world_mut().entity_mut(unit));
        assert!(!blob_drawn(&mut app, true), "made without the flag");

        let (mut app, unit) = wide_scene(&[(FIELD_UNIT_FLAGS_2, 0x2)]);
        crate::net::tear_down(app.world_mut().entity_mut(unit));
        assert!(!blob_drawn(&mut app, true), "the model's flag");
    }

    /// The walk looks the entity's guid up as it draws (`0x793a80`), by the guid table and the type
    /// alone (`0x4d4db0`, `0x4d4df7`), so a body fading out beside its unit made again goes by the
    /// new unit's box and stand state (`0x793a9d`, `0x793aac`) before the new unit's model is built,
    /// its mount's row taken from `UNIT_FIELD_MOUNTDISPLAYID` (`0x71eddc`).
    #[test]
    fn a_fading_body_beside_its_unit_made_again_goes_by_the_new_unit() {
        use benilla_protocol::field::{
            FIELD_OBJECT_GUID, FIELD_UNIT_BYTES_1, FIELD_UNIT_MOUNTDISPLAYID,
        };
        const GUID: u32 = 0xB0B;
        const MOUNT: u32 = 9;
        let (mut app, body) = wide_scene(&[(FIELD_OBJECT_GUID, GUID)]);
        app.insert_resource(rows([
            (BODY, 0.0, [[-3.0, -3.0, 0.0], [3.0, 3.0, 3.0]]),
            (MOUNT, 2.0, [[-5.0, -4.0, -1.0], [5.0, 4.0, 1.0]]),
        ]));
        crate::net::tear_down(app.world_mut().entity_mut(body));
        assert_box(blob_box(&mut app, body), STAND, "alone");
        let fresh = |stand: u32, mount: u32| {
            crate::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_GUID, GUID),
                (FIELD_UNIT_BYTES_1, stand),
                (FIELD_UNIT_MOUNTDISPLAYID, mount),
            ]))
        };
        // Made again, its model not yet built.
        let unit = app
            .world_mut()
            .spawn((
                net(EntityKind::Unit, BODY, 1.0),
                Transform::default(),
                fresh(0, 0),
            ))
            .id();
        app.world_mut()
            .resource_mut::<crate::net::GuidIndex>()
            .0
            .insert(u64::from(GUID), unit);
        assert_box(blob_box(&mut app, body), WIDE, "made again, no model");
        app.world_mut().entity_mut(unit).insert(fresh(9, 0));
        assert!(blob_box(&mut app, body).is_none(), "submerged, no model");
        // Mounted with no mount body: the rider's row rises by 2 less 1.5 and joins the mount's.
        app.world_mut().entity_mut(unit).insert(fresh(0, MOUNT));
        assert_box(
            blob_box(&mut app, body),
            [4.0, 5.0, 2.25, 3.75],
            "mounted, no mount body",
        );
        app.world_mut()
            .entity_mut(unit)
            .insert((standing_model(), fresh(0, 0)));
        assert_box(blob_box(&mut app, body), WIDE, "made again");
        app.world_mut().entity_mut(unit).insert(fresh(9, 0));
        assert!(blob_box(&mut app, body).is_none(), "submerged");
        app.world_mut()
            .resource_mut::<crate::net::GuidIndex>()
            .0
            .remove(&u64::from(GUID));
        crate::net::tear_down(app.world_mut().entity_mut(unit));
        assert_box(blob_box(&mut app, body), STAND, "gone again");
    }

    /// What the scene cull answers for the unit this frame.
    #[derive(Resource)]
    struct Keep(bool);

    /// Whether the frame drew a blob, the scene cull keeping the unit or not.
    fn blob_drawn(app: &mut App, keep: bool) -> bool {
        app.insert_resource(Keep(keep));
        app.update();
        let quads = app
            .world()
            .resource::<benilla_world::particles::buffer::EffectQuads>();
        !quads.draws.is_empty()
    }

    /// The blob draws from the walk of the entities this frame's cull kept (`0x793980` over the
    /// list head `0xcdb0a0`, linked at `0x7931f3`-`0x7931f8`): a unit left out last frame and kept
    /// this one draws its blob this frame, and one left out this frame draws none.
    #[test]
    fn the_blob_follows_this_frames_cull() {
        let (mut app, unit) = blob_scene();
        let kept = [true, false, false, true, false];
        let drawn = kept.map(|kept| blob_drawn(&mut app, kept));
        assert_eq!(drawn, kept, "each frame by its own cull");
        // Moved while left out: the blob lands where the unit stands.
        let at = Vec3::new(20.0, 0.0, 5.0);
        app.world_mut()
            .get_mut::<Transform>(unit)
            .unwrap()
            .translation = at;
        assert!(!blob_drawn(&mut app, false), "left out, moving");
        assert!(blob_drawn(&mut app, true), "kept again, moved");
        let quads = app
            .world()
            .resource::<benilla_world::particles::buffer::EffectQuads>();
        assert!(
            quads
                .verts
                .iter()
                .all(|v| Vec3::from(v.pos).distance(at) < 2.0),
            "under the unit"
        );
    }

    /// The vertices the frame drew the unit's blob with.
    fn blob_verts(app: &mut App) -> Vec<EffectVertex> {
        assert!(blob_drawn(app, true), "drawn");
        app.world()
            .resource::<benilla_world::particles::buffer::EffectQuads>()
            .verts
            .clone()
    }

    /// The disc spans the unit's own box turned with it (`0x7e4792`-`0x7e488d`), not the
    /// axis-aligned bounds of the turned box: a long body at 45 degrees keeps a narrow shadow.
    #[test]
    fn the_disc_lies_along_its_unit() {
        // 4 yd long, 1 yd wide.
        let long = [[-2.0, -0.5, 0.0], [2.0, 0.5, 2.0]];
        for yaw in [0.0_f32, 0.5, std::f32::consts::FRAC_PI_4, 2.0] {
            let (mut app, unit) = blob_scene();
            app.insert_resource(rows([(BODY, 0.0, long)]));
            let turn = Quat::from_rotation_y(yaw);
            app.world_mut().get_mut::<Transform>(unit).unwrap().rotation = turn;
            let (front, left) = (turn * Vec3::NEG_Z, turn * Vec3::NEG_X);
            for v in blob_verts(&mut app) {
                let at = Vec3::from(v.pos);
                let want = [0.5 + at.dot(left), 0.5 - at.dot(front) / 4.0];
                assert!(
                    (v.uv[0] - want[0]).abs() < 1e-4 && (v.uv[1] - want[1]).abs() < 1e-4,
                    "yaw {yaw}: {:?} at {at}, not {want:?}",
                    v.uv
                );
            }
        }
    }

    /// The ramp goes by the height in the box (`0x7e2f85`-`0x7e2fa8`): feet on flat ground stand at
    /// five eighths, where it is full, and a wall that spans the box carries the whole ramp, at the
    /// unit's alpha at every corner.
    #[test]
    fn the_ramp_goes_by_the_height_in_the_box() {
        let (mut app, _) = blob_scene();
        for v in blob_verts(&mut app) {
            assert!((v.color[0] - 0.625).abs() < 1e-5, "{:?}", v.color);
            assert_eq!(v.color[1..], [0.0, 0.0, 1.0]);
        }
        let (mut app, _) = blob_scene();
        app.world_mut().spawn((
            benilla_world::collision::GroundDecalSurface,
            avian3d::prelude::Collider::trimesh(
                vec![
                    Vec3::new(-9.0, -9.0, 0.25),
                    Vec3::new(9.0, -9.0, 0.25),
                    Vec3::new(0.0, 90.0, 0.25),
                ],
                vec![[0, 1, 2]],
            ),
        ));
        let wall: Vec<EffectVertex> = blob_verts(&mut app)
            .into_iter()
            .filter(|v| v.pos[1].abs() > 1e-3)
            .collect();
        let at = |end: f32| wall.iter().any(|v| (v.color[0] - end).abs() < 1e-4);
        assert!(at(0.0) && at(1.0), "both ends of the box");
        assert!(wall.iter().all(|v| v.color[3] == 1.0), "the unit's alpha");
    }

    /// A ceiling within the blob's box takes no shadow: the blob passes mode 0 (`0x7e499f`), without
    /// the bit that keeps the faces that point down.
    #[test]
    fn the_blob_leaves_out_a_face_that_points_down() {
        let (mut app, _) = blob_scene();
        app.world_mut().spawn((
            benilla_world::collision::GroundDecalSurface,
            avian3d::prelude::Collider::trimesh(
                vec![
                    Vec3::new(-9.0, 0.5, -9.0),
                    Vec3::new(9.0, 0.5, -9.0),
                    Vec3::new(0.0, 0.5, 9.0),
                ],
                vec![[0, 1, 2]],
            ),
        ));
        let verts = blob_verts(&mut app);
        assert!(verts.iter().all(|v| v.pos[1].abs() < 1e-3), "the ground");
    }

    /// A wading unit's shadow lies on the water's surface too, not on the bed alone (`0x7e49a1`).
    #[test]
    fn the_blob_lies_on_the_water_a_unit_wades_in() {
        let (mut app, _) = blob_scene();
        benilla_world::liquid::spawn_test_liquid_face(
            app.world_mut(),
            [
                Vec3::new(-9.0, 0.5, -9.0),
                Vec3::new(-9.0, 0.5, 27.0),
                Vec3::new(27.0, 0.5, -9.0),
            ],
        );
        let verts = blob_verts(&mut app);
        let at = |y: f32| verts.iter().filter(|v| (v.pos[1] - y).abs() < 1e-4).count();
        assert!(at(0.0) > 0 && at(0.5) > 0, "the bed and the water");
        assert_eq!(at(0.0) + at(0.5), verts.len());
    }

    /// A GameObject's deck, `half` a side and facing up.
    fn deck(half: f32, at: Vec3) -> impl Bundle {
        (
            benilla_world::decal::PosedDecalSurface(avian3d::prelude::Collider::trimesh(
                vec![
                    Vec3::new(-half, 0.0, -half),
                    Vec3::new(half, 0.0, -half),
                    Vec3::new(half, 0.0, half),
                    Vec3::new(-half, 0.0, half),
                ],
                vec![[0, 2, 1], [0, 3, 2]],
            )),
            Transform::from_translation(at),
            Visibility::Inherited,
        )
    }

    /// The blob lands on a GameObject's world model (`0x7a6997`), not on a hidden one (`0x7a6a11`),
    /// and is gathered again at every draw (`0x7e35f0`): under a unit that stands still it follows a
    /// deck that arrives, moves, hides, shows and leaves.
    #[test]
    fn the_blob_follows_a_deck_under_a_still_unit() {
        let (mut app, _) = blob_scene();
        // The heights beside the ground's that the blob lies at.
        let heights = |app: &mut App| {
            let mut at: Vec<i32> = blob_verts(app)
                .iter()
                .map(|v| (v.pos[1] * 100.0).round() as i32)
                .filter(|&y| y != 0)
                .collect();
            at.dedup();
            at
        };
        assert!(heights(&mut app).is_empty(), "the ground alone");
        let ship = app
            .world_mut()
            .spawn(deck(20.0, Vec3::new(0.0, 0.5, 0.0)))
            .id();
        assert_eq!(heights(&mut app), [50], "arrived");
        app.world_mut()
            .get_mut::<Transform>(ship)
            .unwrap()
            .translation
            .y = 0.25;
        assert_eq!(heights(&mut app), [25], "moved");
        app.world_mut().entity_mut(ship).insert(Visibility::Hidden);
        assert!(heights(&mut app).is_empty(), "hidden");
        app.world_mut()
            .entity_mut(ship)
            .insert(Visibility::Inherited);
        assert_eq!(heights(&mut app), [25], "shown again");
        app.world_mut().despawn(ship);
        assert!(heights(&mut app).is_empty(), "left");
    }

    /// Under a unit that stands still on a destructible building the blob lies on the state drawn: the
    /// old model's faces until the new one is built, then the new one's, and on the ground alone in a
    /// state whose model takes no decal.
    #[test]
    fn the_blob_follows_a_change_of_a_buildings_state() {
        use crate::entities::destructible::tests::{
            building_with_floors, draw_building, flagged, read_destroyed, DAMAGED, DESTROYED,
        };
        let (mut app, _) = blob_scene();
        app.add_plugins((bevy::app::TaskPoolPlugin::default(), AssetPlugin::default()));
        let building = building_with_floors(app.world_mut(), Vec3::ZERO);
        // The heights beside the ground's that the blob lies at.
        let heights = |app: &mut App| {
            draw_building(app.world_mut(), building);
            let mut at: Vec<i32> = blob_verts(app)
                .iter()
                .map(|v| (v.pos[1] * 100.0).round() as i32)
                .filter(|&y| y != 0)
                .collect();
            at.dedup();
            at
        };
        let turn = |app: &mut App, flags: u32| {
            app.world_mut().entity_mut(building).insert(flagged(flags));
        };
        assert_eq!(heights(&mut app), [50], "intact");
        turn(&mut app, DESTROYED);
        for _ in 0..2 {
            assert_eq!(heights(&mut app), [50], "destroyed, its model not read yet");
        }
        read_destroyed(app.world_mut());
        assert_eq!(heights(&mut app), [25], "destroyed");
        turn(&mut app, DAMAGED);
        assert_eq!(heights(&mut app), [25], "damaged, its model not built yet");
        assert!(heights(&mut app).is_empty(), "damaged");
        turn(&mut app, 0);
        heights(&mut app);
        assert_eq!(heights(&mut app), [50], "intact again");
    }

    /// A ship that sails elsewhere leaves a settled unit's projection as it is; once it is under the
    /// unit, the blob is projected again.
    #[test]
    fn a_ship_elsewhere_projects_no_blob_again() {
        let (mut app, _) = blob_scene();
        let ship = app
            .world_mut()
            .spawn(deck(20.0, Vec3::new(300.0, 0.5, 0.0)))
            .id();
        assert!(blob_drawn(&mut app, true));
        // A mark in the cached triangles, which a new projection takes away.
        let world = app.world_mut();
        let mut cached = world.query::<&mut ShadowVerts>();
        cached.single_mut(world).unwrap().0[0].uv = [9.0; 2];
        let marked = |app: &mut App| blob_verts(app).iter().any(|v| v.uv == [9.0; 2]);
        for x in [280.0, 200.0, 100.0] {
            let mut pose = app.world_mut().get_mut::<Transform>(ship).unwrap();
            pose.translation.x = x;
            assert!(marked(&mut app), "the ship at {x}");
        }
        let mut pose = app.world_mut().get_mut::<Transform>(ship).unwrap();
        pose.translation.x = 15.0;
        assert!(!marked(&mut app), "under the unit");
    }

    /// A hidden unit casts none, and one shown again casts on that frame.
    #[test]
    fn a_hidden_unit_casts_no_blob() {
        let (mut app, unit) = blob_scene();
        assert!(blob_drawn(&mut app, true), "shown");
        app.world_mut().entity_mut(unit).insert(Visibility::Hidden);
        assert!(!blob_drawn(&mut app, true), "hidden");
        app.world_mut()
            .entity_mut(unit)
            .insert(Visibility::Inherited);
        assert!(blob_drawn(&mut app, true), "shown again");
    }

    /// The blob's draw tests the model's flag `0x4000` (`0x7e49fa`), the unit's
    /// `UNIT_FIELD_FLAGS_2` bit `0x2` (`0x73e3e1`-`0x73e3fe`): a flagged base model casts none.
    #[test]
    fn a_flagged_base_model_casts_no_blob() {
        let (mut app, unit) = blob_scene();
        let flags = |app: &mut App, bits: u32| {
            app.world_mut()
                .entity_mut(unit)
                .insert(crate::net::ObjectStore(
                    benilla_protocol::ObjectFields::from_pairs(&[(
                        benilla_protocol::field::FIELD_UNIT_FLAGS_2,
                        bits,
                    )]),
                ));
        };
        flags(&mut app, 0x2);
        assert!(!blob_drawn(&mut app, true), "bit 0x2");
        flags(&mut app, 0);
        assert!(blob_drawn(&mut app, true), "cleared");
    }

    /// The kept-entity walk skips a unit whose `UNIT_FIELD_BYTES_1` byte 0 is 9, submerged
    /// (`0x793a9d`), mounted or not, though nothing else about it moved.
    #[test]
    fn a_submerged_unit_casts_no_blob() {
        for mounted in [false, true] {
            let (mut app, unit) = blob_scene();
            if mounted {
                let mount = app.world_mut().spawn_empty().id();
                app.world_mut()
                    .entity_mut(unit)
                    .insert(crate::entities::mount::MountChild(mount));
            }
            let mut drawn = |state: u32| {
                app.world_mut()
                    .entity_mut(unit)
                    .insert(crate::net::ObjectStore(
                        benilla_protocol::ObjectFields::from_pairs(&[(
                            benilla_protocol::field::FIELD_UNIT_BYTES_1,
                            state | 0x0900,
                        )]),
                    ));
                blob_drawn(&mut app, true)
            };
            assert!(drawn(0), "standing, mounted {mounted}");
            assert!(!drawn(9), "submerged, mounted {mounted}");
            assert!(drawn(0), "emerged, mounted {mounted}");
            assert!(drawn(7), "dead, mounted {mounted}");
        }
    }

    /// The map entity of a creature whose template `type_flags` has bit `0x2000000` is made without
    /// the blob's flag (`0x743863`-`0x74386c`, `0x781abb`-`0x781ac0`), which the kept-entity walk
    /// tests (`0x793a8e`). The answer is taken once, as the entity is made.
    #[test]
    fn a_creature_flagged_for_no_blob_casts_none() {
        const NO_BLOB: u32 = 0x200_0000;
        let drawn = |kind: EntityKind, before: Option<u32>, after: Option<u32>, mounted: bool| {
            let record = |app: &mut App, type_flags: u32| {
                app.world_mut()
                    .resource_mut::<crate::names::NameCache>()
                    .insert_creature(
                        7,
                        Some(crate::names::CreatureRecord {
                            type_flags,
                            ..Default::default()
                        }),
                    );
            };
            let (mut app, unit) = blob_scene();
            app.init_resource::<crate::names::NameCache>()
                .init_resource::<crate::entities::MapLinks>()
                .add_observer(crate::entities::queue_map_link_order)
                .add_systems(Update, crate::entities::stamp_arrivals.before(sync_shadows));
            if let Some(flags) = before {
                record(&mut app, flags);
            }
            // The create: the descriptor with the entity.
            app.world_mut().entity_mut(unit).remove::<NetEntity>();
            app.world_mut().entity_mut(unit).insert((
                crate::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_ENTRY,
                    7,
                )])),
                net(kind, BODY, 1.0),
            ));
            if mounted {
                let mount = app.world_mut().spawn_empty().id();
                app.world_mut()
                    .entity_mut(unit)
                    .insert(crate::entities::mount::MountChild(mount));
            }
            let first = blob_drawn(&mut app, true);
            if let Some(flags) = after {
                record(&mut app, flags);
            }
            (first, blob_drawn(&mut app, true))
        };
        let (none, both) = ((false, false), (true, true));
        let unit = EntityKind::Unit;
        assert_eq!(drawn(unit, Some(NO_BLOB), None, false), none, "flagged");
        assert_eq!(drawn(unit, Some(NO_BLOB), None, true), none, "mounted");
        assert_eq!(drawn(unit, Some(!NO_BLOB), None, false), both, "bit clear");
        assert_eq!(drawn(unit, None, None, false), both, "no record");
        assert_eq!(
            drawn(unit, None, Some(NO_BLOB), false),
            both,
            "a record answered after the create leaves the entity as made"
        );
        let player = EntityKind::Player;
        assert_eq!(
            drawn(player, Some(NO_BLOB), None, false),
            both,
            "a player has no creature record"
        );
    }
}
