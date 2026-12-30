//! The one shared global light, as the reference has a single scene light every draw reads.
//!
//! One persistent storage buffer, which every material binds at `storage(90)`: [`build_light_data`]
//! packs the resolved light each frame and [`upload_light`] writes it in place. Material assets
//! are never mutated after creation, since Bevy rebuilds the bind group of a mutated material.

use benilla_formats::LiquidKind;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::{Buffer, BufferDescriptor, BufferUsages};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::{Render, RenderApp, RenderSystems};

use super::prop_probes::{MAX_PROP_PROBES, PROBE_ROWS};
use super::WowLighting;
use crate::dev_state::DebugState;
use crate::ext_shadow::{shadow_value, ExtShadowQuality};
use crate::view::ViewDistance;
use crate::view::Viewer;
use crate::view::WorldCamera;

/// The shared light, std430-packed as `vec4<f32>` rows (all `vec4`, so std430 equals std140). Every
/// shader that binds the buffer (`wow_model`, `terrain`, `liquid`, `wdl`, `wow_effect`,
/// `static_gx`) mirrors this row order as a prefix; keep them in sync.
///   0 light_ambient (w=the character ambient, a unit's ambient multiplier) · 1 light_diffuse
///   (w=clamp on) · 2 light_sun ·
///   3 light_spec (w=terrain shininess 20) · 4 fog_color (w=enable) ·
///   5 fog_params (x=start y=end z=cutoff w=farclip) ·
///   6-9 the ground layers' slides (`GroundSlide`), read by `terrain`, 0 with no sliding layer
///      resident · 10-11 unused · 12 shadow_mode (w=mode 5) ·
///   13-14 water river {shallow,deep} (w=alpha) · 15-16 water ocean (the same) ·
///   17 grade: `.x` the SIDN night fraction ·
///   18 wmo_fog_color · 19 wmo_fog_params (x=start y=end): the interior fog triple, read by
///      interior-tagged content in place of 4-5 ·
///   20 point_count (x = live entries, y = the horizon's far plane, read by `wdl`, z = the scene
///      fog's rate, w = the interior fog's) · 21+ the point-light table, two rows per light,
///      `[pos.xyz, range]` and `[rgb, 0]`, here because Bevy's clusterable buffer is
///      fragment-only in the view layout and the point term is per vertex.
///
/// The GPU buffer is larger: the interior-prop probes and the skin-palette regions follow this
/// prefix. They stay out of this struct because the extract clones it by value every frame, and
/// ~900 KB overflowed a render thread's stack.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct LightStd430 {
    rows: [[f32; 4]; LIGHT_HEADER_ROWS],
    points: [[f32; 4]; 2 * MAX_POINT_LIGHTS],
}

/// Header row count of the layout above (rows 0..=20), which every light blob sizes against.
pub const LIGHT_HEADER_ROWS: usize = 21;

/// Packs the model-lighting core from `(ambient, diffuse, sun_dir)` and leaves every other lane
/// alone: rows 0-2, the exterior M2 lane's light, its diffuse at intensity 1. Producers call this
/// and never copy the layout.
pub fn pack_model_core_rows(
    rows: &mut [[f32; 4]; LIGHT_HEADER_ROWS],
    ambient: [f32; 3],
    diffuse: [f32; 3],
    sun_dir: Vec3,
) {
    rows[0] = [ambient[0], ambient[1], ambient[2], 1.0]; // 0 light_ambient (w=character ambient 1)
    rows[1] = [diffuse[0], diffuse[1], diffuse[2], 1.0]; // 1 light_diffuse (w=clamp on)
    rows[2] = [sun_dir.x, sun_dir.y, sun_dir.z, 1.0]; // 2 light_sun
}

/// The reference commits a point light's diffuse raw, `colour × intensity × modelFade`, over-gamut
/// included: its packer stores a peak-normalized byte colour and the peak `max(1, r, g, b)`, and
/// the light setup decodes them back before the GL light is set. Saturation comes from the
/// per-vertex clamp of the summed lighting, never from the commit. Deviation: the round trip's
/// 8-bit quantization is skipped, because it moves a channel by under 0.5 %.
pub fn commit_raw(rgb: [f32; 3]) -> [f32; 3] {
    rgb.map(|c| c.max(0.0))
}

/// A point light's committed colour: dividing by 4π undoes the spawn's premultiply, so it is the
/// authored `colour × intensity`, committed raw ([`commit_raw`]). The packed table and the WMO
/// groups' lamps ([`super::group_lamps`]) both upload it.
pub(super) fn point_rgb(pl: &WorldPointLight) -> [f32; 3] {
    let c = pl.color;
    let s = pl.intensity / (4.0 * std::f32::consts::PI);
    commit_raw([c[0] * s, c[1] * s, c[2] * s])
}

/// Capacity of the point-light table, fixed in the WGSL mirror structs (keep in sync); past it
/// [`build_light_data`] keeps the lights nearest the camera.
pub(super) const MAX_POINT_LIGHTS: usize = 256;

/// Lights are packed only within this camera distance (yd): a lamp reaches no farther than 48 yd
/// range, a pool past 300 yd is sub-pixel and fogged, and the cap bounds the per-vertex walk.
const POINT_PACK_RADIUS: f32 = 300.0;

/// A placed model's light's owner: its distance fade, and the model root the scene culls judge
/// ([`crate::scene_list::ModelLinks`]), the one its emitters tick by. The light is in the scene in
/// the frames that model is on the scene animate list ([`LightDrawn`]).
#[derive(Component, Clone)]
#[require(LightDrawn)]
pub struct LightOwner {
    /// `None` for a model on a GameObject, whose lights take no distance fade of their own.
    pub(crate) fade: Option<crate::particles::EmitterFade>,
    /// The placement's anim or cull root, a new one at each wake; `None` while the placement sleeps
    /// past its fade distance, where 12340 links no model (`0x7999bc`, `0x791daf`).
    pub(crate) root: Option<Entity>,
}

impl LightOwner {
    /// The owner of a placed map or WMO doodad's lights.
    pub(crate) fn placed(fade: crate::particles::EmitterFade, root: Option<Entity>) -> Self {
        Self {
            fade: Some(fade),
            root,
        }
    }

    /// The owner of the lights of a model a moving object carries, whose culls judge `root`.
    pub fn carried(root: Entity) -> Self {
        Self {
            fade: None,
            root: Some(root),
        }
    }
}

/// An M2 light's index in its model's light table. A model's update re-files its lights in the
/// scene's lamp grid in this order (`0x828a90`-`0x828bae`, `0x835690` at `0x828af4`), so it orders
/// the lamps of one model in a cell ([`crate::lighting::group_lamps`]).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelLightIndex(pub u16);

/// Whether a gated light's owner ([`LightOwner`]) is in this frame's scene. The
/// reference links an M2's lights into its scene light table in the model's update, run for each
/// model on the scene's list (`0x821bfd`, `0x828b83`), which stamps each light with the frame (`0x828b9c`); its per-frame walk unlinks a
/// light whose stamp is not this frame's (`0x81e548`, `0x8356f0`). So a light is in the table only
/// in the frames its model is on the scene animate list, which the culls set for a model they keep
/// and for one they leave out within 10 yd of the camera (`0x823f10`).
#[derive(Component, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct LightDrawn(pub bool);

/// Is a light in the scene light table? An ungated light (a carried torch, a server object's) always
/// is; a gated one in the frames its owner is drawn.
pub fn in_scene_table(gated: bool, drawn: bool) -> bool {
    !gated || drawn
}

/// Sets [`LightDrawn`] on each gated light by whether its owner is in the scene this frame, by its
/// root's place on the scene animate list ([`crate::scene_list::ModelLinks`]).
pub(crate) fn mark_drawn_lights(
    links: crate::scene_list::ModelLinks,
    mut lights: Query<(Option<&LightOwner>, &mut LightDrawn), With<WorldPointLight>>,
) {
    for (owner, mut marked) in &mut lights {
        // The model's update links its lights for each model on the list (`0x821bfd`,
        // `0x828b83`).
        let drawn = owner.is_none_or(|o| o.root.is_some_and(|r| links.linked(r)));
        marked.set_if_neq(LightDrawn(drawn));
    }
}

/// An authored point light (an M2 light, a carried torch) as the packed table
/// reads it. Not a Bevy `PointLight`: nothing here reads clustered lights, and Bevy would run its
/// light passes over every one each frame.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct WorldPointLight {
    /// Linear RGB, hue preserved.
    pub color: [f32; 3],
    /// `4π × authored intensity`, the `PointLight` convention, which the packer's `/(4π)` undoes.
    pub intensity: f32,
    /// The radius (yd) in which clutter takes the light; a model and the terrain have rules of their
    /// own, in the shaders.
    pub range: f32,
}

/// The packed light for this frame, extracted for [`upload_light`].
#[derive(Resource, Clone, Copy, ExtractResource)]
struct WowLightData(LightStd430);

impl Default for WowLightData {
    fn default() -> Self {
        Self(LightStd430 {
            rows: [[0.0; 4]; 21],
            points: [[0.0; 4]; 2 * MAX_POINT_LIGHTS],
        })
    }
}

/// The persistent storage buffer every material binds, created by [`new_shared_light_buffer`] and
/// extracted to the render world; a `Buffer` clone shares the GPU resource.
#[derive(Resource, Clone, ExtractResource)]
pub struct SharedLightBuffer(pub Buffer);

/// Registers the light pack, the probe publish, their extracts and the render-world uploads.
pub(super) fn register(app: &mut App) {
    app.init_resource::<WowLightData>()
        .init_resource::<super::prop_probes::PropProbeExtract>()
        .init_resource::<super::group_lamps::GroupLamps>()
        .init_resource::<super::group_lamps::GroupLampExtract>()
        .add_plugins(ExtractResourcePlugin::<super::group_lamps::GroupLampExtract>::default())
        .add_plugins(ExtractResourcePlugin::<WowLightData>::default())
        .add_plugins(ExtractResourcePlugin::<SharedLightBuffer>::default())
        .add_plugins(ExtractResourcePlugin::<super::prop_probes::PropProbeExtract>::default())
        // After the animate: a carried light (a torch in a hand) hangs on a moving bone, so its
        // `GlobalTransform` is this frame's only once that has run.
        .add_systems(
            PostUpdate,
            (mark_drawn_lights, build_light_data)
                .chain()
                // The render's lights (`0x4f8ea0`).
                .in_set(crate::schedule::WorldWork::Render)
                .after(bevy::transform::TransformSystems::Propagate)
                .after(super::update_time_lighting),
        )
        // The WMO groups' lamps (`0x7964a0`): once the lights are this frame's and marked, and
        // the retained pass has baked its regions and claimed their slots. The entity path's
        // batches take their slots as they spawn (`WmoLampSlot::for_batch`).
        .add_systems(
            PostUpdate,
            super::group_lamps::pick_group_lamps
                .in_set(crate::schedule::WorldWork::Render)
                .after(mark_drawn_lights)
                .after(crate::static_gx::StaticGxBake),
        )
        // After the spawners (PostUpdate): publish the probe table for extraction on change.
        .add_systems(
            PostUpdate,
            // The render's light probes (`0x4f8ea0`).
            super::prop_probes::publish_prop_probes.in_set(crate::schedule::WorldWork::Render),
        );
    // A headless build (no GPU, `backends: None`), as the schedule tests use, has no render app.
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        render_app.add_systems(
            Render,
            (
                upload_light,
                super::prop_probes::upload_prop_probes,
                super::group_lamps::upload_group_lamps,
            )
                .in_set(RenderSystems::PrepareResources),
        );
    }
}

/// Creates the shared light buffer, sized by [`light_blob_bytes`], from the main-world
/// `RenderDevice`; the assets foundation builds it at startup.
pub fn new_shared_light_buffer(device: &RenderDevice) -> SharedLightBuffer {
    SharedLightBuffer(device.create_buffer(&BufferDescriptor {
        label: Some("wow_shared_light"),
        size: light_blob_bytes(),
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    }))
}

/// The shared light buffer's full size: the per-frame blob ([`LIGHT_HEADER_ROWS`] rows and the
/// point table), the interior-prop probe region, the WMO groups' lamp region and the skin-palette
/// regions. Every buffer bound
/// as `wow_light` must be this big: wgpu validates the bound size against `wow_model.wgsl`'s
/// whole layout at each draw.
pub fn light_blob_bytes() -> u64 {
    per_frame_blob_bytes()
        + (PROBE_ROWS * MAX_PROP_PROBES * 16) as u64
        + super::group_lamps::region_bytes()
        + crate::rig_palette::palette_regions_bytes()
}

/// The per-frame prefix's size, which is also the probe region's offset.
pub(super) fn per_frame_blob_bytes() -> u64 {
    std::mem::size_of::<LightStd430>() as u64
}

/// Packs the resolved [`WowLighting`], the fog toggle, the farclip and the nearest point lights
/// into the std430 blob.
#[allow(clippy::type_complexity)]
fn build_light_data(
    light: Res<WowLighting>,
    debug: Res<DebugState>,
    view: Res<ViewDistance>,
    character_ambient: Option<Res<super::CharacterAmbient>>,
    terrain: Option<Res<crate::terrain_stream::TerrainOptions>>,
    quality: Option<Res<ExtShadowQuality>>,
    viewer: Option<Res<Viewer>>,
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    lights_q: Query<(
        &WorldPointLight,
        &GlobalTransform,
        Option<&LightDrawn>,
        Option<&crate::doodad_anim::LightAnimClock>,
    )>,
    sliding: Query<(), With<crate::terrain_stream::SlidingGround>>,
    mut slide: Local<super::ground_slide::GroundSlide>,
    mut data: ResMut<WowLightData>,
    time: Res<Time>,
    mut last_dump: Local<f64>,
    mut last_rows_dump: Local<f64>,
) {
    let l = &*light;
    let terrain = terrain.map_or_else(Default::default, |t| *t);
    let fog_enable = if debug.lighting.disable_fog { 0.0 } else { 1.0 };
    let farclip = view.farclip;
    // River and lake share the non-ocean swatch.
    let (rs, rd, rsa, rda) = l.water_colors(LiquidKind::Still);
    let (os, od, osa, oda) = l.water_colors(LiquidKind::Ocean);
    // Built in a scratch copy and written through `ResMut` only when a row moved: the extract
    // clones this 8.5 KB blob every frame it reads as changed.
    let mut fresh = data.0;
    fresh.rows = [[0.0; 4]; LIGHT_HEADER_ROWS];
    let rows = &mut fresh.rows;
    rows[3] = [l.spec[0], l.spec[1], l.spec[2], 20.0]; // 3 light_spec (w=terrain shininess 20)
    rows[4] = [l.fog_color[0], l.fog_color[1], l.fog_color[2], fog_enable]; // 4 fog_color (w=enable)
    rows[5] = [l.fog_start, l.fog_end, 0.0, farclip]; // 5 fog_params (z below; w=farclip)
    rows[13] = [rs[0], rs[1], rs[2], rsa]; // 13 water river shallow (w=alpha)
    rows[14] = [rd[0], rd[1], rd[2], rda]; // 14 water river deep
    rows[15] = [os[0], os[1], os[2], osa]; // 15 water ocean shallow
    rows[16] = [od[0], od[1], od[2], oda]; // 16 water ocean deep
    rows[17][0] = l.sidn_night;
    // Row 17 `.x` is the SIDN night fraction; 18/19 are the interior fog triple, 19.zw the terrain options, and 12.w mode 5.
    rows[18] = [
        l.wmo_fog_color[0],
        l.wmo_fog_color[1],
        l.wmo_fog_color[2],
        fog_enable,
    ];
    rows[19] = [
        l.wmo_fog_start,
        l.wmo_fog_end,
        if terrain.specular { 1.0 } else { 0.0 }, // 19.z Terrain Highlights
        if terrain.low_mip { 1.0 } else { 0.0 },  // 19.w Terrain Texture Low's half-size maps
    ];
    // Rows 6-9: the ground layers' slides. They move every frame, so they are packed only where a
    // layer reads them; elsewhere the blob can still stand unchanged.
    if !crate::dev_state::deterministic_run() {
        slide.advance(time.delta_secs());
    }
    if !sliding.is_empty() {
        rows[6..10].copy_from_slice(&slide.rows());
    }
    // Rows 0-2: the model-light core.
    pack_model_core_rows(rows, l.ambient, l.diffuse, l.sun_dir);
    // Row 0 `.w`: the factor on a unit's ambient (`0x7c1968`); off-world blobs keep the 1.
    rows[0][3] = character_ambient.map_or(1.0, |c| c.factor);
    // The point table: lights within [`POINT_PACK_RADIUS`], nearest first past capacity. Dividing
    // by 4π undoes the spawn's premultiply, so the colour is the authored `colour × intensity`,
    // committed raw. Entries past the count stay stale; the count row guards every reader.
    let cam_pos = cam.single().map(|t| t.translation()).unwrap_or(Vec3::ZERO);
    let value = shadow_value(quality.map_or(0, |q| q.0));
    fresh.rows[12][3] = f32::from(value == 3);
    if value > 0 {
        // The cutoff plane's height: 2 yd above the camera's target, else the camera (`0x79abbf`).
        // The outdoor maps read it at modes 1 and 2, the indoor map at every mode.
        fresh.rows[5][2] = viewer.and_then(|v| v.at).map_or(cam_pos.y, |at| at.y + 2.0);
    }
    let mut pts: Vec<(f32, Vec3, f32, [f32; 3])> = lights_q
        .iter()
        .filter(|(_, _, drawn, clock)| {
            // A light its visibility hides is unlinked (`0x828aa8`), as is the light of a model
            // not drawn this frame ([`LightDrawn`]).
            clock.is_none_or(|c| c.visible())
                && in_scene_table(drawn.is_some(), drawn.is_some_and(|d| d.0))
        })
        .filter_map(|(pl, gt, ..)| {
            let p = gt.translation();
            let d2 = p.distance_squared(cam_pos);
            (d2 < POINT_PACK_RADIUS * POINT_PACK_RADIUS).then(|| (d2, p, pl.range, point_rgb(pl)))
        })
        .collect();
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    pts.truncate(MAX_POINT_LIGHTS);
    fresh.rows[20] = [pts.len() as f32, view.horizon_far(), 0.0, 0.0];
    // The fog curves' exponents, `factor = linear^rate` in every world shader (`0x7ecd80`).
    fresh.rows[20][2] = l.fog_rate;
    fresh.rows[20][3] = l.wmo_fog_rate;
    for (i, (_, p, range, rgb)) in pts.iter().enumerate() {
        fresh.points[2 * i] = [p.x, p.y, p.z, *range];
        fresh.points[2 * i + 1] = [rgb[0], rgb[1], rgb[2], 0.0];
    }
    // `WOW_POINTS_DUMP=1` prints the nearest 8 packed lights once a second; `=frame` every frame,
    // which a pool that changes frame to frame needs.
    static POINTS_DUMP: std::sync::OnceLock<Option<std::ffi::OsString>> =
        std::sync::OnceLock::new();
    if let Some(mode) = POINTS_DUMP.get_or_init(|| std::env::var_os("WOW_POINTS_DUMP")) {
        let every = if mode.as_os_str() == "frame" {
            0.0
        } else {
            1.0
        };
        let now = time.elapsed_secs_f64();
        if now - *last_dump >= every {
            *last_dump = now;
            // Candidates for the camera chunk's three slots: the Chebyshev box of `terrain.wgsl`'s
            // `TERRAIN_REACH` (keep in sync), with the 48 yd sphere's count beside it.
            let cell = 533.333_3 / 16.0;
            let half = 32.0 * 533.333_3;
            let snap = |v: f32| (((half + v) / cell).floor() + 0.5) * cell - half;
            let anchor = Vec3::new(snap(cam_pos.x), cam_pos.y, snap(cam_pos.z));
            let (mut boxed, mut sphere) = (0usize, 0usize);
            for (_, p, _, _) in &pts {
                let dv = *p - anchor;
                boxed += usize::from(dv.x.abs().max(dv.z.abs()) <= 33.570_166);
                sphere += usize::from(dv.length() <= 48.0);
            }
            eprintln!(
                "[points] {} packed, cam {cam_pos:.1?} — this chunk's candidates: {boxed} (was {sphere} at the 48 yd sphere), 3 slots",
                pts.len()
            );
            for (d2, p, _, rgb) in pts.iter().take(8) {
                eprintln!(
                    "  d {:6.2}  at [{:8.2},{:7.2},{:8.2}]  rgb [{:.3},{:.3},{:.3}]",
                    d2.sqrt(),
                    p.x,
                    p.y,
                    p.z,
                    rgb[0],
                    rgb[1],
                    rgb[2]
                );
            }
        }
    }
    // `WOW_LIGHT_DUMP=frame` (or `=1` for once a second) prints every packed header row as raw f32
    // bits, so a change below a printed decimal still shows.
    static LIGHT_DUMP: std::sync::OnceLock<Option<std::ffi::OsString>> = std::sync::OnceLock::new();
    if let Some(mode) = LIGHT_DUMP.get_or_init(|| std::env::var_os("WOW_LIGHT_DUMP")) {
        let every = if mode.as_os_str() == "frame" {
            0.0
        } else {
            1.0
        };
        let now = time.elapsed_secs_f64();
        if now - *last_rows_dump >= every {
            *last_rows_dump = now;
            let hash = data
                .0
                .rows
                .iter()
                .flatten()
                .fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
                    (h ^ u64::from(v.to_bits())).wrapping_mul(0x1000_0000_01b3)
                });
            eprintln!("[light] rows {hash:#018x}");
            for (i, r) in fresh.rows.iter().enumerate() {
                eprintln!(
                    "  {i:2} {:08x} {:08x} {:08x} {:08x}   {:9.5} {:9.5} {:9.5} {:9.5}",
                    r[0].to_bits(),
                    r[1].to_bits(),
                    r[2].to_bits(),
                    r[3].to_bits(),
                    r[0],
                    r[1],
                    r[2],
                    r[3],
                );
            }
        }
    }
    if data.0 != fresh {
        data.0 = fresh;
    }
}

/// Render world, in `PrepareResources`: writes the packed light into the shared buffer before any
/// draw reads it, skipping unchanged frames.
fn upload_light(
    queue: Res<RenderQueue>,
    buffer: Option<Res<SharedLightBuffer>>,
    data: Option<Res<WowLightData>>,
) {
    let (Some(buffer), Some(data)) = (buffer, data) else {
        return;
    };
    if !data.is_changed() && !buffer.is_changed() {
        return;
    }
    queue.write_buffer(&buffer.0, 0, bytemuck::bytes_of(&data.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A held torch, authored `(0.467, 0.290, 0.133) × 3.0`, commits its raw product through the
    /// real packer, red 40% past white.
    #[test]
    fn the_torch_commits_the_raw_authored_product() {
        let mut app = App::new();
        app.init_resource::<WowLighting>()
            .init_resource::<crate::dev_state::DebugState>()
            .init_resource::<crate::view::ViewDistance>()
            .init_resource::<WowLightData>()
            .init_resource::<Time>()
            .add_systems(Update, build_light_data);
        app.world_mut()
            .spawn((crate::view::WorldCamera, GlobalTransform::IDENTITY));
        // The authored torch light, through the spawn recipe.
        app.world_mut().spawn((
            crate::terrain_stream::point_light([0.466_666_7, 0.290_196_1, 0.133_333_34], 3.0),
            GlobalTransform::from_translation(Vec3::new(0.0, 1.5, 0.0)),
        ));
        app.update();

        let rows = &app.world().resource::<WowLightData>().0;
        assert_eq!(rows.rows[20][0], 1.0, "the light packed");
        let rgb = rows.points[1];
        // Over-white is kept: saturation is the receiving vertex's clamp, not the commit's.
        assert!(
            (rgb[0] - 1.400_000_1).abs() < 1e-4,
            "red commits raw past white: {rgb:?}"
        );
        assert!(
            (rgb[1] - 0.870_588_3).abs() < 1e-4,
            "green commits raw: {rgb:?}"
        );
        assert!((rgb[2] - 0.4).abs() < 1e-4, "blue commits raw: {rgb:?}");
    }

    /// The slides run on whether a sliding layer is there or not, and are packed only while a tile
    /// with one is: without it their rows stay 0, so they alone never make the blob change.
    #[test]
    fn the_slides_are_packed_while_a_sliding_tile_is_resident() {
        let mut app = App::new();
        app.init_resource::<WowLighting>()
            .init_resource::<crate::dev_state::DebugState>()
            .init_resource::<crate::view::ViewDistance>()
            .init_resource::<WowLightData>()
            .init_resource::<Time>()
            .add_systems(Update, build_light_data);
        let second = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs(1));
            app.update();
            let rows = app.world().resource::<WowLightData>().0.rows;
            [rows[6], rows[7], rows[8], rows[9]]
        };
        assert_eq!(second(&mut app), [[0.0; 4]; 4], "no sliding tile");
        let tile = app
            .world_mut()
            .spawn(crate::terrain_stream::SlidingGround)
            .id();
        // Direction 0 moves the picture north, at 0.125 / 0.24 repeats a second.
        let north = second(&mut app)[0][1];
        assert!((north - 2.0 * 0.520_833).abs() < 1e-4, "2 s in: {north}");
        app.world_mut().despawn(tile);
        assert_eq!(second(&mut app), [[0.0; 4]; 4], "the tile left");
        app.world_mut().spawn(crate::terrain_stream::SlidingGround);
        let north = second(&mut app)[0][1];
        assert!((north - 4.0 * 0.520_833).abs() < 1e-4, "4 s in: {north}");
    }

    /// A placed model's light is in the table only in the frames its model is drawn.
    #[test]
    fn a_model_light_is_in_the_table_while_its_model_is_drawn() {
        let mut app = App::new();
        app.init_resource::<WowLighting>()
            .init_resource::<crate::dev_state::DebugState>()
            .init_resource::<crate::view::ViewDistance>()
            .init_resource::<WowLightData>()
            .init_resource::<Time>()
            .add_systems(Update, build_light_data);
        app.world_mut()
            .spawn((crate::view::WorldCamera, GlobalTransform::IDENTITY));
        let at = Vec3::new(0.0, 1.5, -5.0);
        let lamp = app
            .world_mut()
            .spawn((
                crate::terrain_stream::point_light([1.0, 0.8, 0.5], 1.0),
                GlobalTransform::from_translation(at),
                LightOwner::placed(crate::particles::EmitterFade::sphere(1.0, at), None),
            ))
            .id();
        app.update();
        assert_eq!(
            app.world().resource::<WowLightData>().0.rows[20][0],
            0.0,
            "a model never drawn lights nothing"
        );
        app.world_mut().entity_mut(lamp).insert(LightDrawn(true));
        app.update();
        assert_eq!(
            app.world().resource::<WowLightData>().0.rows[20][0],
            1.0,
            "drawn, its light is in the table"
        );
        app.world_mut().entity_mut(lamp).insert(LightDrawn(false));
        app.update();
        assert_eq!(
            app.world().resource::<WowLightData>().0.rows[20][0],
            0.0,
            "no longer drawn, its light leaves the table"
        );
    }

    /// A model's light follows its root's place on the scene animate list (`0x821bfd`): linked, it
    /// is in the table; stopped, it leaves; a sleeping placement, which has no root, lights nothing.
    #[test]
    fn a_model_light_follows_its_roots_animate_link() {
        let mut app = App::new();
        app.add_systems(Update, mark_drawn_lights);
        let root = app
            .world_mut()
            .spawn(crate::scene_list::SceneAnimLinked(true))
            .id();
        let light = |app: &mut App, root: Option<Entity>| {
            app.world_mut()
                .spawn((
                    crate::terrain_stream::point_light([1.0, 1.0, 1.0], 1.0),
                    LightOwner::placed(
                        crate::particles::EmitterFade::sphere(1.0, Vec3::ZERO),
                        root,
                    ),
                ))
                .id()
        };
        let lamp = light(&mut app, Some(root));
        let asleep = light(&mut app, None);
        let drawn = |app: &mut App| {
            app.update();
            [lamp, asleep].map(|e| app.world().get::<LightDrawn>(e).unwrap().0)
        };
        assert_eq!(drawn(&mut app), [true, false], "linked");
        app.world_mut()
            .entity_mut(root)
            .insert(crate::scene_list::SceneAnimLinked(false));
        assert_eq!(drawn(&mut app), [false, false], "stopped");
        app.world_mut()
            .entity_mut(root)
            .insert(crate::scene_list::SceneAnimLinked(true));
        assert_eq!(drawn(&mut app), [true, false], "linked again");
    }

    /// The effect lane takes its fog rate from the scene's light, as 12340's M2 material state
    /// hands the fog setter the rate of the model's light (`[light+0xb4]`, `0x81fd15` →
    /// `0x873210`): the packer puts the scene rate in row 20 `.z`, and `wow_effect.wgsl`'s
    /// `effect_fog` reads it there. The packed bytes are read at the offset naga lays the shipped
    /// struct's field at, by the lane `effect_fog` names, so a shifted prefix, another row or the
    /// interior rate beside it fails.
    #[test]
    fn the_effect_lane_reads_the_scene_fog_rate_where_the_packer_puts_it() {
        let mut app = App::new();
        app.init_resource::<WowLighting>()
            .init_resource::<crate::dev_state::DebugState>()
            .init_resource::<crate::view::ViewDistance>()
            .init_resource::<WowLightData>()
            .init_resource::<Time>()
            .add_systems(Update, build_light_data);
        {
            let mut l = app.world_mut().resource_mut::<WowLighting>();
            l.fog_start = 100.0;
            l.fog_end = 300.0;
            l.fog_rate = 2.5;
            l.wmo_fog_start = 20.0;
            l.wmo_fog_end = 60.0;
            l.wmo_fog_rate = 7.0;
        }
        app.update();
        let data = app.world().resource::<WowLightData>().0;
        let bytes: &[u8] = bytemuck::bytes_of(&data);

        let src = include_str!("../shaders/wow_effect.wgsl").replace('\r', "");
        // The lane `effect_fog` reads the rate from.
        let body = &src[src.find("fn effect_fog(").expect("effect_fog")..];
        let body = &body[..body.find("\n}").expect("its end")];
        let read = "wow_light.point_count.";
        let at = body
            .find(read)
            .expect("effect_fog reads the rate from point_count")
            + read.len();
        let lane = match &body[at..at + 1] {
            "x" => 0,
            "y" => 1,
            "z" => 2,
            "w" => 3,
            other => panic!("not a lane: {other}"),
        };
        // Where naga lays `point_count` in the shipped struct.
        let decl = &src[src.find("struct WowLight {").expect("the struct")..];
        let decl = &decl[..decl.find("};").expect("its end") + 2];
        let module = wgpu::naga::front::wgsl::parse_str(&format!(
            "{decl}\n@group(0) @binding(0) var<storage, read> wow_light: WowLight;\n"
        ))
        .expect("the struct parses");
        let offset = module
            .types
            .iter()
            .find_map(|(_, ty)| match &ty.inner {
                wgpu::naga::TypeInner::Struct { members, .. }
                    if ty.name.as_deref() == Some("WowLight") =>
                {
                    members
                        .iter()
                        .find(|m| m.name.as_deref() == Some("point_count"))
                        .map(|m| m.offset as usize)
                }
                _ => None,
            })
            .expect("WowLight.point_count");
        assert_eq!(offset, 20 * 16, "point_count is row 20");
        let at = offset + 4 * lane;
        let rate = f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!(rate, 2.5, "the effect lane reads the scene fog's rate");
    }
}
