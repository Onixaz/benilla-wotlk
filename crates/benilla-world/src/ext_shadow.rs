//! The exterior shadow maps, `extShadowQuality` 1 to 5, on Bevy's directional-light cascades.
//!
//! The reference's shadow cache (`0x875d30` init, `0x875f80` update, `0x874890` bands):
//! - A dynamic map of radius 20 yd about the viewer, every mode past 0. At modes 1 and 2 only
//!   PC/NPC bodies cast into it (query flags 1, `0x876218`); mode 1 is 1024², mode 2 2048².
//! - An indoor map, every mode past 0: the dynamic map's box, holding only the PC/NPC bodies that
//!   stand indoors (query flags 3, `0x876196`). Interiors read this map alone, whatever the mode, and
//!   fade it out over the yard above a plane 2 yd over the viewer's feet (`0x8745d0`, `0x81f2a5`,
//!   `0x7bb670`).
//! - Past mode 2, three bands of radius 40, 160 and 640 yd (`0xb1d520`) of environment casters
//!   (terrain, WMOs, doodads). Modes 3 and 4 re-centre a band once the viewer moves more than 2, 4
//!   or 32 yd (squared distances `0xb1d52c`); mode 5 re-centres them every frame on a 2, 4 and
//!   16 yd world grid, the cascaded mode. Mode 3 is 1024², modes 4 and 5 2048².
//! - Each map is an orthographic box `[-r, r]²` deep along the shadow sun, its eye 2000 yd back and
//!   its depth range [1, 4000] (`0x7bac10`). The shadow sun is the map light's direction with its
//!   z scaled by 5 and clamped at −1.2, then normalised (`0x7bb570`).
//!
//! - What casts (`0x7bb9d0`, `0x7bc890`, `0x7bcf20`; `0x7bbc50` draws map-object groups and M2
//!   batches alone, so terrain never casts): a map entity (a unit or GameObject) whose bounding
//!   sphere reaches the band's floor of 0.25, 2 or 10 yd; a WMO group flagged exterior; doodads.
//!   Modes 3 and 4 split them: the dynamic map takes units and scenery that moves, under 25 yd in
//!   radius (query flags 5), the bands scenery that stays still (flags 8). A GameObject counts as
//!   scenery, like a doodad ([`Scenery`]); a building stands still until an object moves it, and
//!   then it and its props move, whatever their size ([`MovedObject`]). Mode 5 puts every caster in
//!   every map (flags 13) and lets each band skip what lies wholly inside the next-inner map's box,
//!   which holds it already.
//! - A body or GameObject indoors is in no outdoor map, unless it stands on a doorway's floor; neither
//!   is one there, nor any in the indoor map, whose feet are more than 4 yd above the viewer's
//!   (`0x7bbb04`-`0x7bbb26`): the floor above a room casts nothing into it.
//! - Modes 3 and 4 keep each band's map until its viewer moves past the update distance, double
//!   buffered and redrawn over 9 or 25 frames; mode 5 redraws every band every frame.
//!
//! Here one `DirectionalLight` carries the outdoor maps as cascades: cascade 0 the dynamic map,
//! cascades 1 to 3 the bands, the most a light holds. A second carries the indoor map
//! ([`IndoorMap`]). Bevy fits cascades to the camera frustum; [`place_cascades`] replaces them with
//! the reference's viewer-centred boxes. The receivers (`wow_shadow.wgsl`) read the cascades
//! themselves, so nothing of Bevy's PBR shadow lookup runs. At mode 0 no light exists, and Bevy's
//! light passes stay gated off (`world_plugins`).
//!
//! A held band ([`ShadowPlan`]) takes no casters and its layer is loaded, not cleared, so it keeps
//! the map it last drew under the matrix it drew it with. One held band redraws per frame at most,
//! whole, in place of the reference's tiles into a back buffer. The reference also clears every
//! band on a map preload and whenever the loaded chunk rect changes (`s_needsRebuild`), but samples
//! a held band under the current sun (`0x8750b0`), so a still viewer's shadows slide off their
//! casters as the sun turns. Here a held band is sampled under the sun it was drawn with, and
//! redraws once the sun turns past [`BAND_SUN_COS`]. Deviation: a still viewer's band also redraws
//! every [`BAND_REFRESH_SECS`], so casters that stream in after it was drawn reach it, where the
//! reference waits for its chunk rect to move.

use bevy::camera::primitives::{Aabb, CascadesFrusta, Frustum, HalfSpace};
use bevy::camera::visibility::{CascadesVisibleEntities, RenderLayers};
use bevy::light::cascade::{build_directional_light_cascades, Cascade};
use bevy::light::{
    CascadeShadowConfig, Cascades, DirectionalLightShadowMap, NotShadowCaster,
    SimulationLightSystems,
};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_formats::{ModelBlend, ShadowCast, ShadowRule};

use crate::billboard::BillboardCard;
use crate::interact::PickMesh;
use crate::interior::{InteriorAnchor, Standing};
use crate::model_render::{ModelKind, ModelPart};
use crate::view::{Viewer, WorldCamera};
use crate::world_unit::{MovedObject, WorldUnit};

/// The live `extShadowQuality` mode, 0 to [`SHADOW_MODE_MAX`]; 0 is the blob shadow alone.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug)]
pub struct ExtShadowQuality(pub u8);

impl Default for ExtShadowQuality {
    /// The registered "0"; `$WOW_EXT_SHADOW` overrides it for the session.
    fn default() -> Self {
        let mode = std::env::var("WOW_EXT_SHADOW")
            .ok()
            .and_then(|v| v.parse::<u8>().ok())
            .map_or(0, |m| m.min(SHADOW_MODE_MAX));
        Self(mode)
    }
}

/// The highest mode, the mode count less one (`0x873f50`).
pub const SHADOW_MODE_MAX: u8 = 5;

/// The dynamic map's radius (`0x875d30`).
pub const DYN_RADIUS: f32 = 20.0;
/// The bands' radii (`0xb1d520`).
pub const BAND_RADIUS: [f32; 3] = [40.0, 160.0, 640.0];
/// The squared distance a held band's viewer moves before it re-centres, modes 3 and 4
/// (`0xb1d52c`).
pub const BAND_UPDATE_DIST_SQ: [f32; 3] = [4.0, 16.0, 1024.0];
/// The world grid each band snaps to at mode 5 (`0x874890`).
pub const BAND_CELL: [f32; 3] = [2.0, 4.0, 16.0];
/// The smallest bounding-sphere radius a map entity casts with into the dynamic map and each band
/// (`0x7bb9d0`, `0x7ba8f0`); doodads and map objects take no floor.
pub(crate) const DYN_MIN_RADIUS: f32 = 0.25;
pub(crate) const BAND_MIN_RADIUS: [f32; 3] = [0.25, 2.0, 10.0];
/// The largest bounding-sphere radius the dynamic map takes at modes 3 and 4 (`0xa2e868`, where the
/// query holds flag 4 and not 8: `0x7bb9e7`, `0x7ba90a`). A moving caster past it is in no map.
pub(crate) const DYN_MAX_RADIUS: f32 = 25.0;
/// How far above the viewer's feet a body indoors or in a doorway still casts: 2 yd to the cutoff
/// plane (`0x79abbf`), 2 more to the ceiling the gather tests (`0x7bb81f`).
pub(crate) const INDOOR_CEILING: f32 = 4.0;
/// The longest a held band goes undrawn at modes 3 and 4 (module note, "Deviation").
pub(crate) const BAND_REFRESH_SECS: [f32; 3] = [0.25, 0.5, 1.0];
/// A held band redraws once the shadow sun turns more than about half a degree from the one it was
/// drawn under.
pub(crate) const BAND_SUN_COS: f32 = 0.99996;
/// The map eye's distance back along the shadow sun, and the depth range (`0x7bac10`).
const EYE_BACK: f32 = 2000.0;
const DEPTH_NEAR: f32 = 1.0;
const DEPTH_FAR: f32 = 4000.0;

/// A map's side in texels: 2048 at mode 2 and from mode 4, else 1024 (`0x875d30`).
pub fn shadow_map_size(mode: u8) -> usize {
    if mode == 2 || mode >= 4 {
        2048
    } else {
        1024
    }
}

/// Whether the mode draws the environment bands, past mode 2 (`0x875d30`).
pub fn has_bands(mode: u8) -> bool {
    mode > 2
}

/// Whether only PC/NPC bodies cast, modes 1 and 2 (query flags 1 and 3, `0x875f80`).
pub fn units_only(mode: u8) -> bool {
    matches!(mode, 1 | 2)
}

/// The program group a mode's receivers load, 0 to 3 (`0xb1d554`).
pub fn shadow_value(mode: u8) -> u8 {
    [0, 1, 1, 2, 2, 3][usize::from(mode.min(SHADOW_MODE_MAX))]
}

/// The cascade count the mode's light carries: the dynamic map, then the three bands.
fn cascade_count(mode: u8) -> usize {
    if has_bands(mode) {
        4
    } else {
        1
    }
}

/// The shadow sun, the direction the light travels: the map light's with WoW z scaled by 5 and
/// clamped at −1.2, then normalised (`0x7bb570`). Bevy y is WoW z.
pub fn shadow_light_dir(sun_travel: Vec3) -> Vec3 {
    let y = (sun_travel.y * 5.0).max(-1.2);
    Vec3::new(sun_travel.x, y, sun_travel.z).normalize_or(Vec3::NEG_Y)
}

/// The dynamic map's centre: the viewer with its WoW x and y rounded to `1/size` yd
/// (`0x875f80`).
pub fn dyn_center(viewer: Vec3, size: usize) -> Vec3 {
    let s = size as f32;
    let snap = |v: f32| (s * v + 0.5).floor() / s;
    let [x, y, z] = bevy_to_wow(viewer);
    wow_to_bevy([snap(x), snap(y), z])
}

/// A mode-5 band's centre: the viewer floored per WoW axis to the band's grid (`0x874890`).
pub fn snapped_band_center(viewer: Vec3, band: usize) -> Vec3 {
    let cell = BAND_CELL[band];
    let [x, y, z] = bevy_to_wow(viewer).map(|v| (v / cell).floor() * cell);
    wow_to_bevy([x, y, z])
}

/// A mode-3/4 band's centre: held until the viewer is more than the band's update distance from
/// it, then the viewer (`0x874890`).
pub fn held_band_center(held: Option<Vec3>, viewer: Vec3, band: usize) -> Vec3 {
    match held {
        Some(c) if c.distance_squared(viewer) <= BAND_UPDATE_DIST_SQ[band] => c,
        _ => viewer,
    }
}

/// One map's cascade: an orthographic box of half-side `radius` about `center`, its eye
/// `EYE_BACK` back along `dir`, depth [`DEPTH_NEAR`, `DEPTH_FAR`] in Bevy's reverse Z, up the
/// WoW +x axis as the reference's look-at takes it (`0x7bac10`).
pub fn map_cascade(center: Vec3, radius: f32, dir: Vec3, size: usize) -> Cascade {
    // WoW +x is Bevy −z; a sun along it would leave the basis degenerate.
    let up = if dir.cross(Vec3::NEG_Z).length_squared() > 1e-6 {
        Vec3::NEG_Z
    } else {
        Vec3::X
    };
    let eye = center - dir * EYE_BACK;
    let cascade_from_world = Mat4::look_to_rh(eye, dir, up);
    let world_from_cascade = cascade_from_world.inverse();
    // Near and far swapped: reverse Z, near → 1, as Bevy's shadow passes compare.
    let clip_from_cascade =
        Mat4::orthographic_rh(-radius, radius, -radius, radius, DEPTH_FAR, DEPTH_NEAR);
    Cascade {
        world_from_cascade,
        clip_from_cascade,
        clip_from_world: clip_from_cascade * cascade_from_world,
        texel_size: 2.0 * radius / size as f32,
    }
}

/// Whether a world-space box (centre, half extents) lies wholly inside a map's box across the
/// light: the band out from it leaves such a caster to this map (`CullInv`, `0x874890`).
pub(crate) fn inside_map(clip_from_world: &Mat4, center: Vec3, half: Vec3) -> bool {
    let c = clip_from_world.project_point3(center);
    // The map is orthographic: clip xy is affine in world, so the box's reach is |M₃ₓ₃|·h.
    let m = clip_from_world.to_cols_array_2d();
    let reach =
        |row: usize| m[0][row].abs() * half.x + m[1][row].abs() * half.y + m[2][row].abs() * half.z;
    c.x.abs() + reach(0) <= 1.0 && c.y.abs() + reach(1) <= 1.0
}

/// Where this frame's maps take a map entity from (`0x7bb9d0`): no map at mode 0, the dynamic one
/// at modes 1 and 2, the bands too at mode 5, and at modes 3 and 4 the bands for an object alone
/// (query flags 8, still scenery). The scene cull reads it, ahead of the maps' placing
/// ([`place_cascades`]), so it reaches as far as a map's centre may still snap.
#[derive(Resource, Clone, Copy, Default, PartialEq, Debug)]
pub struct EntityCasts {
    mode: u8,
    dir: Vec3,
    /// The viewer the maps are about; without one, the camera.
    at: Option<Vec3>,
}

impl EntityCasts {
    /// The casts of `mode` under the shadow sun `dir`, about `at`.
    pub fn new(mode: u8, dir: Vec3, at: Option<Vec3>) -> Self {
        Self { mode, dir, at }
    }

    /// Whether any map draws.
    pub(crate) fn any(&self) -> bool {
        self.mode > 0
    }

    /// Whether the bands draw, which gather the doodads and the map objects.
    pub(crate) fn bands(&self) -> bool {
        has_bands(self.mode)
    }

    /// Whether a unit's sphere reaches a map's box across the light, past its radius floor; `eye` is
    /// the camera.
    pub fn takes(&self, eye: Vec3, centre: Vec3, radius: f32) -> bool {
        self.reaches(eye, centre, radius, self.mode >= SHADOW_MODE_MAX, true)
    }

    /// [`Self::takes`] for a GameObject, which the maps gather as scenery (`0x7bbb37`-`0x7bbb45`).
    /// One that is `moved` ([`MovedObject`]) is no map entity but a doodad or a building of the map
    /// (`0x711a10`), which no floor holds.
    pub fn takes_object(&self, eye: Vec3, centre: Vec3, radius: f32, moved: bool) -> bool {
        self.reaches(eye, centre, radius, self.bands(), !moved)
    }

    fn reaches(&self, eye: Vec3, centre: Vec3, radius: f32, bands: bool, floors: bool) -> bool {
        if !self.any() {
            return false;
        }
        let off = centre - self.at.unwrap_or(eye);
        let across = (off - self.dir * off.dot(self.dir)).length();
        // The box is square, turned about the light: its corners bound it.
        let reaches = |half: f32, snap: f32, floor: f32| {
            (!floors || radius >= floor)
                && across <= std::f32::consts::SQRT_2 * half + radius + snap
        };
        reaches(DYN_RADIUS, 1.0, DYN_MIN_RADIUS)
            || (bands
                && (0..3).any(|b| {
                    let snap = BAND_CELL[b] * 3f32.sqrt();
                    reaches(BAND_RADIUS[b], snap, BAND_MIN_RADIUS[b])
                }))
    }
}

/// Sets where the maps take map entities from, for the scene cull.
fn place_entity_casts(
    quality: Res<ExtShadowQuality>,
    lighting: Res<crate::lighting::WowLighting>,
    viewer: Res<Viewer>,
    mut casts: ResMut<EntityCasts>,
) {
    casts.set_if_neq(match quality.0.min(SHADOW_MODE_MAX) {
        0 => EntityCasts::default(),
        mode => EntityCasts::new(mode, shadow_light_dir(lighting.sun_dir), viewer.at),
    });
}

/// A light carrying maps, while a mode past 0 is set.
#[derive(Component)]
struct ShadowLight;

/// The [`ShadowLight`] whose one cascade is the indoor map; the other's are the outdoor maps.
#[derive(Component, Clone, Copy, ExtractComponent)]
pub(crate) struct IndoorMap;

/// The indoor light's cascade overlap, which tells `wow_shadow.wgsl` the two apart: Bevy orders them
/// by entity. The outdoor light's is 0, and nothing else reads it.
const INDOOR_OVERLAP: f32 = 0.5;

/// A band as last drawn at modes 3 and 4: its centre, the shadow sun and when.
#[derive(Clone, Copy)]
struct HeldBand {
    center: Vec3,
    dir: Vec3,
    at: f32,
}

/// The bands' held maps at modes 3 and 4; `None` until drawn.
#[derive(Resource, Default)]
struct HeldBands([Option<HeldBand>; 3]);

/// A caster that is no unit, as the queries split them at modes 3 and 4 (`0x7bbb37`, `0x7bcb3b`,
/// `0x7bd12e`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Scenery {
    /// A model without an animated bone, or a building that stands: flag 8.
    Still,
    /// A model with one, or a building an object has moved and its props ([`MovedObject`]): flag 4.
    Moving,
    /// A model with one, larger than [`DYN_MAX_RADIUS`].
    MovingLarge,
}

impl Scenery {
    /// The class of a placed model at `scale`.
    pub(crate) fn of(rule: &ShadowRule, scale: f32) -> Self {
        match (rule.moves, rule.radius * scale > DYN_MAX_RADIUS) {
            (false, _) => Self::Still,
            (true, false) => Self::Moving,
            (true, true) => Self::MovingLarge,
        }
    }
}

/// What the maps take this frame, set with the cascades and read by every caster pass.
#[derive(Resource, Clone, Copy, PartialEq, ExtractResource)]
pub(crate) struct ShadowPlan {
    /// Per cascade, drawn this frame; a held band keeps the map it drew last.
    draw: [bool; 4],
    /// Mode 5: a band skips a caster wholly inside the next-inner map's box (`0x874890`).
    pub(crate) exclude_inner: bool,
    /// Modes 3 and 4: units and moving scenery in the dynamic map, still scenery in the bands.
    split: bool,
}

impl Default for ShadowPlan {
    fn default() -> Self {
        Self {
            draw: [true; 4],
            exclude_inner: false,
            split: false,
        }
    }
}

impl ShadowPlan {
    /// Whether cascade `i` is drawn this frame.
    pub(crate) fn draws(&self, i: usize) -> bool {
        self.draw.get(i).copied().unwrap_or(true)
    }

    /// Whether cascade `i` takes a piece of scenery.
    pub(crate) fn takes_scenery(&self, i: usize, scenery: Scenery) -> bool {
        !self.split
            || match i {
                0 => scenery == Scenery::Moving,
                _ => scenery == Scenery::Still,
            }
    }

    /// Whether cascade `i` takes a unit whose bounding sphere has `radius` (`None` unknown): past
    /// the map's floor, and at modes 3 and 4 in the dynamic map alone, under its ceiling.
    fn takes_unit(&self, i: usize, radius: Option<f32>) -> bool {
        past_floor(i, radius)
            && (!self.split || i == 0 && radius.is_none_or(|r| r <= DYN_MAX_RADIUS))
    }
}

/// Whether a map entity's bounding sphere reaches cascade `i`'s floor; an unknown one passes.
fn past_floor(i: usize, radius: Option<f32>) -> bool {
    let floor = i
        .checked_sub(1)
        .map_or(DYN_MIN_RADIUS, |b| BAND_MIN_RADIUS[b]);
    radius.is_none_or(|r| r >= floor)
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<ExtShadowQuality>()
        .init_resource::<EntityCasts>()
        .init_resource::<HeldBands>()
        .init_resource::<ShadowPlan>()
        .add_plugins((
            ExtractResourcePlugin::<ShadowPlan>::default(),
            ExtractComponentPlugin::<IndoorMap>::default(),
        ))
        .add_systems(
            PostUpdate,
            (
                sync_shadow_light.run_if(resource_changed::<ExtShadowQuality>),
                mute_non_casters,
                mute_world_casters.run_if(caster_set_due),
                aim_shadow_light.run_if(light_exists),
                place_entity_casts,
            )
                .chain()
                // The shadow's light aimed along day and night's sun (`0x7816f0` at `0x783394`), in
                // the world update ahead of the render's cascades and the
                // scene render's animate (`0x821a20` at `0x79ac13`).
                .in_set(crate::schedule::WorldWork::Update)
                .before(bevy::app::AnimationSystems)
                .before(bevy::transform::TransformSystems::Propagate),
        )
        // After every `PostUpdate` camera switch, before the extract.
        .add_systems(Last, cover_late_views.run_if(light_exists))
        .add_systems(
            PostUpdate,
            place_cascades
                .in_set(crate::schedule::WorldWork::Render)
                .run_if(light_exists)
                .in_set(SimulationLightSystems::UpdateDirectionalLightCascades)
                .after(build_directional_light_cascades),
        )
        .add_systems(
            PostUpdate,
            narrow_cascade_frusta
                .in_set(crate::schedule::WorldWork::Render)
                .run_if(light_exists)
                .after(SimulationLightSystems::UpdateLightFrusta)
                .before(SimulationLightSystems::CheckLightVisibility),
        )
        .add_systems(
            PostUpdate,
            trim_casters
                .in_set(crate::schedule::WorldWork::Render)
                .run_if(light_exists)
                .after(SimulationLightSystems::CheckLightVisibility),
        )
        .add_observer(drop_gone_view);
    // It only asserts, so a build without debug assertions has nothing to run.
    if cfg!(debug_assertions) {
        app.add_systems(Last, check_no_cascade_layers);
    }
    if let Some(render_app) = app.get_sub_app_mut(bevy::render::RenderApp) {
        render_app.add_systems(
            bevy::render::Render,
            keep_held_maps.in_set(bevy::render::RenderSystems::PrepareResources),
        );
    }
}

/// A held band's layer loads instead of clearing, so the map it drew last survives the frame.
/// Bevy hands the light the same cached array texture each frame while its shape holds; a new
/// shape comes with a mode change, which redraws every band.
fn keep_held_maps(
    plan: Option<Res<ShadowPlan>>,
    mut views: Query<(&mut bevy::pbr::ShadowView, &bevy::pbr::LightEntity)>,
) {
    let Some(plan) = plan else {
        return;
    };
    for (mut view, light) in &mut views {
        if let bevy::pbr::LightEntity::Directional { cascade_index, .. } = light {
            if !plan.draws(*cascade_index) {
                let target = view.depth_attachment.view.clone();
                view.depth_attachment = bevy::render::texture::DepthAttachment::new(target, None);
            }
        }
    }
}

fn light_exists(lights: Query<(), With<ShadowLight>>) -> bool {
    !lights.is_empty()
}

/// An opted-out view must share no render layer with a shadow-casting directional light:
/// `bevy_pbr` 0.18.1 `prepare_lights` unwraps the view's cascade for every view the light's
/// layers intersect. Registered only with debug assertions.
fn check_no_cascade_layers(
    views: Query<(Entity, Option<&RenderLayers>), With<bevy::light::NoDirectionalLightCascades>>,
    lights: Query<(&DirectionalLight, Option<&RenderLayers>)>,
) {
    for (view, view_layers) in &views {
        let view_layers = view_layers.cloned().unwrap_or_default();
        for (light, light_layers) in &lights {
            if !light.shadows_enabled {
                continue;
            }
            let light_layers = light_layers.cloned().unwrap_or_default();
            debug_assert!(
                !view_layers.intersects(&light_layers),
                "view {view} opts out of directional-light shadow cascades but shares a render \
                 layer with a shadow-casting DirectionalLight: bevy_pbr prepare_lights unwraps \
                 the cascade for every view the light's layers intersect"
            );
        }
    }
}

/// Spawn, reshape or drop the lights on a mode change; a fresh mode re-centres every band.
fn sync_shadow_light(
    mut commands: Commands,
    quality: Res<ExtShadowQuality>,
    mut lights: Query<(Entity, &mut CascadeShadowConfig, Has<IndoorMap>), With<ShadowLight>>,
    mut held: ResMut<HeldBands>,
) {
    let mode = quality.0.min(SHADOW_MODE_MAX);
    held.0 = [None; 3];
    if mode == 0 {
        for (light, ..) in &lights {
            commands.entity(light).despawn();
        }
        return;
    }
    commands.insert_resource(DirectionalLightShadowMap {
        size: shadow_map_size(mode),
    });
    // The bounds only size Bevy's cascade list; their values feed nothing of ours.
    let config = |indoor: bool| CascadeShadowConfig {
        bounds: [DYN_RADIUS, BAND_RADIUS[0], BAND_RADIUS[1], BAND_RADIUS[2]]
            [..if indoor { 1 } else { cascade_count(mode) }]
            .to_vec(),
        overlap_proportion: if indoor { INDOOR_OVERLAP } else { 0.0 },
        minimum_distance: 0.1,
    };
    if !lights.is_empty() {
        for (_, mut existing, indoor) in &mut lights {
            *existing = config(indoor);
        }
        return;
    }
    for indoor in [false, true] {
        let mut light = commands.spawn((
            ShadowLight,
            // No illuminance: the light only carries the maps, it lights nothing.
            DirectionalLight {
                illuminance: 0.0,
                shadows_enabled: true,
                ..default()
            },
            config(indoor),
            Transform::default(),
        ));
        if indoor {
            light.insert(IndoorMap);
        }
    }
}

/// Keep the shadow light's per-view maps extractable. Bevy builds the cascades in `PostUpdate`
/// (`build_directional_light_cascades`) for the cameras active then, and its light prepare unwraps
/// each view's entry; a booth camera the UI render turns on later in `PostUpdate`
/// (`gate_booth_cameras`) would reach the render world with none. Its extract also stops at the
/// first key it cannot map to a render entity, losing every entry after it, so a key left by a
/// despawned camera drops live views'. Before the extract: drop keys of entities gone from the
/// render world, and give each active camera without an entry an empty one (it casts no sun
/// shadow that frame; the next build covers it).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn cover_late_views(
    cameras: Query<(Entity, &Camera)>,
    synced: Query<(), With<bevy::render::sync_world::RenderEntity>>,
    mut lights: Query<
        (
            &mut Cascades,
            &mut CascadesFrusta,
            &mut CascadesVisibleEntities,
        ),
        With<ShadowLight>,
    >,
) {
    for (mut cascades, mut frusta, mut visible) in &mut lights {
        // A camera spawned this frame syncs at the extract's start, so it counts as live.
        let live = |k: &Entity| synced.contains(*k) || cameras.contains(*k);
        if cascades.cascades.keys().any(|k| !live(k)) {
            cascades.cascades.retain(|k, _| live(k));
        }
        if frusta.frusta.keys().any(|k| !live(k)) {
            frusta.frusta.retain(|k, _| live(k));
        }
        if visible.entities.keys().any(|k| !live(k)) {
            visible.entities.retain(|k, _| live(k));
        }
        for (view, camera) in &cameras {
            if !camera.is_active {
                continue;
            }
            if !cascades.cascades.contains_key(&view) {
                cascades.cascades.insert(view, Vec::new());
            }
            if !frusta.frusta.contains_key(&view) {
                frusta.frusta.insert(view, Vec::new());
            }
            if !visible.entities.contains_key(&view) {
                visible.entities.insert(view, Vec::new());
            }
        }
    }
}

/// Turn the light down the shadow sun each frame the lighting moves.
#[allow(clippy::type_complexity)] // one light's place
fn aim_shadow_light(
    lighting: Res<crate::lighting::WowLighting>,
    fresh: Query<(), Added<ShadowLight>>,
    // A light, which no unit's tilt node is.
    mut lights: Query<
        (&mut Transform, &mut GlobalTransform),
        (With<ShadowLight>, With<DirectionalLight>),
    >,
) {
    if !lighting.is_changed() && fresh.is_empty() {
        return;
    }
    let aimed_at = Transform::IDENTITY.looking_to(shadow_light_dir(lighting.sun_dir), Vec3::NEG_Z);
    for (mut t, mut global) in &mut lights {
        t.set_if_neq(aimed_at);
        global.set_if_neq(aimed_at.into());
    }
}

/// Replace Bevy's frustum-fitted cascades with the reference's maps about the viewer, and decide
/// which maps draw this frame.
///
/// The world camera holds the maps switched off too: they sit about the viewer, not the camera,
/// and its gate switches it on in the render, after Bevy's light passes (`gate_world_camera`), so
/// the frame it comes on draws with its maps, their casters gathered.
#[allow(clippy::too_many_arguments)]
fn place_cascades(
    quality: Res<ExtShadowQuality>,
    lighting: Res<crate::lighting::WowLighting>,
    viewer: Res<Viewer>,
    time: Res<Time<Real>>,
    camera: Query<(Entity, &GlobalTransform), With<WorldCamera>>,
    mut held: ResMut<HeldBands>,
    mut plan: ResMut<ShadowPlan>,
    mut lights: Query<(&mut Cascades, Has<IndoorMap>), With<ShadowLight>>,
) {
    let mode = quality.0.min(SHADOW_MODE_MAX);
    let Some(at) = viewer
        .at
        .or_else(|| camera.iter().next().map(|(_, t)| t.translation()))
    else {
        return;
    };
    let size = shadow_map_size(mode);
    let dir = shadow_light_dir(lighting.sun_dir);
    let now = time.elapsed_secs();
    let mut next = ShadowPlan {
        draw: [true; 4],
        exclude_inner: mode >= 5,
        split: has_bands(mode) && mode < 5,
    };
    let mut maps = Vec::with_capacity(4);
    maps.push(map_cascade(dyn_center(at, size), DYN_RADIUS, dir, size));
    if has_bands(mode) {
        let redraw = if mode >= 5 {
            [true; 3]
        } else {
            bands_to_draw(&held.0, at, dir, now)
        };
        for (band, &radius) in BAND_RADIUS.iter().enumerate() {
            let (center, band_dir) = if mode >= 5 {
                (snapped_band_center(at, band), dir)
            } else {
                if redraw[band] {
                    let center = held_band_center(held.0[band].map(|h| h.center), at, band);
                    held.0[band] = Some(HeldBand {
                        center,
                        dir,
                        at: now,
                    });
                }
                let h = held.0[band].expect("a band is drawn before it is held");
                (h.center, h.dir)
            };
            next.draw[band + 1] = redraw[band];
            maps.push(map_cascade(center, radius, band_dir, size));
        }
    }
    plan.set_if_neq(next);
    for (mut cascades, indoor) in &mut lights {
        // The indoor map is the dynamic map's box (`0x8760d5` makes the one matrix both draw with).
        let maps = if indoor { &maps[..1] } else { &maps[..] };
        for view in cascades.cascades.values_mut() {
            view.clear();
            view.extend_from_slice(maps);
        }
        for (view, _) in &camera {
            cascades
                .cascades
                .entry(view)
                .or_insert_with(|| maps.to_vec());
        }
    }
}

/// A view that goes leaves every light's maps with it. The render's steps spawn and despawn their
/// booths' cameras after Bevy's light passes have keyed them, and Bevy's light extract stops at the
/// first key with no render entity, dropping the keys after it, the world camera's among them.
fn drop_gone_view(
    gone: On<Remove, Camera>,
    mut lights: Query<(
        &mut Cascades,
        &mut CascadesFrusta,
        &mut CascadesVisibleEntities,
    )>,
) {
    for (mut cascades, mut frusta, mut visible) in &mut lights {
        cascades.cascades.remove(&gone.entity);
        frusta.frusta.remove(&gone.entity);
        visible.entities.remove(&gone.entity);
    }
}

/// Which held bands draw this frame at modes 3 and 4: every band not yet drawn, and at most one
/// more, the innermost whose viewer moved past its update distance (`0x874890`) or whose sun
/// turned, else the innermost due its refresh.
fn bands_to_draw(held: &[Option<HeldBand>; 3], at: Vec3, dir: Vec3, now: f32) -> [bool; 3] {
    let mut draw = held.map(|h| h.is_none());
    let moved = |b: usize| {
        held[b].is_some_and(|h| {
            h.center.distance_squared(at) > BAND_UPDATE_DIST_SQ[b] || h.dir.dot(dir) < BAND_SUN_COS
        })
    };
    let stale = |b: usize| held[b].is_some_and(|h| now - h.at >= BAND_REFRESH_SECS[b]);
    if let Some(b) = (0..3)
        .find(|&b| moved(b))
        .or_else(|| (0..3).find(|&b| stale(b)))
    {
        draw[b] = true;
    }
    draw
}

/// Texels of padding around a narrowed cull rect, for the receivers' filter taps.
const CULL_PAD_TEXELS: f32 = 4.0;

/// Cull each map's casters with its frustum narrowed to the camera's clip frustum, as the
/// reference does under `shadowCull` (`0x7bafd0`): the map renders with its full matrix, but only
/// the rect of it the camera's frustum covers along the light gathers casters, since a receiver on
/// screen samples only there. Bevy culls with `CascadesFrusta` and renders with `Cascades`, so this
/// rewrites the former after Bevy builds it.
///
/// A held band takes nothing: its frustum admits no caster. A band drawn at modes 3 and 4 is kept
/// for later frames, so it gathers its whole box, as the reference's flag-8 queries do.
fn narrow_cascade_frusta(
    quality: Res<ExtShadowQuality>,
    plan: Res<ShadowPlan>,
    cam: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    mut lights: Query<(&Cascades, &mut CascadesFrusta), With<ShadowLight>>,
) {
    let Some((cam_t, Projection::Perspective(p))) = cam.iter().next() else {
        return;
    };
    let corners = Projection::Perspective(p.clone())
        .get_frustum_corners(-p.near, -p.far)
        .map(|c| cam_t.affine().transform_point3a(c));
    let pad = CULL_PAD_TEXELS * 2.0 / shadow_map_size(quality.0.min(SHADOW_MODE_MAX)) as f32;
    for (cascades, mut frusta) in &mut lights {
        for (view, maps) in &cascades.cascades {
            let Some(view_frusta) = frusta.frusta.get_mut(view) else {
                continue;
            };
            for (i, (map, frustum)) in maps.iter().zip(view_frusta.iter_mut()).enumerate() {
                if !plan.draws(i) {
                    *frustum = empty_frustum();
                } else if i > 0 && plan.split {
                    continue;
                } else if let Some(narrowed) = narrowed_cull(&map.clip_from_world, &corners, pad) {
                    *frustum = narrowed;
                }
            }
        }
    }
}

/// A frustum no box meets: every half-space lies beyond any finite box, up a unit normal (a zero
/// normal would normalise to NaN and admit everything).
fn empty_frustum() -> Frustum {
    Frustum {
        half_spaces: [HalfSpace::new(Vec4::new(0.0, 1.0, 0.0, f32::MIN)); 6],
    }
}

/// A map's cull frustum shrunk to the clip-space XY rect of the camera frustum's corners, padded
/// and clamped to the map; `None` when the camera's rect misses the map.
fn narrowed_cull(
    clip_from_world: &Mat4,
    corners: &[bevy::math::Vec3A; 8],
    pad: f32,
) -> Option<bevy::camera::primitives::Frustum> {
    let (mut lo, mut hi) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
    for c in corners {
        let p = clip_from_world.project_point3(Vec3::from(*c)).truncate();
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let lo = (lo - pad).max(Vec2::NEG_ONE);
    let hi = (hi + pad).min(Vec2::ONE);
    if hi.x <= lo.x || hi.y <= lo.y {
        return None;
    }
    // Clip XY [lo, hi] onto [-1, 1]; depth and w untouched.
    let scale = 2.0 / (hi - lo);
    let offset = -(hi + lo) / (hi - lo);
    let remap = Mat4::from_cols(
        Vec4::new(scale.x, 0.0, 0.0, 0.0),
        Vec4::new(0.0, scale.y, 0.0, 0.0),
        Vec4::new(0.0, 0.0, 1.0, 0.0),
        Vec4::new(offset.x, offset.y, 0.0, 1.0),
    );
    Some(bevy::camera::primitives::Frustum::from_clip_from_world(
        &(remap * *clip_from_world),
    ))
}

/// The map entity a part belongs to.
struct Owner {
    /// A PC or NPC body; a GameObject is scenery to the maps.
    unit: bool,
    /// Its bounding-sphere radius, when its box is known.
    radius: Option<f32>,
    standing: Standing,
    /// Its feet are at most [`INDOOR_CEILING`] above the viewer's.
    below: bool,
}

impl Owner {
    /// Whether the outdoor maps may take it.
    fn outdoors(&self) -> bool {
        match self.standing {
            Standing::Outdoors => true,
            Standing::Doorway => self.below,
            Standing::Indoors => false,
        }
    }

    /// Whether the indoor map takes it.
    fn indoors(&self) -> bool {
        self.unit && self.standing != Standing::Outdoors && self.below && past_floor(0, self.radius)
    }
}

/// Drop from each map the casters the reference's gather leaves out of it (`0x7bb9d0`, `0x7bc890`,
/// `0x7bcf20`): every one from a held band; a map entity under the map's radius floor; at modes 3
/// and 4 the ones the split keeps elsewhere ([`ShadowPlan::takes_scenery`]); one indoors from the
/// outdoor maps, and all but those from the indoor one ([`Owner`]); at mode 5 one wholly inside the
/// next-inner map's box. A skinned part carries no `Aabb` (`NoFrustumCulling`), and the caster fill
/// admits it to every cascade, so the owner test must not need one: a held band would otherwise keep
/// the body where it stood when drawn.
#[allow(clippy::type_complexity)]
fn trim_casters(
    plan: Res<ShadowPlan>,
    viewer: Res<Viewer>,
    camera: Query<&GlobalTransform, With<WorldCamera>>,
    mut lights: Query<(&Cascades, &mut CascadesVisibleEntities, Has<IndoorMap>), With<ShadowLight>>,
    parts: Query<(
        Option<&Aabb>,
        &GlobalTransform,
        Option<&ModelPart>,
        Option<&PickMesh>,
        Option<&BillboardCard>,
    )>,
    parents: Query<&ChildOf>,
    units: Query<(&WorldUnit, &GlobalTransform, Option<&InteriorAnchor>)>,
    moved_objects: Query<(), With<MovedObject>>,
) {
    // A card is a world root: it belongs with the model it follows.
    let body = |e: Entity, card: Option<&BillboardCard>| {
        card.and_then(BillboardCard::follows).unwrap_or(e)
    };
    // By the object it belongs to, not one that object rides.
    let moved = |mut e: Entity| -> bool {
        loop {
            if moved_objects.contains(e) {
                return true;
            }
            match parents.get(e) {
                Ok(up) if !units.contains(e) => e = up.parent(),
                _ => return false,
            }
        }
    };
    // With no body the plane is the camera's own height (`0x79abd5`).
    let ceiling = match viewer.at {
        Some(at) => at.y + INDOOR_CEILING,
        None => camera
            .iter()
            .next()
            .map_or(f32::MAX, |t| t.translation().y + INDOOR_CEILING - 2.0),
    };
    let owner = |mut e: Entity| -> Option<Owner> {
        loop {
            if let Ok((unit, t, anchor)) = units.get(e) {
                let scale = t.affine().matrix3.col(0).length();
                return Some(Owner {
                    unit: unit.wades,
                    radius: unit
                        .bound
                        .map(|b| Vec3::from(b.half_extents).length() * unit.scale * scale),
                    standing: anchor.map_or(Standing::Outdoors, InteriorAnchor::standing),
                    below: t.translation().y <= ceiling,
                });
            }
            e = parents.get(e).ok()?.parent();
        }
    };
    let still = ShadowRule::default();
    let takes = |i: usize,
                 e: Entity,
                 t: &GlobalTransform,
                 part: Option<&ModelPart>,
                 mesh: Option<&PickMesh>| {
        let doodad = part.is_some_and(|p| p.kind == ModelKind::Doodad);
        let rule = mesh.map_or(&still, |m| &m.0.shadow);
        let scenery = || Scenery::of(rule, t.affine().matrix3.col(0).length());
        // A building's batch by its mesh: an object's building draws as a GameObject.
        let building = mesh.is_some_and(|m| m.0.wmo_batch.is_some());
        // An interior group's batch is in no map (`0x7bca0b`), as in the retained pass.
        if building && mesh.is_some_and(|m| m.0.interior) {
            return false;
        }
        // It and its props go by the building's own flag, whatever moves in them and however large
        // (`0x7bc8ec`-`0x7bc920`).
        if building || doodad && moved(e) {
            let class = if moved(e) {
                Scenery::Moving
            } else {
                Scenery::Still
            };
            return plan.takes_scenery(i, class);
        }
        // A doodad is its own caster, on an object's building too, and no floor holds it; nor a
        // lift's or a trapdoor's model, which 12340 makes a doodad (`0x711a10`) and never tests for
        // a room.
        let owner = if doodad || moved(e) { None } else { owner(e) };
        match owner {
            Some(o) if !o.outdoors() => false,
            Some(o) if o.unit => plan.takes_unit(i, o.radius),
            Some(o) => past_floor(i, o.radius) && plan.takes_scenery(i, scenery()),
            None => plan.takes_scenery(i, scenery()),
        }
    };
    for (cascades, mut visible, indoor) in &mut lights {
        if indoor {
            for list in visible.entities.values_mut().flatten() {
                list.entities.retain(|&e| {
                    let card = parts.get(e).ok().and_then(|p| p.4);
                    owner(body(e, card)).is_some_and(|o| o.indoors())
                });
            }
            continue;
        }
        for (view, per_map) in visible.entities.iter_mut() {
            let Some(maps) = cascades.cascades.get(view) else {
                continue;
            };
            for (i, list) in per_map.iter_mut().enumerate() {
                if !plan.draws(i) {
                    list.entities.clear();
                    continue;
                }
                let inner = (plan.exclude_inner && i > 0).then(|| maps[i - 1].clip_from_world);
                list.entities.retain(|&e| {
                    let Ok((aabb, t, part, mesh, card)) = parts.get(e) else {
                        return true;
                    };
                    if !takes(i, body(e, card), t, part, mesh) {
                        return false;
                    }
                    let (Some(inner), Some(aabb)) = (inner, aabb) else {
                        return true;
                    };
                    let m = t.affine().matrix3;
                    let h = Vec3::from(aabb.half_extents);
                    let half = Vec3::new(
                        m.row(0).abs().dot(h.into()),
                        m.row(1).abs().dot(h.into()),
                        m.row(2).abs().dot(h.into()),
                    );
                    !inside_map(&inner, t.transform_point(aabb.center.into()), half)
                });
            }
        }
    }
}

/// Whether a model part can enter the maps at all, as the gather has it (`0x834660`): its render
/// flags decide first ([`ShadowCast`]), then its blend. The caster shader holds the same.
fn part_casts(blend: ModelBlend, cast: ShadowCast) -> bool {
    match cast {
        ShadowCast::Never => false,
        ShadowCast::Always => true,
        ShadowCast::ByBlend => matches!(blend, ModelBlend::Opaque | ModelBlend::AlphaTest),
    }
}

/// Keep a part that never casts out of the maps from its spawn.
#[allow(clippy::type_complexity)]
fn mute_non_casters(
    mut commands: Commands,
    parts: Query<
        (Entity, &ModelPart, Option<&PickMesh>),
        (Added<ModelPart>, Without<NotShadowCaster>),
    >,
) {
    for (e, part, mesh) in &parts {
        if !part_casts(part.blend, mesh.map_or_default(|m| m.0.shadow.cast)) {
            commands.entity(e).insert(NotShadowCaster);
        }
    }
}

/// The caster set needs work: the mode moved, or modes 1 and 2 are keeping new meshes out.
fn caster_set_due(quality: Res<ExtShadowQuality>) -> bool {
    quality.is_changed() || units_only(quality.0)
}

/// A mesh kept out of the maps at modes 1 and 2 because no PC/NPC body owns it.
#[derive(Component)]
struct MutedCaster;

/// At modes 1 and 2 only PC/NPC bodies cast (`0x7bb9d0`, query flags 3): every other mesh takes
/// [`NotShadowCaster`]; leaving those modes gives them back.
#[allow(clippy::type_complexity)]
fn mute_world_casters(
    mut commands: Commands,
    quality: Res<ExtShadowQuality>,
    mut was_units_only: Local<bool>,
    added: Query<
        Entity,
        (
            Added<Mesh3d>,
            Without<MutedCaster>,
            Without<NotShadowCaster>,
        ),
    >,
    unmuted: Query<Entity, (With<Mesh3d>, Without<MutedCaster>, Without<NotShadowCaster>)>,
    muted: Query<Entity, With<MutedCaster>>,
    parents: Query<&ChildOf>,
    units: Query<&WorldUnit>,
) {
    let now = units_only(quality.0);
    let entering = now && !*was_units_only;
    let leaving = !now && *was_units_only;
    *was_units_only = now;
    if leaving {
        for e in &muted {
            commands
                .entity(e)
                .remove::<(NotShadowCaster, MutedCaster)>();
        }
        return;
    }
    if !now {
        return;
    }
    let mut mute = |e: Entity| {
        if !owned_by_body(e, &parents, &units) {
            commands.entity(e).insert((NotShadowCaster, MutedCaster));
        }
    };
    if entering {
        unmuted.iter().for_each(&mut mute);
    } else {
        added.iter().for_each(&mut mute);
    }
}

/// Whether a PC/NPC body (a wading [`WorldUnit`]) is the mesh or one of its ancestors: its parts,
/// attachments and mount.
fn owned_by_body(mut e: Entity, parents: &Query<&ChildOf>, units: &Query<&WorldUnit>) -> bool {
    loop {
        if let Ok(unit) = units.get(e) {
            return unit.wades;
        }
        match parents.get(e) {
            Ok(child_of) => e = child_of.parent(),
            Err(_) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An opted-out view on its own layer is clean.
    #[test]
    fn an_opted_out_view_on_its_own_layer_is_clean() {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::light::NoDirectionalLightCascades;
        let mut world = World::new();
        world.spawn((NoDirectionalLightCascades, RenderLayers::layer(5)));
        world.spawn(DirectionalLight {
            shadows_enabled: true,
            ..default()
        });
        world
            .run_system_once(check_no_cascade_layers)
            .expect("the check runs");
    }

    /// An opted-out view sharing a shadow-casting light's layer trips the check.
    #[test]
    #[should_panic(expected = "opts out of directional-light shadow cascades")]
    fn an_opted_out_view_sharing_a_shadow_lights_layers_is_rejected() {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::light::NoDirectionalLightCascades;
        let mut world = World::new();
        world.spawn(NoDirectionalLightCascades);
        world.spawn(DirectionalLight {
            shadows_enabled: true,
            ..default()
        });
        world
            .run_system_once(check_no_cascade_layers)
            .expect("the check runs");
    }

    #[test]
    fn map_sizes_follow_the_mode() {
        let sizes: Vec<usize> = (1..=5).map(shadow_map_size).collect();
        assert_eq!(sizes, [1024, 2048, 1024, 2048, 2048]);
        assert!(!has_bands(2) && has_bands(3) && has_bands(5));
        assert!(units_only(1) && units_only(2) && !units_only(0) && !units_only(3));
    }

    /// The plan of a mode, as [`place_cascades`] makes it.
    fn plan(mode: u8) -> ShadowPlan {
        ShadowPlan {
            draw: [true; 4],
            exclude_inner: mode >= 5,
            split: has_bands(mode) && mode < 5,
        }
    }

    /// At modes 3 and 4 scenery that moves is in the dynamic map alone, and in none when it is
    /// larger than 25 yd; what stands still is in the bands alone. Mode 5 takes every one in every
    /// map.
    #[test]
    fn moving_scenery_casts_in_the_near_map_and_still_scenery_in_the_bands() {
        let model = |moves, radius| ShadowRule {
            moves,
            radius,
            ..default()
        };
        assert_eq!(Scenery::of(&model(false, 90.0), 1.0), Scenery::Still);
        assert_eq!(Scenery::of(&model(true, 25.0), 1.0), Scenery::Moving);
        assert_eq!(Scenery::of(&model(true, 13.0), 2.0), Scenery::MovingLarge);
        assert_eq!(Scenery::of(&model(true, 40.0), 0.5), Scenery::Moving);
        let maps = |mode, s| [0, 1, 2, 3].map(|i| plan(mode).takes_scenery(i, s));
        for mode in [3, 4] {
            assert_eq!(maps(mode, Scenery::Moving), [true, false, false, false]);
            assert_eq!(maps(mode, Scenery::Still), [false, true, true, true]);
            assert_eq!(maps(mode, Scenery::MovingLarge), [false; 4]);
        }
        for s in [Scenery::Still, Scenery::Moving, Scenery::MovingLarge] {
            assert_eq!(maps(5, s), [true; 4], "{s:?}");
        }
    }

    /// Every mode draws the indoor map beside its outdoor ones, told apart by the word the shader
    /// tests.
    #[test]
    fn every_mode_has_an_indoor_map() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<HeldBands>();
        world.insert_resource(ExtShadowQuality(1));
        for mode in [1, 3, 5, 2, 4] {
            world.insert_resource(ExtShadowQuality(mode));
            world.run_system_once(sync_shadow_light).unwrap();
            let mut lights: Vec<(bool, usize, f32)> = world
                .query_filtered::<(&CascadeShadowConfig, Has<IndoorMap>), With<ShadowLight>>()
                .iter(&world)
                .map(|(c, indoor)| (indoor, c.bounds.len(), c.overlap_proportion))
                .collect();
            lights.sort_by_key(|l| l.0);
            assert_eq!(
                lights,
                [(false, cascade_count(mode), 0.0), (true, 1, INDOOR_OVERLAP)],
                "mode {mode}"
            );
        }
        world.insert_resource(ExtShadowQuality(0));
        world.run_system_once(sync_shadow_light).unwrap();
        assert_eq!(world.query::<&ShadowLight>().iter(&world).count(), 0);
        let src = include_str!("../../benilla-assets/src/shaders/wow_shadow.wgsl");
        let mark: f32 = src
            .split_once("const INDOOR_MARK: f32 = ")
            .and_then(|(_, rest)| rest.split_once(';'))
            .expect("the shader's threshold")
            .0
            .parse()
            .unwrap();
        assert!((0.0..INDOOR_OVERLAP).contains(&mark) && mark > 0.0);
    }

    /// The indoor map takes units alone, those indoors and in a doorway, up to 4 yd above the
    /// viewer; the outdoor maps every map entity but one indoors, and a doorway's under that ceiling.
    #[test]
    fn a_body_indoors_casts_in_the_indoor_map_alone() {
        use Standing::{Doorway, Indoors, Outdoors};
        for (standing, below, outdoors, indoors) in [
            (Outdoors, true, true, false),
            (Outdoors, false, true, false),
            (Doorway, true, true, true),
            (Doorway, false, false, false),
            (Indoors, true, false, true),
            (Indoors, false, false, false),
        ] {
            let body = |unit, radius| Owner {
                unit,
                radius,
                standing,
                below,
            };
            assert_eq!(body(true, Some(1.0)).outdoors(), outdoors, "{standing:?}");
            assert_eq!(body(true, Some(1.0)).indoors(), indoors, "{standing:?}");
            assert_eq!(body(false, Some(1.0)).outdoors(), outdoors, "a chest");
            assert!(!body(false, Some(1.0)).indoors(), "a chest casts none");
            assert!(!body(true, Some(0.2)).indoors(), "under the floor");
        }
    }

    /// A unit meets each map's floor, and at modes 3 and 4 the dynamic map's 25 yd ceiling.
    #[test]
    fn a_unit_casts_between_the_floor_and_the_ceiling() {
        let maps = |mode, r| [0, 1, 2, 3].map(|i| plan(mode).takes_unit(i, r));
        for mode in [3, 4] {
            assert_eq!(maps(mode, Some(1.0)), [true, false, false, false]);
            assert_eq!(maps(mode, Some(0.2)), [false; 4]);
            assert_eq!(maps(mode, Some(26.0)), [false; 4]);
            assert_eq!(maps(mode, None), [true, false, false, false]);
        }
        assert_eq!(maps(5, Some(1.0)), [true, true, false, false]);
        assert_eq!(maps(5, Some(26.0)), [true; 4]);
        assert!(plan(1).takes_unit(0, Some(26.0)));
    }

    /// Who casts by flag and blend, and the caster shader's bits for the two flags.
    #[test]
    fn a_part_casts_by_its_flags_before_its_blend() {
        for blend in [
            ModelBlend::Opaque,
            ModelBlend::AlphaTest,
            ModelBlend::Blend,
            ModelBlend::Mod,
            ModelBlend::Mod2x,
        ] {
            let solid = matches!(blend, ModelBlend::Opaque | ModelBlend::AlphaTest);
            assert_eq!(part_casts(blend, ShadowCast::ByBlend), solid, "{blend:?}");
            assert!(!part_casts(blend, ShadowCast::Never), "{blend:?}");
            assert!(part_casts(blend, ShadowCast::Always), "{blend:?}");
        }
        use crate::model_render::{ALWAYS_CASTS_MARKER, NEVER_CASTS_MARKER};
        let src = include_str!("../../benilla-assets/src/shaders/wow_model_shadow.wgsl");
        assert!(src.contains(&format!("const NEVER_CASTS: u32 = {NEVER_CASTS_MARKER}u;")));
        assert!(src.contains(&format!(
            "const ALWAYS_CASTS: u32 = {ALWAYS_CASTS_MARKER}u;"
        )));
        let casts = &src[src.find("fn casts(").unwrap()..];
        let never = casts.find("| NEVER_CASTS)").expect("tests the never bit");
        let always = casts
            .find("(markers & ALWAYS_CASTS) == 0u")
            .expect("tests the always bit");
        assert!(never < always, "flag 0x40 wins");
    }

    /// A blended part flagged to cast stays in the maps, and an opaque one flagged not to leaves.
    #[test]
    fn the_flags_mute_and_unmute_a_spawned_part() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let mut part = |blend, cast| {
            let mut sub = benilla_formats::RenderSubmesh::default();
            sub.shadow.cast = cast;
            world
                .spawn((
                    ModelPart {
                        kind: ModelKind::Creature,
                        blend,
                    },
                    PickMesh(std::sync::Arc::new(sub)),
                ))
                .id()
        };
        let tiger = part(ModelBlend::Blend, ShadowCast::Always);
        let glow = part(ModelBlend::Blend, ShadowCast::ByBlend);
        let arch = part(ModelBlend::Opaque, ShadowCast::Never);
        world.run_system_once(mute_non_casters).unwrap();
        assert!(!world.entity(tiger).contains::<NotShadowCaster>());
        assert!(world.entity(glow).contains::<NotShadowCaster>());
        assert!(world.entity(arch).contains::<NotShadowCaster>());
    }

    #[test]
    fn the_shadow_sun_steepens_and_clamps() {
        // A low sun: WoW z −0.2 becomes −1.0 before normalising.
        let d = shadow_light_dir(Vec3::new(0.6, -0.2, 0.0));
        let want = Vec3::new(0.6, -1.0, 0.0).normalize();
        assert!(d.abs_diff_eq(want, 1e-6), "{d} vs {want}");
        // A high sun clamps at −1.2.
        let d = shadow_light_dir(Vec3::new(0.3, -0.9, 0.1));
        let want = Vec3::new(0.3, -1.2, 0.1).normalize();
        assert!(d.abs_diff_eq(want, 1e-6), "{d} vs {want}");
    }

    #[test]
    fn held_bands_jump_past_their_update_distance() {
        let c = Vec3::new(100.0, 5.0, 100.0);
        // Within 2 yd of band 0's centre it holds; past it the band jumps to the viewer.
        assert_eq!(held_band_center(Some(c), c + Vec3::X * 1.9, 0), c);
        let far = c + Vec3::X * 2.1;
        assert_eq!(held_band_center(Some(c), far, 0), far);
        // Band 2 holds out to 32 yd.
        assert_eq!(held_band_center(Some(c), c + Vec3::Z * 31.0, 2), c);
        assert_eq!(held_band_center(None, far, 1), far);
    }

    #[test]
    fn mode_five_bands_floor_on_the_world_grid() {
        // WoW (5.5, −3.5, 7.9) on band 1's 4 yd grid is (4, −4, 4).
        let at = wow_to_bevy([5.5, -3.5, 7.9]);
        let c = bevy_to_wow(snapped_band_center(at, 1));
        assert_eq!(c, [4.0, -4.0, 4.0]);
    }

    #[test]
    fn a_map_box_spans_its_radius_and_depth_range() {
        let dir = shadow_light_dir(Vec3::new(0.4, -0.5, 0.3));
        let center = Vec3::new(-1200.0, 40.0, 3500.0);
        let c = map_cascade(center, DYN_RADIUS, dir, 1024);
        let ndc = |p: Vec3| c.clip_from_world.project_point3(p);
        // The centre lands mid-box, 2000 yd from the eye: reverse-Z depth (4000 − 2000)/3999.
        let mid = ndc(center);
        assert!(mid.x.abs() < 1e-4 && mid.y.abs() < 1e-4, "{mid}");
        assert!((mid.z - (DEPTH_FAR - EYE_BACK) / (DEPTH_FAR - DEPTH_NEAR)).abs() < 1e-4);
        // A point the radius off the centre, across the light, sits a box half-side out.
        let across = dir.cross(Vec3::Y).normalize() * DYN_RADIUS;
        let edge = ndc(center + across);
        assert!((edge.truncate().length() - 1.0).abs() < 1e-3, "{edge}");
        // Toward the light is nearer, so deeper in reverse Z.
        assert!(ndc(center - dir * 10.0).z > mid.z);
        assert!((c.texel_size - 40.0 / 1024.0).abs() < 1e-6);
    }

    #[test]
    fn held_bands_redraw_one_at_a_time() {
        let dir = Vec3::NEG_Y;
        let at = Vec3::new(10.0, 0.0, 10.0);
        let held = |center: Vec3, t: f32| Some(HeldBand { center, dir, at: t });
        // Nothing drawn yet: every band draws at once.
        assert_eq!(bands_to_draw(&[None; 3], at, dir, 0.0), [true; 3]);
        // All held and fresh: none draws.
        let still = [held(at, 0.0); 3];
        assert_eq!(bands_to_draw(&still, at, dir, 0.1), [false; 3]);
        // Moved 5 yd: bands 0 and 1 are past their 2 and 4 yd, the innermost goes first.
        let moved = at + Vec3::X * 5.0;
        assert_eq!(bands_to_draw(&still, moved, dir, 0.1), [true, false, false]);
        // A turned sun redraws too.
        let turned = Vec3::new(0.1, -1.0, 0.0).normalize();
        assert_eq!(bands_to_draw(&still, at, turned, 0.1), [true, false, false]);
        // Still, past band 1's refresh but not band 0's (it drew later): band 1.
        let aged = [held(at, 0.5), held(at, 0.0), held(at, 0.5)];
        assert_eq!(bands_to_draw(&aged, at, dir, 0.6), [false, true, false]);
    }

    #[test]
    fn inside_a_map_means_wholly_inside_its_box() {
        let dir = shadow_light_dir(Vec3::new(0.3, -0.8, 0.2));
        let center = Vec3::new(100.0, 20.0, -50.0);
        let m = map_cascade(center, BAND_RADIUS[0], dir, 2048).clip_from_world;
        assert!(inside_map(&m, center, Vec3::splat(2.0)));
        // Any depth along the light stays inside: the box is a prism.
        assert!(inside_map(&m, center - dir * 300.0, Vec3::splat(2.0)));
        // Straddling the box's edge is not inside.
        let side = map_cascade(center, BAND_RADIUS[0], dir, 2048)
            .world_from_cascade
            .x_axis
            .truncate();
        assert!(inside_map(&m, center + side * 30.0, Vec3::splat(2.0)));
        assert!(!inside_map(&m, center + side * 39.0, Vec3::splat(2.0)));
        assert!(!inside_map(&m, center, Vec3::splat(45.0)));
    }

    /// Switches the world camera on after Bevy's light passes, as its gate does in the render.
    #[derive(Resource)]
    struct SwitchOn(bool);

    fn switch_on_late(on: Res<SwitchOn>, mut cams: Query<&mut Camera, With<WorldCamera>>) {
        for mut cam in &mut cams {
            cam.is_active = on.0;
        }
    }

    /// An object behind the camera still casts in the bands at modes 3 and 4, where a unit does not.
    #[test]
    fn the_scene_cull_keeps_an_object_for_the_bands() {
        let at = Vec3::new(100.0, 0.0, 0.0);
        let takes = |mode| {
            let casts = EntityCasts::new(mode, Vec3::NEG_Y, Some(Vec3::ZERO));
            let of = |radius| {
                (
                    casts.takes(Vec3::ZERO, at, radius),
                    casts.takes_object(Vec3::ZERO, at, radius, false),
                )
            };
            (of(12.0), of(0.5))
        };
        for mode in 0..=2 {
            assert_eq!(takes(mode), ((false, false), (false, false)), "mode {mode}");
        }
        for mode in [3, 4] {
            assert_eq!(takes(mode), ((false, true), (false, false)), "mode {mode}");
        }
        assert_eq!(takes(5), ((true, true), (false, false)));
    }

    /// A lift is a doodad to the maps, with no floor: the 640 yd band takes it 300 yd out, where a
    /// chest of its size is under the band's 10 yd.
    #[test]
    fn the_scene_cull_holds_a_moved_object_to_no_floor() {
        let at = Vec3::new(300.0, 0.0, 0.0);
        let casts = EntityCasts::new(4, Vec3::NEG_Y, Some(Vec3::ZERO));
        assert!(!casts.takes_object(Vec3::ZERO, at, 5.0, false));
        assert!(casts.takes_object(Vec3::ZERO, at, 5.0, true));
    }

    /// A model batch for [`outdoor_maps`]: its kind, whether its model has an animated bone, its
    /// radius, and whether it is a building's.
    fn batch(world: &mut World, kind: ModelKind, moves: bool, radius: f32, wmo: bool) -> Entity {
        let mut sub = benilla_formats::RenderSubmesh::default();
        sub.shadow.moves = moves;
        sub.shadow.radius = radius;
        sub.wmo_batch = wmo.then_some(benilla_formats::WmoBatchClass::Ext);
        let blend = ModelBlend::Opaque;
        world
            .spawn((
                ModelPart { kind, blend },
                PickMesh(std::sync::Arc::new(sub)),
                GlobalTransform::default(),
            ))
            .id()
    }

    /// A GameObject whose bounding sphere has `radius`, with `parts` under it.
    fn object(world: &mut World, radius: f32, parts: &[Entity]) -> Entity {
        let half = Vec3::splat(radius / 3f32.sqrt());
        world
            .spawn((
                WorldUnit {
                    wades: false,
                    character_light: false,
                    scale: 1.0,
                    height: 2.0,
                    bound: Some(Aabb::from_min_max(-half, half)),
                    link: None,
                    head_links: true,
                },
                GlobalTransform::default(),
            ))
            .add_children(parts)
            .id()
    }

    /// Which outdoor maps of `mode` still hold `caster` once the trim has run.
    fn outdoor_maps(world: &mut World, mode: u8, caster: Entity) -> [bool; 4] {
        use bevy::camera::visibility::VisibleMeshEntities;
        use bevy::ecs::system::RunSystemOnce;
        let view = world.spawn_empty().id();
        let map = map_cascade(Vec3::ZERO, DYN_RADIUS, shadow_light_dir(Vec3::NEG_Y), 1024);
        let mut cascades = Cascades::default();
        cascades.cascades.insert(view, vec![map; 4]);
        let mut held = VisibleMeshEntities::default();
        held.entities.push(caster);
        let mut visible = CascadesVisibleEntities::default();
        visible.entities.insert(view, vec![held; 4]);
        world.insert_resource(plan(mode));
        world.insert_resource(Viewer::default());
        let light = world.spawn((ShadowLight, cascades, visible)).id();
        world.run_system_once(trim_casters).unwrap();
        let visible = world.get::<CascadesVisibleEntities>(light).unwrap();
        let maps = [0, 1, 2, 3].map(|i| visible.entities[&view][i].entities.contains(&caster));
        world.despawn(light);
        maps
    }

    const NEAR: [bool; 4] = [true, false, false, false];
    const FAR: [bool; 4] = [false, true, true, true];

    /// A building of the map stands still (`0x7bc925`), and its props go by their own bones.
    #[test]
    fn a_placed_building_casts_in_the_far_maps() {
        let mut world = World::new();
        let wall = batch(&mut world, ModelKind::Wmo, false, 0.0, true);
        let flag = batch(&mut world, ModelKind::Doodad, true, 1.0, false);
        let crate_ = batch(&mut world, ModelKind::Doodad, false, 1.0, false);
        for mode in [3, 4] {
            assert_eq!(outdoor_maps(&mut world, mode, wall), FAR);
            assert_eq!(outdoor_maps(&mut world, mode, flag), NEAR);
            assert_eq!(outdoor_maps(&mut world, mode, crate_), FAR);
        }
        assert_eq!(outdoor_maps(&mut world, 5, wall), [true; 4]);
    }

    /// A ship's hull casts in the near map alone (`0x7bc8ec`), and at mode 5 in every one.
    #[test]
    fn a_moved_ship_casts_in_the_near_map_alone() {
        let mut world = World::new();
        let hull = batch(&mut world, ModelKind::GameObject, false, 0.0, true);
        let ship = object(&mut world, 60.0, &[hull]);
        world.entity_mut(ship).insert(MovedObject);
        for mode in [3, 4] {
            assert_eq!(outdoor_maps(&mut world, mode, hull), NEAR);
        }
        assert_eq!(outdoor_maps(&mut world, 5, hull), [true; 4]);
    }

    /// A ship's props go with it, with or without a moving bone and past 25 yd too
    /// (`0x7bc90c`-`0x7bc920`).
    #[test]
    fn a_moved_ships_props_cast_with_its_hull() {
        let mut world = World::new();
        let barrel = batch(&mut world, ModelKind::Doodad, false, 1.0, false);
        let sail = batch(&mut world, ModelKind::Doodad, true, 30.0, false);
        let ship = object(&mut world, 60.0, &[barrel, sail]);
        world.entity_mut(ship).insert(MovedObject);
        assert_eq!(outdoor_maps(&mut world, 4, barrel), NEAR);
        assert_eq!(outdoor_maps(&mut world, 4, sail), NEAR);
    }

    /// A building an object shows and never moved is one of the map's, its props too.
    #[test]
    fn an_unmoved_building_object_casts_in_the_far_maps() {
        let mut world = World::new();
        let wall = batch(&mut world, ModelKind::GameObject, false, 0.0, true);
        let flag = batch(&mut world, ModelKind::Doodad, true, 1.0, false);
        let crate_ = batch(&mut world, ModelKind::Doodad, false, 1.0, false);
        object(&mut world, 60.0, &[wall, flag, crate_]);
        assert_eq!(outdoor_maps(&mut world, 4, wall), FAR);
        assert_eq!(outdoor_maps(&mut world, 4, flag), NEAR);
        assert_eq!(outdoor_maps(&mut world, 4, crate_), FAR);
    }

    /// An M2 object is a map entity, by its bones and over each map's floor.
    #[test]
    fn an_m2_object_casts_by_its_bones_and_its_size() {
        let mut world = World::new();
        let chest = batch(&mut world, ModelKind::GameObject, false, 5.0, false);
        let mill = batch(&mut world, ModelKind::GameObject, true, 5.0, false);
        object(&mut world, 5.0, &[chest, mill]);
        let chest_maps = [false, true, true, false];
        assert_eq!(outdoor_maps(&mut world, 4, chest), chest_maps);
        assert_eq!(outdoor_maps(&mut world, 4, mill), NEAR);
    }

    /// A lift's M2 is a doodad (`0x711a10`): by its bones too, and under no floor.
    #[test]
    fn a_lift_casts_by_its_bones_whatever_its_size() {
        let mut world = World::new();
        let floor = batch(&mut world, ModelKind::GameObject, false, 5.0, false);
        let chain = batch(&mut world, ModelKind::GameObject, true, 5.0, false);
        let lift = object(&mut world, 5.0, &[floor, chain]);
        world.entity_mut(lift).insert(MovedObject);
        assert_eq!(outdoor_maps(&mut world, 4, floor), FAR);
        assert_eq!(outdoor_maps(&mut world, 4, chain), NEAR);
    }

    /// A ship's inner rooms are in no map (`0x7bca0b`), as a placed building's are.
    #[test]
    fn a_ships_inner_rooms_cast_in_no_map() {
        let mut world = World::new();
        let room = benilla_formats::RenderSubmesh {
            wmo_batch: Some(benilla_formats::WmoBatchClass::Int),
            interior: true,
            ..Default::default()
        };
        let cabin = batch(&mut world, ModelKind::GameObject, false, 0.0, true);
        world
            .entity_mut(cabin)
            .insert(PickMesh(std::sync::Arc::new(room)));
        let ship = object(&mut world, 60.0, &[cabin]);
        world.entity_mut(ship).insert(MovedObject);
        assert_eq!(outdoor_maps(&mut world, 4, cabin), [false; 4]);
        assert_eq!(outdoor_maps(&mut world, 5, cabin), [false; 4]);
    }

    /// An object indoors is in no outdoor map; a lift there still is, as a doodad (`0x7bcf20`).
    #[test]
    fn a_lift_indoors_still_casts_outdoors() {
        let mut world = World::new();
        let chest = batch(&mut world, ModelKind::GameObject, false, 5.0, false);
        let floor = batch(&mut world, ModelKind::GameObject, false, 5.0, false);
        let indoors = object(&mut world, 5.0, &[chest]);
        let lift = object(&mut world, 5.0, &[floor]);
        for e in [indoors, lift] {
            let anchor = InteriorAnchor::for_test(Standing::Indoors);
            world.entity_mut(e).insert(anchor);
        }
        world.entity_mut(lift).insert(MovedObject);
        assert_eq!(outdoor_maps(&mut world, 4, chest), [false; 4]);
        assert_eq!(outdoor_maps(&mut world, 4, floor), FAR);
    }

    /// The old model of a rebuilt building outlives its object's visual on an entity of its own,
    /// which is no object: it goes by the mark it was given.
    #[test]
    fn a_replaced_building_casts_by_its_own_mark() {
        let mut world = World::new();
        let wall = batch(&mut world, ModelKind::GameObject, false, 0.0, true);
        let ghost = world.spawn_empty().add_child(wall).id();
        assert_eq!(outdoor_maps(&mut world, 4, wall), FAR, "it stands");
        world.entity_mut(ghost).insert(MovedObject);
        assert_eq!(outdoor_maps(&mut world, 4, wall), NEAR, "it sinks");
    }

    /// The part of an object that stands on a ship's deck goes by that object, not by the ship.
    #[test]
    fn an_object_on_a_ship_is_not_the_ships() {
        let mut world = World::new();
        let lid = batch(&mut world, ModelKind::GameObject, false, 5.0, false);
        let chest = object(&mut world, 5.0, &[lid]);
        let ship = object(&mut world, 60.0, &[chest]);
        world.entity_mut(ship).insert(MovedObject);
        let maps = [false, true, true, false];
        assert_eq!(
            outdoor_maps(&mut world, 4, lid),
            maps,
            "under its own floor"
        );
    }

    /// A card is a world root, and casts with the model it follows.
    #[test]
    fn a_card_casts_with_the_model_it_follows() {
        let mut world = World::new();
        let anchor = world.spawn_empty().id();
        let ship = object(&mut world, 60.0, &[anchor]);
        world.entity_mut(ship).insert(MovedObject);
        let card = batch(&mut world, ModelKind::Doodad, false, 1.0, false);
        let kind = benilla_formats::BillboardKind::Spherical;
        world
            .entity_mut(card)
            .insert(BillboardCard::frame_following(kind, Vec3::ZERO, anchor));
        assert_eq!(outdoor_maps(&mut world, 4, card), NEAR);
    }

    /// The scene's view fills in the places of Bevy's passes, as the client runs them.
    fn fill_views(app: &mut App) {
        app.init_asset::<benilla_assets::WmoModel>()
            .init_resource::<crate::wmo_portal::CameraInteriorClaim>();
        crate::scene_draw::plugin(app);
        crate::scene_draw::drop_bevy_passes(app);
        crate::rig_anim::place_plugin(app);
    }

    /// The draw's light prepare unwraps a shadow light's cascades and frusta for every active
    /// view: a world camera switched on after the light passes finds its maps there, and the
    /// caster under the viewer in its dynamic map.
    #[test]
    fn a_world_camera_switched_on_after_the_light_passes_has_its_maps() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::transform::TransformPlugin,
            bevy::camera::visibility::VisibilityPlugin,
            bevy::light::LightPlugin,
        ))
        .init_asset::<Mesh>()
        .insert_resource(ExtShadowQuality(5))
        .insert_resource(crate::lighting::WowLighting {
            sun_dir: Vec3::new(0.3, -0.8, 0.2).normalize(),
            ..default()
        })
        .insert_resource(Viewer {
            at: Some(Vec3::ZERO),
            ..default()
        })
        .insert_resource(SwitchOn(false))
        .add_systems(
            PostUpdate,
            switch_on_late.after(SimulationLightSystems::CheckLightVisibility),
        );
        plugin(&mut app);
        fill_views(&mut app);
        let cam = app
            .world_mut()
            .spawn((
                WorldCamera,
                Camera3d::default(),
                Camera {
                    is_active: false,
                    ..default()
                },
                Transform::from_xyz(0.0, 2.0, 8.0),
            ))
            .id();
        let caster = app
            .world_mut()
            .spawn((
                Mesh3d(Handle::default()),
                Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5)),
                Transform::default(),
                Visibility::Visible,
            ))
            .id();
        // The light comes up behind the glue screens, the world camera off.
        app.update();
        app.update();
        app.world_mut().resource_mut::<SwitchOn>().0 = true;
        app.update();

        let world = app.world_mut();
        assert!(world.get::<Camera>(cam).unwrap().is_active);
        let mut lights = world.query_filtered::<(
            &Cascades,
            &CascadesFrusta,
            &CascadesVisibleEntities,
        ), (With<ShadowLight>, Without<IndoorMap>)>();
        let (cascades, frusta, visible) = lights.single(world).expect("one outdoor light");
        let maps = cascades.cascades.get(&cam).expect("the camera's cascades");
        assert_eq!(maps.len(), cascade_count(5));
        assert_eq!(frusta.frusta.get(&cam).map(Vec::len), Some(maps.len()));
        let dyn_map = &visible.entities.get(&cam).expect("the camera's casters")[0];
        assert!(dyn_map.entities.contains(&caster), "{:?}", dyn_map.entities);
    }

    /// Switches every booth camera on after Bevy's light passes, as the UI render's gate does.
    fn switch_booths_on_late(
        on: Res<SwitchOn>,
        mut cams: Query<&mut Camera, Without<WorldCamera>>,
    ) {
        for mut cam in &mut cams {
            cam.is_active = on.0;
        }
    }

    /// The draw's light prepare unwraps a shadow light's cascades and frusta for every active
    /// view: a booth camera switched on after the light passes finds an empty entry in each map.
    #[test]
    fn a_booth_camera_switched_on_after_the_light_passes_has_empty_maps() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::transform::TransformPlugin,
            bevy::camera::visibility::VisibilityPlugin,
            bevy::light::LightPlugin,
        ))
        .init_asset::<Mesh>()
        .insert_resource(ExtShadowQuality(5))
        .insert_resource(crate::lighting::WowLighting {
            sun_dir: Vec3::new(0.3, -0.8, 0.2).normalize(),
            ..default()
        })
        .insert_resource(Viewer {
            at: Some(Vec3::ZERO),
            ..default()
        })
        .insert_resource(SwitchOn(false))
        .add_systems(
            PostUpdate,
            switch_booths_on_late.after(SimulationLightSystems::CheckLightVisibility),
        );
        plugin(&mut app);
        let booth = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                Camera {
                    is_active: false,
                    ..default()
                },
                Transform::from_xyz(4.0, 2.0, 8.0),
            ))
            .id();
        app.update();
        app.update();
        app.world_mut().resource_mut::<SwitchOn>().0 = true;
        app.update();

        let world = app.world_mut();
        assert!(world.get::<Camera>(booth).unwrap().is_active);
        let mut lights = world.query_filtered::<(
            &Cascades,
            &CascadesFrusta,
            &CascadesVisibleEntities,
        ), (With<ShadowLight>, Without<IndoorMap>)>();
        let (cascades, frusta, visible) = lights.single(world).expect("one outdoor light");
        assert_eq!(cascades.cascades.get(&booth).map(Vec::len), Some(0));
        assert_eq!(frusta.frusta.get(&booth).map(Vec::len), Some(0));
        assert_eq!(visible.entities.get(&booth).map(Vec::len), Some(0));
    }

    /// At modes 3 and 4 a unit's skinned part, which carries no `Aabb` and which Bevy admits to
    /// every cascade, casts into the dynamic map alone: a band it reached would hold the body
    /// where it stood when the band drew, a second shadow trailing the moving one.
    #[test]
    fn a_skinned_unit_part_stays_out_of_the_held_bands() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::transform::TransformPlugin,
            bevy::camera::visibility::VisibilityPlugin,
            bevy::light::LightPlugin,
        ))
        .init_asset::<Mesh>()
        .insert_resource(ExtShadowQuality(4))
        .insert_resource(crate::lighting::WowLighting {
            sun_dir: Vec3::new(0.3, -0.8, 0.2).normalize(),
            ..default()
        })
        .insert_resource(Viewer {
            at: Some(Vec3::ZERO),
            ..default()
        });
        plugin(&mut app);
        fill_views(&mut app);
        let cam = app
            .world_mut()
            .spawn((
                WorldCamera,
                Camera3d::default(),
                Transform::from_xyz(0.0, 2.0, 8.0),
            ))
            .id();
        let unit = app
            .world_mut()
            .spawn((
                WorldUnit {
                    wades: true,
                    character_light: true,
                    scale: 1.0,
                    height: 2.0,
                    bound: Some(Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0))),
                    link: None,
                    head_links: false,
                },
                Transform::default(),
                Visibility::Visible,
            ))
            .id();
        let part = app
            .world_mut()
            .spawn((
                Mesh3d(Handle::default()),
                bevy::camera::visibility::NoFrustumCulling,
                Transform::default(),
                Visibility::Visible,
                ChildOf(unit),
            ))
            .id();
        app.update();
        app.update();
        // Past band 0's update distance: band 0 redraws this frame.
        app.world_mut().resource_mut::<Viewer>().at = Some(Vec3::X * 3.0);
        app.update();

        let world = app.world_mut();
        assert!(world.resource::<ShadowPlan>().draws(1), "band 0 draws");
        let mut lights = world
            .query_filtered::<&CascadesVisibleEntities, (With<ShadowLight>, Without<IndoorMap>)>();
        let visible = lights.single(world).expect("one outdoor light");
        let maps = visible.entities.get(&cam).expect("the camera's casters");
        assert_eq!(maps.len(), cascade_count(4));
        assert!(maps[0].entities.contains(&part), "{:?}", maps[0].entities);
        for band in &maps[1..] {
            assert!(!band.entities.contains(&part), "{:?}", band.entities);
        }
    }

    /// The caster passes over whole parts at mode 4: which maps hold a placed model that moves, one
    /// that stands, a unit outdoors and one indoors.
    #[test]
    fn each_caster_reaches_its_own_maps() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::transform::TransformPlugin,
            bevy::camera::visibility::VisibilityPlugin,
            bevy::light::LightPlugin,
        ))
        .init_asset::<Mesh>()
        .insert_resource(ExtShadowQuality(4))
        .insert_resource(crate::lighting::WowLighting {
            sun_dir: Vec3::new(0.3, -0.8, 0.2).normalize(),
            ..default()
        })
        .insert_resource(Viewer {
            at: Some(Vec3::ZERO),
            ..default()
        });
        plugin(&mut app);
        fill_views(&mut app);
        let world = app.world_mut();
        world.spawn((
            WorldCamera,
            Camera3d::default(),
            Transform::from_xyz(0.0, 2.0, 8.0),
        ));
        let mesh = |world: &mut World, kind, moves, at: Vec3| {
            let mut sub = benilla_formats::RenderSubmesh::default();
            sub.shadow.moves = moves;
            sub.shadow.radius = 1.0;
            world
                .spawn((
                    Mesh3d(Handle::default()),
                    Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5)),
                    ModelPart {
                        kind,
                        blend: ModelBlend::Opaque,
                    },
                    PickMesh(std::sync::Arc::new(sub)),
                    Transform::from_translation(at),
                    Visibility::Visible,
                ))
                .id()
        };
        let banner = mesh(world, ModelKind::Doodad, true, Vec3::ZERO);
        let crate_ = mesh(world, ModelKind::Doodad, false, Vec3::ZERO);
        let mut body = |standing, y: f32| {
            let part = mesh(world, ModelKind::Creature, true, Vec3::ZERO);
            let unit = world
                .spawn((
                    WorldUnit {
                        wades: true,
                        character_light: true,
                        scale: 1.0,
                        height: 2.0,
                        bound: Some(Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0))),
                        link: None,
                        head_links: false,
                    },
                    InteriorAnchor::for_test(standing),
                    Transform::from_xyz(0.0, y, 0.0),
                    Visibility::Visible,
                ))
                .id();
            world.entity_mut(part).insert(ChildOf(unit));
            part
        };
        let outside = body(Standing::Outdoors, 0.0);
        let door = body(Standing::Doorway, 0.0);
        let inside = body(Standing::Indoors, 0.0);
        let upstairs = body(Standing::Indoors, 4.5);
        app.update();
        app.update();
        // Past band 0's update distance: band 0 redraws this frame.
        app.world_mut().resource_mut::<Viewer>().at = Some(Vec3::X * 3.0);
        app.update();

        let world = app.world_mut();
        let maps_of = |indoor: bool, world: &mut World| -> Vec<Vec<Entity>> {
            world
                .query_filtered::<(&CascadesVisibleEntities, Has<IndoorMap>), With<ShadowLight>>()
                .iter(world)
                .find(|(_, i)| *i == indoor)
                .and_then(|(v, _)| v.entities.values().next())
                .expect("the camera's casters")
                .iter()
                .map(|m| m.entities.to_vec())
                .collect()
        };
        let sorted = |mut v: Vec<Entity>| {
            v.sort();
            v
        };
        let out = maps_of(false, world);
        assert_eq!(sorted(out[0].clone()), sorted(vec![banner, outside, door]));
        assert_eq!(out[1], [crate_], "band 0, redrawn");
        let indoors = maps_of(true, world);
        assert_eq!(indoors.len(), 1);
        assert_eq!(sorted(indoors[0].clone()), sorted(vec![door, inside]));
        assert!(!indoors[0].contains(&upstairs));
    }

    #[derive(Resource)]
    struct Booth(Entity);

    fn drop_booth(booth: Res<Booth>, mut commands: Commands) {
        commands.entity(booth.0).despawn();
    }

    /// A booth's camera despawned after the light passes leaves no key in the light's maps, which
    /// would stop the render's light extract ahead of the world camera's.
    #[test]
    fn a_view_despawned_after_the_light_passes_leaves_the_light_maps() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::transform::TransformPlugin,
            bevy::camera::visibility::VisibilityPlugin,
            bevy::light::LightPlugin,
        ))
        .init_asset::<Mesh>()
        .insert_resource(ExtShadowQuality(5))
        .insert_resource(crate::lighting::WowLighting {
            sun_dir: Vec3::new(0.3, -0.8, 0.2).normalize(),
            ..default()
        })
        .insert_resource(Viewer {
            at: Some(Vec3::ZERO),
            ..default()
        });
        plugin(&mut app);
        fill_views(&mut app);
        let world_cam = app
            .world_mut()
            .spawn((
                WorldCamera,
                Camera3d::default(),
                Transform::from_xyz(0.0, 2.0, 8.0),
            ))
            .id();
        app.update();
        let booth = app
            .world_mut()
            .spawn((Camera3d::default(), Transform::from_xyz(4.0, 2.0, 8.0)))
            .id();
        app.insert_resource(Booth(booth)).add_systems(
            PostUpdate,
            drop_booth.after(SimulationLightSystems::CheckLightVisibility),
        );
        app.update();

        let world = app.world_mut();
        assert!(world.get_entity(booth).is_err());
        let mut lights = world.query_filtered::<(
            &Cascades,
            &CascadesFrusta,
            &CascadesVisibleEntities,
        ), (With<ShadowLight>, Without<IndoorMap>)>();
        let (cascades, frusta, visible) = lights.single(world).expect("one outdoor light");
        assert!(!cascades.cascades.contains_key(&booth));
        assert!(!frusta.frusta.contains_key(&booth));
        assert!(!visible.entities.contains_key(&booth));
        assert!(cascades.cascades.contains_key(&world_cam));
    }

    #[test]
    fn the_empty_frustum_admits_nothing() {
        let f = empty_frustum();
        let aabb = Aabb::from_min_max(Vec3::splat(-1e4), Vec3::splat(1e4));
        assert!(!f.intersects_obb(&aabb, &bevy::math::Affine3A::IDENTITY, false, true));
    }

    #[test]
    fn the_dynamic_map_centre_rounds_to_a_texel_of_a_yard() {
        let at = wow_to_bevy([10.0004, -3.0006, 2.5]);
        let c = bevy_to_wow(dyn_center(at, 1024));
        assert_eq!(c[2], 2.5);
        assert!((c[0] * 1024.0 - (c[0] * 1024.0).round()).abs() < 1e-3);
        assert!((c[0] - 10.0004).abs() <= 0.5 / 1024.0 + 1e-6);
    }

    #[test]
    fn the_modes_load_three_program_groups() {
        assert_eq!(
            (0..=5).map(shadow_value).collect::<Vec<_>>(),
            [0, 1, 1, 2, 2, 3]
        );
    }

    /// The programs of one `.bls`: a 12-byte head, then a 12-byte record, a size and padded code.
    fn bls_programs(bytes: &[u8]) -> Vec<&[u8]> {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let mut at = 12;
        (0..word(8))
            .map(|_| {
                let size = word(at + 12);
                let code = &bytes[at + 16..at + 16 + size];
                at += 16 + size.next_multiple_of(4);
                code
            })
            .collect()
    }

    /// Per sampler, how many texture reads one ps_3_0 program holds.
    fn sampler_reads(code: &[u8]) -> [u32; 16] {
        let words: Vec<u32> = code
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| u32::from_le_bytes(*w))
            .collect();
        let mut reads = [0; 16];
        let mut at = 1;
        while let Some(&token) = words.get(at) {
            match token & 0xffff {
                0xffff => break,
                0xfffe => at += 1 + (token >> 16 & 0x7fff) as usize,
                op => {
                    let args = (token >> 24 & 0xf) as usize;
                    // D3DSIO_TEX and D3DSIO_TEXLDL close on the sampler register.
                    if op == 0x42 || op == 0x5f {
                        reads[(words[at + args] & 0x7ff) as usize] += 1;
                    }
                    at += 1 + args;
                }
            }
        }
        reads
    }

    /// The map taps of `0x79e5c0`'s and `0x81f1d0`'s programs per value: wow_shadow.wgsl's arms.
    #[test]
    fn the_receive_arms_are_the_programs_each_value_loads() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::Chain::open(&data).expect("open the patch chain");
        let mut read = |name: &str| {
            chain
                .read_file(&format!(r"Shaders\Pixel\ps_3_0\{name}.bls"))
                .expect("a program file")
        };
        let terrain3 = read("Terrain3_pcf");
        let terrain3 = bls_programs(&terrain3);
        assert_eq!(terrain3.len(), 96);
        for (group, maps) in [[5, 0, 0, 0], [5, 5, 5, 5], [9, 5, 5, 5]]
            .iter()
            .enumerate()
        {
            for layer_pair in 0..8 {
                let reads = sampler_reads(terrain3[8 * group + layer_pair]);
                assert_eq!(reads[5..9], *maps, "group {group} program {layer_pair}");
            }
            assert_eq!(sampler_reads(terrain3[8 * group])[1] > 0, group == 0);
        }
        let terrain2 = read("Terrain2_pcf");
        let terrain2 = bls_programs(&terrain2);
        assert_eq!(terrain2.len(), 32);
        assert_eq!(sampler_reads(terrain2[0])[5..9], [5, 0, 0, 0]);
        let model = read("Combiners_Opaque");
        let model = bls_programs(&model);
        for (value, maps) in [(1, [14, 0, 0, 0]), (2, [14, 5, 5, 5]), (3, [10, 5, 5, 5])] {
            assert_eq!(sampler_reads(model[4 + value])[4..8], maps, "value {value}");
        }
    }
}
