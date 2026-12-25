//! Liquid: the animated surfaces (`surface`), where the liquid is and whether a subject or the
//! camera eye is in it (`query`, indexed by `spatial`), and the underwater drift cloud (`drift`).
//! The MCLQ parse and flat mesh are `benilla_formats::liquid`; the shading is `liquid.wgsl`.
//!
//! The reference has three liquid renderers, each with its own arm in the shader: ADT MCLQ, WMO
//! MLIQ water (exterior or interior by the group's `MOGP.flags & 0x48`, exterior whatever the group
//! for a type with `LiquidType.Flags & 0x200`: one texture stage, no depth ramp, alpha from a
//! per-vertex authored byte) and magma/slime.
//!
//! The ADT combiner is the asset `Shaders\Pixel\ocean0_s.bls` in `patch.MPQ`:
//! `rgb = primary·colorTex.rgb + detailTex.rgb + (secondary + 0.25)·detailTex.a`,
//! `alpha = colorTex.a`. `primary` is the lit vertex colour `clamp(ambient + N·L·sun)`; `detailTex`
//! is the animated `lake_a`/`ocean_h` frame, near-black RGB and a ripple alpha. `colorTex` is a
//! 64-row swatch, RGB between the zone's raw `Light.dbc` water rows (IntBand 16/17 river/lake,
//! 14/15 ocean) and alpha between its `LightParams` shallow and deep alphas, filled by the
//! reference as `row(i) = c0 + floor(i·(c1−c0)/64)`, so it never reaches the deep endpoint. The
//! ocean's last row alone is darkened by an HSV `V ×= 0.9` and forced opaque; about 80% of ocean
//! vertices sample it. The dirty flags clear every world frame, so colour and opacity track the
//! zone and the clock.
//!
//! One per-vertex depth `V` indexes colour and alpha alike: `min(byte/42, 1)` on river/lake,
//! `min(byte/255, 1)` on ocean, both tables built. The reference's `1.6·(i/63)^8` is no water
//! alpha: it fills the sky glare texture, whose one liquid binding sits in a branch that never
//! runs.

use bevy::pbr::MaterialPlugin;
use bevy::prelude::*;

use benilla_assets::materials::LiquidMaterial;
use benilla_assets::AssetSet;

mod drift;
mod query;
#[cfg(test)]
mod real_data;
mod spatial;
mod surface;

// The submodules are private: this list is everything the rest of the client may name.
pub use query::{
    camera_claim, describe_at, liquid_at, player_claim, surfaces_at, unit_claim, water_surface_at,
    EyeLiquid, FoamPatch, LiquidClaim, LiquidHit, LiquidSource, RoomPlacements, SubmergedEye,
    Underwater, WaterChunkInfo, WmoPool,
};
pub(crate) use spatial::{maintain_water_index, WaterIndex};
pub use surface::LiquidBounds;
pub(crate) use surface::{
    spawn_liquids, spawn_wmo_liquids, LiquidAssets, LiquidSoundSource, LiquidSurface,
};

/// Lay a still 20 yd square of `kind` round the WoW origin at height `z`, outdoors, in a world seeded
/// by [`crate::world_point::init_world_point_resources`].
pub fn lay_square_for_tests(
    world: &mut bevy::prelude::World,
    kind: benilla_formats::LiquidKind,
    z: f32,
) {
    use bevy::ecs::system::RunSystemOnce;
    let corners = [[-10.0, -10.0], [10.0, -10.0], [-10.0, 10.0], [10.0, 10.0]];
    world.spawn(WaterChunkInfo::new(
        LiquidSource::AdtChunk,
        kind,
        [2, 2],
        corners.map(|[x, y]| [x, y, z]).to_vec(),
        vec![true],
    ));
    world
        .run_system_once(maintain_water_index)
        .expect("the index is maintained");
}

/// Spawn a flat wet 10 yd square centred on raw WoW `wow` with `liquid_type`, an ADT-chunk
/// surface carrying the sound source the water sounds read: a headless rig's stand-in for a
/// streamed liquid surface, for dependent-crate tests.
pub fn spawn_test_liquid_sound(world: &mut World, wow: [f32; 3], liquid_type: u32) -> Entity {
    let half = 5.0;
    let [x, y, z] = wow;
    let positions = vec![
        [x - half, y - half, z],
        [x + half, y - half, z],
        [x - half, y + half, z],
        [x + half, y + half, z],
    ];
    let info = WaterChunkInfo::new(
        LiquidSource::AdtChunk,
        benilla_formats::LiquidKind::Still,
        [2, 2],
        positions,
        vec![true],
    );
    world
        .spawn((info, surface::LiquidSoundSource { liquid_type }))
        .id()
}

/// Spawn one liquid face at world corners `face`, a surface decals land on
/// ([`LiquidDecal`](crate::decal::LiquidDecal)), for dependent-crate tests.
pub fn spawn_test_liquid_face(world: &mut World, face: [Vec3; 3]) -> Entity {
    let shape = avian3d::prelude::Collider::trimesh(face.to_vec(), vec![[0, 1, 2]]);
    world
        .spawn((LiquidSurface, Transform::IDENTITY, shape))
        .id()
}

/// `WOW_FORCE_SUB=<frames>`: hold the camera-eye verdict submerged for the first `<frames>` frames,
/// then release it, so the wet-to-dry crossing lands on a known frame with no water or server.
fn forced_submersion_frames() -> u32 {
    std::env::var("WOW_FORCE_SUB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// The [`forced_submersion_frames`] override, run after the real probe so it overwrites the
/// verdict rather than racing it; logs the release frame.
fn force_submersion(mut underwater: ResMut<Underwater>, mut frame: Local<u32>) {
    let hold = forced_submersion_frames();
    *frame += 1;
    if *frame <= hold {
        underwater.0 = benilla_formats::Submersion::Water;
    } else if *frame == hold + 1 {
        info!(
            "WOW_FORCE_SUB: frame {} — eye verdict released to Dry",
            *frame
        );
    }
}

/// The set that writes [`Underwater`], the scene render's viewer liquid (`0x790920` at `0x79a888`):
/// the render's readers run after it, the world update's ahead of it on the last render's.
#[derive(bevy::ecs::schedule::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubmersionVerdict;

/// The liquid subsystem: the shared materials at startup, the submersion verdict and the drift
/// cloud each frame. The terrain streamer spawns the surfaces with their tile ([`spawn_liquids`]).
pub(crate) struct LiquidPlugin;

impl Plugin for LiquidPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(MaterialPlugin::<LiquidMaterial>::default())
            .init_resource::<Underwater>()
            .init_resource::<SubmergedEye>()
            .init_resource::<WaterIndex>()
            // PreUpdate: a surface streamed by last frame's commands is indexed before anyone asks.
            .add_systems(PreUpdate, maintain_water_index)
            .add_systems(Startup, surface::setup_liquid.after(AssetSet::Open))
            .add_systems(
                Update,
                (
                    // After the portal pass publishes this frame's `CameraInteriorClaim`, as the
                    // render reads the viewer's locate (`0x795d40` at `0x783381`).
                    query::detect_submersion
                        .after(crate::wmo_portal::WmoPvsSet)
                        .in_set(SubmersionVerdict),
                ),
            )
            .init_resource::<crate::occlusion::OcclusionQueries>()
            // The sort-table cull's ADT liquid layers (`0x7935a0`), after the frame's queries are
            // built, before the views' fill reads them.
            .add_systems(
                PostUpdate,
                surface::cull_liquid_surfaces
                    .in_set(crate::schedule::WorldWork::Scene)
                    .after(crate::schedule::SceneQueries)
                    // The camera's propagated frame, which the pose's hides come ahead of too.
                    .after(bevy::transform::TransformSystems::Propagate)
                    // The scene's draws (`0x821a20` at `0x79ac13`) come after its culls.
                    .before(crate::billboard::BillboardPlace)
                    .before(surface::hide_liquid_surfaces)
                    .before(crate::scene_draw::ViewFill),
            )
            // The `WOW_NO_LIQUID` override: after both per-frame `Visibility` owners of a surface
            // (the liquid cull, the model-visibility authority) and before the views' fill reads it.
            .add_systems(
                PostUpdate,
                surface::hide_liquid_surfaces
                    // A dev override after the scene render's cull (`0x79a790` at `0x79aa56`).
                    .in_set(crate::schedule::WorldWork::Scene)
                    .after(bevy::transform::TransformSystems::Propagate)
                    .before(crate::billboard::BillboardPlace)
                    .before(crate::scene_draw::ViewFill)
                    .run_if(|| std::env::var_os("WOW_NO_LIQUID").is_some()),
            );
        // Added only when `WOW_FORCE_SUB` names a hold: an ordinary run carries no system for it.
        if forced_submersion_frames() > 0 {
            app.add_systems(
                Update,
                force_submersion
                    .after(query::detect_submersion)
                    .in_set(SubmersionVerdict),
            );
        }
        drift::register(app);
    }
}
