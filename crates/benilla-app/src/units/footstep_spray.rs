//! A footstep's spray on dry ground and its splash in shallow water, the tail of the footfall
//! handler (`0x723ba3`-`0x723e2c`) past the gates [`crate::units::footfall`] holds.
//!
//! - Gates of its own: 25 yd from the camera's eye, no backward movement, the unit's model row
//!   (`CreatureModelData.Flags & 1`) and the `showfootprintparticles` CVar.
//! - In a liquid it is the splash or nothing, never the ground's spray ([`footing`]).
//! - Out of one it is the effect that the `TerrainType` under the unit names for its gait. In
//!   stock data only Snow names any.
//!
//! Both are one-pass effects in the stepping unit's effect list, of its size and facing, and stay
//! where they were placed. They have no sound: `$FSD` plays the step's.

use bevy::prelude::*;

use benilla_formats::SpellVisualCatalog;
use benilla_world::schedule::WorldStage;
use benilla_world::world_point::{Subject, WorldPoint};

use crate::sound::footsteps::Footsteps;
use crate::units::creature_anim::{
    footfall_side, move_flags, walks, AnimSoundEvent, MovementState, SpellVisuals,
    DEFAULT_WALK_SPEED,
};
use crate::units::entities::dest_fx::GroundBurst;
use crate::units::entities::effect_size::EffectSizes;
use crate::units::entities::{CollisionHeight, Creatures};
use crate::units::footfall::{FootfallSwitches, Footfalls};
use crate::units::unit_liquid::{UnitLiquid, UnitLiquids};
use benilla_session::net::{NetEntity, ObjectStore, UnitSpeeds};

/// The two splashes, in the order `0x6f7520` puts their rows at `0xca050c` (names from `0xada764`).
const SPLASHES: [&str; 2] = [
    "HARDCODED Footstep Water Run Spray",
    "HARDCODED Footstep Water Walk Spray",
];

/// The splash of a step. The names read the wrong way round, and so does 12340: its pick
/// (`0x723cc2`-`0x723cce`) is index 0, "Run", for a unit that walks (`0x716fa0`) and index 1,
/// "Walk", for one that runs. Do not swap them.
fn splash(visuals: &SpellVisualCatalog, walking: bool) -> Option<(u32, &str)> {
    visuals.hardcoded_effect(SPLASHES[usize::from(!walking)])
}

/// A splash is for water up to this fraction of the unit's collision height (`0x9e2ec4`).
const SPLASH_DEPTH_FRAC: f32 = 0.5;

/// What a step finds under it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Footing {
    /// No liquid: the ground's spray.
    Dry,
    /// Water this deep over the unit's origin: a splash.
    Shallow(f32),
    /// A liquid with neither.
    Neither,
}

/// The footing in the `liquid` a unit `z` high up and `height` tall stands in. A liquid that counts
/// without the splash flag gives nothing, the ground's spray neither (`0x723c24`).
fn footing(liquid: Option<UnitLiquid>, z: f32, height: f32) -> Footing {
    let Some(liquid) = liquid else {
        return Footing::Dry;
    };
    let depth = liquid.surface - z;
    if liquid.splashes && depth < SPLASH_DEPTH_FRAC * height {
        Footing::Shallow(depth)
    } else {
        Footing::Neither
    }
}

/// The stepping unit's reads.
type Stepping = (
    &'static NetEntity,
    &'static GlobalTransform,
    Option<&'static ObjectStore>,
    Option<&'static MovementState>,
    Option<&'static UnitSpeeds>,
    Option<&'static CollisionHeight>,
);

/// Place each step's spray or splash.
fn spray_footsteps(
    mut events: MessageReader<AnimSoundEvent>,
    steps: Footfalls,
    switches: Res<FootfallSwitches>,
    units: Query<Stepping>,
    creatures: Option<Res<Creatures>>,
    visuals: Option<Res<SpellVisuals>>,
    footsteps: Option<Res<Footsteps>>,
    sizes: EffectSizes,
    liquids: UnitLiquids,
    world: WorldPoint,
    mut bursts: MessageWriter<GroundBurst>,
) {
    let (Some(creatures), Some(visuals), Some(footsteps)) = (creatures, visuals, footsteps) else {
        events.clear();
        return;
    };
    for ev in events.read() {
        if footfall_side(&ev.ident).is_none() {
            continue;
        }
        let unit = steps.unit_of(ev.entity);
        let Ok((net, at, store, movement, speeds, height)) = units.get(unit) else {
            continue;
        };
        let foot = ev.pos.unwrap_or_else(|| at.translation());
        if !steps.passes(unit, foot)
            || !steps.near(foot)
            || movement.is_some_and(|m| m.flags.intersects(move_flags::BACKWARD))
            || net.display_id.is_some_and(|d| !creatures.may_spray(d))
            || !switches.sprays
        {
            continue;
        }
        // The animation's own gait, so a step that turns in place walks.
        let walking = walks(
            movement.map_or(0.0, |m| m.speed),
            speeds.map_or(DEFAULT_WALK_SPEED, |s| s.0.walk),
        );
        let footing = footing(
            liquids.of(&world, unit),
            at.translation().y,
            height.copied().unwrap_or_default().0,
        );
        let visuals = &visuals.0;
        let (effect, pos) = match footing {
            Footing::Neither => continue,
            Footing::Shallow(depth) => {
                // The foot raised by the unit's depth (`0x723c63`), not the surface.
                let pos = foot + Vec3::Y * depth;
                (splash(visuals, walking), pos)
            }
            Footing::Dry => {
                let id = world
                    .terrain_type(&footsteps.0, Subject::Unit(unit), at)
                    .and_then(|t| footsteps.0.terrain_spray(t, walking));
                (id.and_then(|id| Some((id, visuals.effect_path(id)?))), foot)
            }
        };
        let Some((id, path)) = effect else {
            continue;
        };
        let size = sizes.of(Some(net), store, at);
        let yaw = at.rotation().to_euler(EulerRot::YXZ).0;
        bursts.write(GroundBurst {
            path: path.to_string(),
            pos,
            attach: None,
            scale: visuals.effect_scale(id).map_or(size, |s| s.planted(size)),
            turn: Quat::from_rotation_y(yaw),
            owner: Some((unit, 0)),
            spell_id: 0,
            kit_id: 0,
            looping: false,
            ride: None,
            voice: None,
        });
    }
}

/// Whether a step was taken since this last asked. It reads with a reader of its own, so the steps
/// are all still unread for [`spray_footsteps`], one written after it in the last frame too.
fn step_taken(mut events: MessageReader<AnimSoundEvent>) -> bool {
    events
        .read()
        .filter(|ev| footfall_side(&ev.ident).is_some())
        .count()
        > 0
}

/// The sprays, on the frames with a step alone.
fn sprays() -> bevy::ecs::schedule::ScheduleConfigs<bevy::ecs::system::ScheduleSystem> {
    spray_footsteps.run_if(step_taken)
}

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(
        PostUpdate,
        sprays()
            // Off the keys' bones once animation and transforms settle, as the prints are: one
            // handler (`0x723a50`) does both, called from the scene's key walk (`0x81c9c0` at
            // `0x79ac08`).
            .in_set(WorldStage::Present)
            // Ahead of the emitters' pump that moves its own sounds.
            .before(crate::sound::EmitterPump),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::entities::NoLiquidFlags;
    use benilla_formats::{CreatureCatalog, EffectScale, FootstepCatalog, LiquidKind};
    use bevy::ecs::message::Messages;
    use bevy::ecs::system::RunSystemOnce;
    use std::collections::HashMap;

    /// A liquid splashes below half the unit's height; deeper, or without the splash flag, it gives
    /// nothing, not the ground's spray either.
    #[test]
    fn a_liquid_gives_a_splash_or_nothing() {
        let at = |depth: f32, splashes| {
            let surface = 10.0 + depth;
            let liquid = UnitLiquid {
                surface,
                splashes,
                foams: false,
            };
            footing(Some(liquid), 10.0, 2.0)
        };
        assert_eq!(footing(None, 10.0, 2.0), Footing::Dry);
        assert_eq!(at(0.0, true), Footing::Shallow(0.0));
        assert_eq!(at(0.5, true), Footing::Shallow(0.5));
        assert_eq!(at(1.0, true), Footing::Neither, "half its height");
        assert_eq!(at(0.5, false), Footing::Neither);
        assert_eq!(at(-0.5, false), Footing::Neither, "a pool under a walkway");
    }

    /// A walk takes the row named "Run" and a run the row named "Walk" (`0xada764`, `0x723cc2`).
    #[test]
    fn a_walk_takes_the_run_splash_and_a_run_the_walk_splash() {
        let visuals = SpellVisualCatalog::from_tables(HashMap::new(), HashMap::new())
            .with_hardcoded("HARDCODED Footstep Water Run Spray", 200, "run")
            .with_hardcoded("HARDCODED Footstep Water Walk Spray", 201, "walk");
        assert_eq!(splash(&visuals, true), Some((200, "run")));
        assert_eq!(splash(&visuals, false), Some((201, "walk")));
    }

    /// The same on 12340's own rows.
    #[test]
    fn the_splashes_are_rows_200_and_201_on_real_data() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let visuals = benilla_formats::load_spell_visual_catalog(&mut chain).expect("visuals");
        assert_eq!(splash(&visuals, true).map(|(id, _)| id), Some(200));
        assert_eq!(splash(&visuals, false).map(|(id, _)| id), Some(201));
    }

    const SNOW: u32 = 3;
    const BARE: u32 = 1;
    const RUN: u32 = 11;
    const WALK: u32 = 12;
    const PLAIN: u32 = 1;
    const SPRAYLESS: u32 = 2;

    /// A unit on the floor of an object of `terrain` type, and its step's bursts.
    struct Scene {
        world: World,
        unit: Entity,
    }

    impl Scene {
        fn on(terrain: u32) -> Self {
            let (mut world, unit, _) = crate::sound::footsteps::tests::on_deck(terrain, 0);
            world.init_resource::<Messages<AnimSoundEvent>>();
            world.init_resource::<Messages<GroundBurst>>();
            world.init_resource::<FootfallSwitches>();
            world.insert_resource(Footsteps(FootstepCatalog::from_sprays([
                (SNOW, RUN, WALK),
                (BARE, 0, 0),
            ])));
            world.insert_resource(Creatures::from_catalog(CreatureCatalog::from_footfalls([
                (PLAIN, 0, -1, 0),
                (SPRAYLESS, 0x1, -1, 0),
            ])));
            let scale = EffectScale {
                scale: 1.0,
                min: 0.01,
                max: 100.0,
            };
            world.insert_resource(SpellVisuals(
                SpellVisualCatalog::from_tables_with_paths(
                    HashMap::new(),
                    HashMap::new(),
                    HashMap::from([(RUN, "run".into()), (WALK, "walk".into())]),
                )
                .with_hardcoded(SPLASHES[0], 200, "splash 0")
                .with_hardcoded(SPLASHES[1], 201, "splash 1")
                .with_effect_scale(RUN, scale)
                .with_effect_scale(WALK, scale),
            ));
            world.spawn((GlobalTransform::default(), benilla_world::view::WorldCamera));
            let mut scene = Self { world, unit };
            scene.wear(PLAIN);
            scene
        }

        fn wear(&mut self, display: u32) {
            self.world.entity_mut(self.unit).insert(NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: Some(display),
                scale: 1.0,
            });
        }

        fn moves(&mut self, speed: f32, flags: move_flags::MoveFlags) {
            self.world.entity_mut(self.unit).insert(MovementState {
                speed,
                flags,
                ..default()
            });
        }

        fn step(&mut self, foot: Vec3) -> Vec<GroundBurst> {
            self.world.write_message(AnimSoundEvent {
                entity: self.unit,
                ident: *b"$FL0",
                data: 0,
                anim_id: 0,
                pos: Some(foot),
                effect: None,
            });
            self.world.run_system_once(spray_footsteps).unwrap();
            self.world
                .resource_mut::<Messages<AnimSoundEvent>>()
                .clear();
            self.world
                .resource_mut::<Messages<GroundBurst>>()
                .drain()
                .collect()
        }

        fn paths(&mut self) -> Vec<String> {
            self.step(Vec3::ZERO).into_iter().map(|b| b.path).collect()
        }
    }

    /// Snow names one spray for a run and one for a walk, which turning in place is too; the
    /// effect is the unit's, stands at the foot at the unit's size and facing, and plays once.
    #[test]
    fn a_step_on_snow_sprays_by_the_gait() {
        let mut scene = Scene::on(SNOW);
        assert_eq!(scene.paths(), ["walk"], "standing: a turn's shuffle");
        scene.moves(2.0 * DEFAULT_WALK_SPEED, move_flags::FORWARD);
        assert_eq!(scene.paths(), ["walk"], "twice the walk is a walk");
        scene.moves(7.0, move_flags::FORWARD);
        assert_eq!(scene.paths(), ["run"]);

        let turn = Quat::from_rotation_y(1.0);
        scene
            .world
            .entity_mut(scene.unit)
            .insert(GlobalTransform::from(
                Transform::from_rotation(turn).with_scale(Vec3::splat(2.0)),
            ));
        let foot = Vec3::new(0.3, 0.1, 0.0);
        let burst = scene.step(foot).remove(0);
        assert_eq!(burst.pos, foot);
        assert!((burst.scale - 2.0).abs() < 1e-5);
        assert!(burst.turn.angle_between(turn) < 1e-3);
        assert_eq!(burst.owner, Some((scene.unit, 0)));
        assert_eq!((burst.kit_id, burst.looping), (0, false));
    }

    /// In water over snow a step splashes and never sprays: at its foot raised by the unit's depth,
    /// by the gait, and not for a unit without the liquid's flags. In magma it does nothing.
    #[test]
    fn a_step_in_shallow_water_splashes() {
        const DEPTH: f32 = 0.4;
        let wet = |kind| {
            let mut scene = Scene::on(SNOW);
            benilla_world::world_point::lay_liquid_for_tests(&mut scene.world, kind, DEPTH);
            scene
        };
        let mut scene = wet(LiquidKind::Still);
        let foot = Vec3::new(0.3, 0.1, 0.2);
        let bursts = scene.step(foot);
        assert_eq!(bursts.len(), 1);
        assert_eq!(bursts[0].path, "splash 0", "a walk's");
        assert!((bursts[0].pos - (foot + Vec3::Y * DEPTH)).length() < 1e-5);
        scene.moves(7.0, move_flags::FORWARD);
        assert_eq!(scene.paths(), ["splash 1"], "a run's");

        scene.world.entity_mut(scene.unit).insert(NoLiquidFlags);
        assert!(scene.paths().is_empty(), "no liquid flags");
        assert!(wet(LiquidKind::Magma).paths().is_empty());
    }

    /// Ground whose row names no spray has none.
    #[test]
    fn a_step_on_other_ground_sprays_nothing() {
        assert!(Scene::on(BARE).paths().is_empty());
    }

    /// Each gate of the spray's own, and one of the handler's.
    #[test]
    fn each_gate_of_a_spray_stops_it() {
        let mut scene = Scene::on(SNOW);
        assert_eq!(scene.step(Vec3::X * 25.0).len(), 1, "25 yd from the eye");
        assert!(scene.step(Vec3::X * 25.01).is_empty(), "past 25 yd");

        scene.moves(4.5, move_flags::BACKWARD);
        assert!(scene.paths().is_empty(), "backward");
        scene.moves(4.5, move_flags::HOVER);
        assert!(scene.paths().is_empty(), "a gate of the handler");
        scene.moves(0.0, default());

        scene.wear(SPRAYLESS);
        assert!(scene.paths().is_empty(), "the model row");
        scene.wear(PLAIN);

        scene.world.resource_mut::<FootfallSwitches>().sprays = false;
        assert!(scene.paths().is_empty(), "showfootprintparticles 0");
        *scene.world.resource_mut::<FootfallSwitches>() = FootfallSwitches {
            prints: false,
            sprays: true,
        };
        assert_eq!(scene.paths(), ["walk"], "showfootprints has no say");
    }

    /// Through the schedule, every step sprays once: after frames without one or with other keys
    /// alone, two in a frame, and one written after the system ran. No other frame runs it.
    #[test]
    fn every_step_sprays_once_and_no_other_frame_runs() {
        #[derive(Resource, Default)]
        struct Ran(u32);

        let mut scene = Scene::on(SNOW);
        let (unit, world) = (scene.unit, &mut scene.world);
        world.init_resource::<Ran>();
        let mut frame = Schedule::default();
        frame.add_systems((
            sprays(),
            (|mut ran: ResMut<Ran>| ran.0 += 1).run_if(step_taken),
        ));
        let key = |world: &mut World, ident: [u8; 4]| {
            world.write_message(AnimSoundEvent {
                entity: unit,
                ident,
                data: 0,
                anim_id: 0,
                pos: Some(Vec3::ZERO),
                effect: None,
            });
        };
        // A frame's keys before the systems and after them, and the bursts it gives.
        type Frame<'a> = (&'a [[u8; 4]], &'a [[u8; 4]], usize);
        let frames: [Frame; 9] = [
            (&[], &[], 0),
            (&[*b"$FSD"], &[], 0),
            (&[], &[], 0),
            (&[], &[], 0),
            (&[*b"$FL0"], &[], 1),
            (&[*b"$FR0", *b"$FSD", *b"$FL0"], &[], 2),
            (&[], &[*b"$FR0"], 0),
            (&[], &[], 1),
            (&[], &[], 0),
        ];
        for (at, (before, after, want)) in frames.into_iter().enumerate() {
            world.resource_mut::<Messages<AnimSoundEvent>>().update();
            before.iter().for_each(|&k| key(world, k));
            frame.run(world);
            after.iter().for_each(|&k| key(world, k));
            let bursts = world
                .resource_mut::<Messages<GroundBurst>>()
                .drain()
                .count();
            assert_eq!(bursts, want, "frame {at}");
        }
        assert_eq!(world.resource::<Ran>().0, 3, "the frames with a step");
    }
}
