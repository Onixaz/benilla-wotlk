//! The water splash. The reference's per-frame water decision compares `surface − feet` against
//! `0.4·collisionHeight` and plays a positioned unit sound on a crossing in either direction,
//! waist-deep and before swimming starts at `0.75·h`, in magma and slime as in water. Wading below
//! the line makes only the footstep splashes.
//!
//! The reference picks Small, Medium or Large through the unit's sound emitter
//! (unit `+0xb18`), whose selector is untraced; the Medium kit plays for everyone here.

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;

use benilla_assets::coords::bevy_to_wow;

use crate::entities::CollisionHeight;
use crate::net::NetEntity;
use benilla_assets::WorldAssets;
use benilla_world::schedule::WorldStage;
use benilla_world::world_point::{Subject, WorldPoint};

use super::kit::{play_kit_ext, source_kit_playing, KitRef, PlayExtras, SoundCategory, SoundKits};
use super::{AudioListener, SoundConfig, SoundOutput};

/// SoundEntries 1096 `CharacterSplashSoundMedium`.
const SPLASH_KIT: u32 = 1096;

/// The splash line as a fraction of the unit's collision height, on depth below the surface from
/// the feet.
const SPLASH_DEPTH_FRAC: f32 = 0.4;

/// What [`water_splashes`] reads per unit; `WorldPoint` looks up the unit's room by entity.
type SplashQuery = (Entity, &'static Transform, Option<&'static CollisionHeight>);

/// Only units whose depth can have changed: depth is a function of pose and collision height,
/// so an unmoved unit cannot cross the line. A first frame counts as changed, so arming happens.
type SplashGate = Or<(Changed<Transform>, Changed<CollisionHeight>)>;

/// Whether a unit `h` tall with its feet at `wow` is past its splash line, in a liquid of any kind.
fn past_splash_line(world: &WorldPoint, unit: Entity, wow: [f32; 3], h: f32) -> bool {
    world
        .liquid_at(Subject::Unit(unit), wow)
        .is_some_and(|hit| hit.surface_z - wow[2] > SPLASH_DEPTH_FRAC * h)
}

/// Play the water splash on a unit's `0.4·h` depth-line crossing, in either direction.
fn water_splashes(
    units: Query<SplashQuery, (With<NetEntity>, SplashGate)>,
    world: WorldPoint,
    mut wet: Local<EntityHashMap<bool>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for (entity, transform, collision) in &units {
        let wow = bevy_to_wow(transform.translation);
        // `None` only before the stamp runs; the constructor default covers it, as in the
        // reference.
        let h = collision.copied().unwrap_or_default().0;
        // By the unit's room claim, so a lake overhead does not splash a unit dry beneath it.
        let submerged = past_splash_line(&world, entity, wow, h);
        let was = wet.insert(entity, submerged);
        // Any crossing splashes; a first-seen unit arms silently. A crossing while the unit's last
        // splash still sounds is dropped, so a jump's quick double crossing splashes once, as in
        // the reference. The reference routes the splash through the unit's emitter
        // (unit `+0xb18`); a busy emitter suppressing it is benilla's model of that.
        if was.is_some_and(|w| w != submerged) && !source_kit_playing(&out, entity, SPLASH_KIT) {
            if let Err(e) = play_kit_ext(
                &mut kits,
                &assets,
                &mut out,
                &config,
                listener,
                KitRef::Id(SPLASH_KIT),
                Some(transform.translation),
                SoundCategory::Sfx,
                PlayExtras {
                    source: Some(entity),
                    ..default()
                },
            ) {
                warn!("water splash: {e:#}");
            }
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(
        PostUpdate,
        water_splashes
            .in_set(super::SoundPlays)
            .in_set(WorldStage::Present),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::LiquidKind::*;
    use bevy::ecs::system::RunSystemOnce;

    /// The splash line is the same in every kind of liquid.
    #[test]
    fn magma_and_slime_have_a_splash_line_as_water_has() {
        for kind in [Still, Ocean, Slime, Magma] {
            for (depth, past) in [(0.7, false), (0.9, true)] {
                let mut world = World::new();
                benilla_world::world_point::init_world_point_resources(&mut world);
                benilla_world::liquid::lay_square_for_tests(&mut world, kind, depth);
                let unit = world.spawn_empty().id();
                let got = world
                    .run_system_once(move |point: WorldPoint| {
                        past_splash_line(&point, unit, [0.0; 3], 2.0)
                    })
                    .unwrap();
                assert_eq!(got, past, "{kind:?} {depth} yd");
            }
        }
    }

    /// A unit that comes down into a liquid of any kind splashes, through the system.
    #[test]
    fn a_unit_splashes_into_every_kind_of_liquid() {
        let data = benilla_formats::wow_data_or_skip!();
        for kind in [Still, Slime, Magma] {
            let mut world = World::new();
            benilla_world::world_point::init_world_point_resources(&mut world);
            benilla_world::liquid::lay_square_for_tests(&mut world, kind, 1.0);
            let chain = benilla_formats::open_chain(&data).expect("open chain");
            super::super::deviceless_rig(&mut world, chain);
            let net = NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            };
            let unit = world.spawn((net, Transform::from_xyz(0.0, 3.0, 0.0))).id();
            let splashes = world.register_system(water_splashes);
            world.run_system(splashes).unwrap();
            assert!(!world.resource::<SoundKits>().opened(SPLASH_KIT), "over it");
            world.get_mut::<Transform>(unit).unwrap().translation.y = 0.0;
            world.run_system(splashes).unwrap();
            assert!(world.resource::<SoundKits>().opened(SPLASH_KIT), "{kind:?}");
        }
    }
}
