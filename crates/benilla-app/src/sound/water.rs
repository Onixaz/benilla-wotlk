//! The water splash. Every swim decision that finds its unit not swimming runs the splash line,
//! `0.4·collisionHeight` against the depth over the feet (`0x730ded`-`0x730e4a`,
//! [`crate::player::splash_line`]). On a crossing in either direction it plays a positioned unit
//! sound and makes a full ring of foam, waist-deep and before swimming starts at `0.75·h`, in
//! magma and slime as in water. Wading below the line makes only the footstep splashes, and a unit
//! that swims makes neither.
//!
//! The decisions are the swim deciders' own, which hand theirs over as they run
//! ([`DryDecisions`], [`MoverDryDecisions`]): the splash decides nothing of its own, so it comes
//! when and as the decision does, with the depth and height that decision read.
//!
//! The ring is the foam's ([`crate::units::unit_liquid`]), which is handed the crossings
//! ([`LineCrossings`]): it asks for neither a race nor a sound.
//!
//! The sound is the race's ([`RaceSplashes`]), so a unit with no race, as servers send creatures,
//! crosses the line in silence.

use std::collections::HashMap;

use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;

use crate::player::{splash_line, Decided, DryDecision, DryDecisions, MoverDryDecisions};
use benilla_assets::WorldAssets;
use benilla_protocol::EntityKind;
use benilla_session::net::{ActiveMover, Embodied, NetEntity, ObjectStore};
use benilla_world::schedule::WorldStage;

use super::kit::{play_kit_ext, KitRef, PlayExtras, Priority, SoundCategory, SoundKits};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The splash's SoundEntries id by race (`ChrRaces.dbc` `SplashSoundID`); absent when the client data
/// did not load.
#[derive(Resource)]
pub(super) struct RaceSplashes(pub(super) HashMap<u32, u32>);

/// The units whose swim decision crossed the splash line this frame, whether or not that made a
/// sound: the ring of foam comes from the same branch (`0x730e42`, right after the splash's
/// `0x730e36`).
#[derive(Resource, Default)]
pub(crate) struct LineCrossings(pub(crate) EntityHashSet);

/// The system that states [`LineCrossings`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct SplashLine;

/// How many splashes sound at once, over all units: the cap of the splash's sound type, 8
/// (`0x7467cd`; the cap table at `0x9f2268`).
const SPLASHES_AT_ONCE: usize = 2;

/// What a unit keeps for its splash.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Splasher {
    /// The depth of the last decision that found the unit not swimming (`[unit+0x784]`, stored at
    /// `0x730e4a`); 0 as the unit is made (`0x73f6bf`).
    depth: f32,
    /// The race byte of `UNIT_FIELD_BYTES_0` the unit was made with, which picks its sound once
    /// (`0x73feca`; `[unit+0x8f0]` has no later writer). `None` until its fields are here.
    race: Option<u8>,
}

/// What [`water_splashes`] reads of a decided unit: its kind, where it is, its fields for the race,
/// and whether it is the active mover.
type SplashQuery = (
    &'static NetEntity,
    &'static Transform,
    Option<&'static ObjectStore>,
    Has<ActiveMover>,
);

/// Whether [`SPLASHES_AT_ONCE`] splashes sound already, whichever units made them.
fn splashes_full(out: &SoundOutput, splashes: &RaceSplashes) -> bool {
    let is_splash = |kit: u32| splashes.0.values().any(|&splash| splash == kit);
    out.channels.iter().filter(|c| is_splash(c.kit)).count() >= SPLASHES_AT_ONCE
}

/// Runs the splash line of each of the frame's decisions that found its unit not swimming, in the
/// order they ran: states the crossings for the foam and plays their splash.
#[allow(clippy::too_many_arguments)]
fn water_splashes(
    units: Query<SplashQuery>,
    mover: Query<Entity, With<Embodied>>,
    mut decided: ResMut<DryDecisions>,
    mut ours: Option<ResMut<MoverDryDecisions>>,
    mut gone: RemovedComponents<NetEntity>,
    splashes: Option<Res<RaceSplashes>>,
    mut splashers: Local<EntityHashMap<Splasher>>,
    mut crossings: ResMut<LineCrossings>,
    mut kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    crossings.0.clear();
    for e in gone.read() {
        splashers.remove(&e);
    }
    let listener = listener.pos;
    let mut all = std::mem::take(&mut decided.0);
    if let Some(ours) = ours.as_deref_mut().filter(|o| !o.0.is_empty()) {
        all.append(&mut ours.0);
    }
    for DryDecision {
        unit,
        depth,
        h,
        create,
    } in all
    {
        let entity = match unit {
            Decided::Unit(e) => e,
            Decided::Mover => match mover.single() {
                Ok(e) => e,
                Err(_) => continue,
            },
        };
        let Ok((net, transform, store, own)) = units.get(entity) else {
            continue;
        };
        // Only a unit has the race byte: a corpse keeps an item there.
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        let splasher = splashers.entry(entity).or_default();
        if let (None, Some(store)) = (splasher.race, store) {
            splasher.race = Some(store.0.unit_race().unwrap_or(0));
        }
        if !splash_line(&mut splasher.depth, depth, h) {
            continue;
        }
        // Everything below is the sound's alone.
        crossings.0.insert(entity);
        // A decision on the constructor's height has no sound: it runs (`0x73fd0b`, or in the
        // constructor for a body created still, `0x73fb44`) before the create sets the splash kit
        // (`0x73fef2`). The constructor's reads no liquid (no map entity yet, `0x77f1e8`), so dry
        // it stores 0 and never crosses, and swimming it stops the swim (`0x730e8f`), which makes
        // the next decision a dry one. A player's init runs after both (`0x6e8397`), on its own
        // height at the real depth, and sounds when that line lies under the depth, still or moving.
        if create {
            continue;
        }
        // A race with no `ChrRaces` row has no sound (`0x73fed6`), whatever the unit's kind or model.
        let Some((race, splashes)) = splasher.race.zip(splashes.as_deref()) else {
            continue;
        };
        let Some(&kit) = splashes.0.get(&u32::from(race)) else {
            continue;
        };
        let (Some(kits), Some(assets)) = (kits.as_deref_mut(), assets.as_deref()) else {
            continue;
        };
        // The unit's own last splash holds nothing back (`0x746720` asks for no handle), so a jump's
        // quick double crossing splashes twice.
        if !splashes_full(&out, splashes) {
            if let Err(e) = play_kit_ext(
                kits,
                assets,
                &mut out,
                &config,
                listener,
                KitRef::Id(kit),
                Some(transform.translation),
                SoundCategory::Sfx,
                PlayExtras {
                    source: Some(entity),
                    own,
                    priority: Priority::of_own(own), // `0x746793`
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
    app.init_resource::<LineCrossings>()
        .init_resource::<DryDecisions>()
        .init_resource::<MoverDryDecisions>()
        .add_systems(
            PostUpdate,
            water_splashes
                .in_set(SplashLine)
                .in_set(super::SoundPlays)
                .in_set(WorldStage::Present),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::SystemId;

    /// `CharacterSplashSoundMedium`, every race's but the Dwarf's, and `CharacterSplashSoundSmall`.
    const MEDIUM: u32 = 1096;
    const SMALL: u32 = 1090;
    const HUMAN: u8 = 1;
    const DWARF: u8 = 3;
    /// The tests' units are 2 yd tall, with the splash line at 0.8 yd.
    const H: f32 = 2.0;

    /// The fields of a unit of `race`; its class byte is set, as a creature's is too.
    fn of_race(race: u8) -> ObjectStore {
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_BYTES_0,
            0x100 | u32::from(race),
        )]))
    }

    /// Either way over the line splashes, once; at the line itself a unit is not past it.
    #[test]
    fn a_crossing_splashes_either_way() {
        let mut last = 0.0;
        for (depth, splashes) in [
            (0.5, false),
            (0.8, false),
            (0.9, true),
            (1.2, false),
            (0.8, true),
            (0.0, false),
        ] {
            assert_eq!(splash_line(&mut last, depth, H), splashes, "to {depth}");
            assert_eq!(last, depth, "every dry decision keeps its depth");
        }
    }

    /// The line is `0.4 · h` unrounded (`0x730ded`-`0x730e0c`), each compare strict, and a NaN depth is
    /// never past it. A body 2.031 tall (`0x4001fbe7`) has its line at 0.81239997167, under its `f32`
    /// (0.81239998341, `0x3f4ff972`): a depth of that `f32` is past the line, one step less is not.
    #[test]
    fn the_splash_line_is_unrounded() {
        let h = f32::from_bits(0x4001fbe7);
        let at = f32::from_bits(0x3f4ff972);
        let under = f32::from_bits(0x3f4ff971);
        let past = |depth| splash_line(&mut 0.0, depth, h);
        assert!(past(at), "the line's f32 is past it");
        assert!(!past(under), "one step less is not");
        assert!(!past(f32::NAN), "a NaN depth is not past it");
        let mut last = 0.0;
        assert!(splash_line(&mut last, at, h));
        assert!(splash_line(&mut last, under, h), "back over it");
        assert!(splash_line(&mut last, 1.5, h));
        assert!(
            splash_line(&mut last, f32::NAN, h),
            "nor is a NaN after a deep one"
        );
    }

    /// The splash system with no sounds at all, and a unit of `kind` and `race` at the origin.
    fn soundless(kind: EntityKind, race: u8) -> (World, Entity, SystemId) {
        let mut world = World::new();
        super::super::glue::test_rig(&mut world);
        world.init_resource::<AudioListener>();
        world.init_resource::<LineCrossings>();
        world.init_resource::<DryDecisions>();
        world.init_resource::<MoverDryDecisions>();
        let net = NetEntity {
            kind,
            display_id: None,
            scale: 1.0,
        };
        let unit = world.spawn((net, Transform::default(), of_race(race))).id();
        let splashes = world.register_system(water_splashes);
        (world, unit, splashes)
    }

    /// [`soundless`] with the install's sounds.
    fn sounding(kind: EntityKind, race: u8) -> Option<(World, Entity, SystemId)> {
        let data = benilla_formats::wow_data_or_skip!(None);
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let (mut world, unit, splashes) = soundless(kind, race);
        let kits = benilla_formats::load_race_splash_sounds(&mut chain).expect("ChrRaces");
        world.insert_resource(RaceSplashes(kits));
        super::super::deviceless_rig(&mut world, chain);
        Some((world, unit, splashes))
    }

    /// A dry decision of `unit` at `depth`, not a create's.
    fn dry(unit: Entity, depth: f32) -> DryDecision {
        DryDecision {
            unit: Decided::Unit(unit),
            depth,
            h: H,
            create: false,
        }
    }

    /// Hands the system `decisions` and runs it: which units it states for the ring.
    fn crossings(world: &mut World, splashes: SystemId, decisions: &[DryDecision]) -> Vec<Entity> {
        world
            .resource_mut::<DryDecisions>()
            .0
            .extend_from_slice(decisions);
        world.run_system(splashes).unwrap();
        assert!(world.resource::<DryDecisions>().0.is_empty(), "all taken");
        let crossings = &world.resource::<LineCrossings>().0;
        crossings.iter().copied().collect()
    }

    /// Hands the system `decisions` and runs it: which of the two splashes were ever played.
    fn sounds(world: &mut World, splashes: SystemId, decisions: &[DryDecision]) -> Vec<u32> {
        crossings(world, splashes, decisions);
        let kits = world.resource::<SoundKits>();
        [SMALL, MEDIUM]
            .into_iter()
            .filter(|&kit| kits.opened(kit))
            .collect()
    }

    /// The decision over the liquid, then the one on the bed, 1 yd deep: which splashes played.
    fn sinks(world: &mut World, unit: Entity, splashes: SystemId) -> Vec<u32> {
        assert!(
            sounds(world, splashes, &[dry(unit, -1.0)]).is_empty(),
            "over it"
        );
        sounds(world, splashes, &[dry(unit, 1.0)])
    }

    /// The ring asks for no sound: not for a loaded kit, nor for a race. It comes with the
    /// decision that crosses alone, out of the liquid as into it.
    #[test]
    fn a_crossing_is_stated_for_the_ring_without_a_sound() {
        for (kind, race) in [
            (EntityKind::Player, HUMAN),
            (EntityKind::Unit, HUMAN),
            (EntityKind::Unit, 0),
        ] {
            let (mut world, unit, splashes) = soundless(kind, race);
            let case = format!("{kind:?} race {race}");
            for (depth, crosses) in [(-2.0, false), (1.0, true), (1.1, false), (0.5, true)] {
                let want = Vec::from_iter(crosses.then_some(unit));
                let got = crossings(&mut world, splashes, &[dry(unit, depth)]);
                assert_eq!(got, want, "{case}, to {depth}");
                assert!(
                    crossings(&mut world, splashes, &[]).is_empty(),
                    "{case}, no decision"
                );
            }
        }
    }

    /// A unit that moves makes no crossing of its own: only a decision does, so a unit carried
    /// over its line with no decision (a still rider, a seated passenger) makes none, and one whose
    /// decisions found it swimming keeps the depth of its last dry one (`[unit+0x784]`).
    #[test]
    fn only_a_decision_crosses_the_line() {
        let (mut world, unit, splashes) = soundless(EntityKind::Unit, HUMAN);
        world.get_mut::<Transform>(unit).unwrap().translation.y = -1.0;
        assert!(
            crossings(&mut world, splashes, &[]).is_empty(),
            "moved alone"
        );
        assert_eq!(crossings(&mut world, splashes, &[dry(unit, 1.0)]), [unit]);
        // Swimming decisions hand nothing on; the next dry one is measured from 1.0.
        assert!(crossings(&mut world, splashes, &[]).is_empty());
        assert_eq!(crossings(&mut world, splashes, &[dry(unit, 0.2)]), [unit]);
    }

    /// Each of a frame's decisions runs the line in turn, each on its own unit's last depth.
    #[test]
    fn decisions_run_in_order_each_on_its_own_unit() {
        let (mut world, unit, splashes) = soundless(EntityKind::Unit, HUMAN);
        let net = NetEntity {
            kind: EntityKind::Unit,
            display_id: None,
            scale: 1.0,
        };
        let other = world
            .spawn((net, Transform::default(), of_race(HUMAN)))
            .id();
        let got = crossings(&mut world, splashes, &[dry(unit, 1.0), dry(other, 0.5)]);
        assert_eq!(got, [unit]);
        let got = crossings(&mut world, splashes, &[dry(other, 1.0), dry(unit, 1.2)]);
        assert_eq!(got, [other]);
    }

    /// A creature's create decision, on the constructor's height, crosses for the ring but has no
    /// sound yet (`0x73fd0b` before `0x73fef2`); a player's init, and any later decision, splashes.
    /// The record's `create` is what silences it, whatever the unit's kind.
    #[test]
    fn a_create_s_crossing_is_silent() {
        for (kind, create, want) in [
            (EntityKind::Unit, true, None),
            (EntityKind::Unit, false, Some(MEDIUM)),
            (EntityKind::Player, true, None),
            (EntityKind::Player, false, Some(MEDIUM)),
        ] {
            let Some((mut world, unit, splashes)) = sounding(kind, HUMAN) else {
                return;
            };
            let first = DryDecision {
                create,
                ..dry(unit, 1.0)
            };
            let got = sounds(&mut world, splashes, &[first]);
            assert_eq!(got, Vec::from_iter(want), "{kind:?} create {create}");
            assert_eq!(world.resource::<LineCrossings>().0.len(), 1, "the ring");
        }
    }

    /// A player created still, waist-deep: the constructor's decision reads no liquid, since the
    /// unit's map entity is made after it (`0x743760` -> `0x7438b0`; `0x77f1e8`), so at depth 0 it
    /// neither crosses nor stores anything but 0 (`0x730e4a`). The init's at the real depth, on its
    /// own height and with the splash kit set (`0x6e8397` after `0x73fef2`), crosses and sounds when
    /// its line lies under the depth (`0x730df9`/`0x730e0c`). Each decision runs on its own.
    #[test]
    fn a_still_player_waist_deep_splashes_on_its_own_height() {
        use crate::player::DEFAULT_COLLISION_HEIGHT as CTOR;
        // Lines at 0.4·h against depth 1.0: 0.5's 0.2 and 2.0's 0.8 under it, 3.0's 1.2 over.
        for (own, want) in [(0.5, Some(MEDIUM)), (2.0, Some(MEDIUM)), (3.0, None)] {
            let Some((mut world, unit, splashes)) = sounding(EntityKind::Player, HUMAN) else {
                return;
            };
            let ctor = DryDecision {
                h: CTOR,
                create: true,
                ..dry(unit, 0.0)
            };
            let init = DryDecision {
                h: own,
                ..dry(unit, 1.0)
            };
            let first = crossings(&mut world, splashes, &[ctor]);
            assert!(first.is_empty(), "no crossing at depth 0, own height {own}");
            let got = sounds(&mut world, splashes, &[init]);
            assert_eq!(got, Vec::from_iter(want), "the init's, own height {own}");
            let rang = !world.resource::<LineCrossings>().0.is_empty();
            assert_eq!(rang, want.is_some(), "its ring, own height {own}");
        }
    }

    /// The mover's decisions are the player's, handed on as the movement idle ends
    /// ([`crate::player::Player::dry_decisions`] to [`MoverDryDecisions`]), for the body we drive.
    #[test]
    fn the_mover_s_decisions_are_the_body_we_drive() {
        let (mut world, unit, splashes) = soundless(EntityKind::Player, HUMAN);
        world.entity_mut(unit).insert(Embodied);
        let mut player = crate::player::Player::default();
        player.dry_decisions.push(DryDecision {
            unit: Decided::Mover,
            ..dry(unit, 1.0)
        });
        world.insert_resource(player);
        crate::player::hand_mover_decisions_on(&mut world);
        let player = world.resource::<crate::player::Player>();
        assert!(player.dry_decisions.is_empty(), "handed on");
        assert_eq!(crossings(&mut world, splashes, &[]), [unit]);
        assert!(world.resource::<MoverDryDecisions>().0.is_empty(), "taken");
    }

    /// The sound is the race's, for a player and a creature alike. A race with no row has none: 0,
    /// which servers send for creatures, and one past the last.
    #[test]
    fn a_unit_splashes_with_its_races_sound() {
        for (race, want) in [
            (HUMAN, Some(MEDIUM)),
            (DWARF, Some(SMALL)),
            (0, None),
            (22, None),
        ] {
            for kind in [EntityKind::Player, EntityKind::Unit] {
                let Some((mut world, unit, splashes)) = sounding(kind, race) else {
                    return;
                };
                let got = sinks(&mut world, unit, splashes);
                assert_eq!(got, Vec::from_iter(want), "{kind:?} race {race}");
            }
        }
    }

    /// The sound is picked once, at the unit's first decision: neither a later race byte nor a
    /// morph and a mount change it.
    #[test]
    fn a_later_race_or_model_does_not_change_the_splash() {
        use benilla_protocol::field::{
            FIELD_UNIT_BYTES_0, FIELD_UNIT_DISPLAYID, FIELD_UNIT_MOUNTDISPLAYID,
        };
        let morphed = [
            (FIELD_UNIT_BYTES_0, 0x100 | u32::from(DWARF)),
            (FIELD_UNIT_DISPLAYID, 856),
            (FIELD_UNIT_MOUNTDISPLAYID, 2404),
        ];
        for (made, later, want) in [
            (HUMAN, of_race(DWARF), MEDIUM),
            (
                DWARF,
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&morphed)),
                SMALL,
            ),
        ] {
            let Some((mut world, unit, splashes)) = sounding(EntityKind::Player, made) else {
                return;
            };
            assert!(sounds(&mut world, splashes, &[dry(unit, -1.0)]).is_empty());
            world.entity_mut(unit).insert(later);
            assert_eq!(sounds(&mut world, splashes, &[dry(unit, 1.0)]), [want]);
        }
    }

    /// Only a unit splashes: a corpse has an item where a unit has its race.
    #[test]
    fn a_corpse_does_not_splash() {
        let Some((mut world, corpse, splashes)) = sounding(EntityKind::Corpse, HUMAN) else {
            return;
        };
        assert!(sinks(&mut world, corpse, splashes).is_empty());
        assert!(world.resource::<LineCrossings>().0.is_empty());
    }

    /// With no `ChrRaces` loaded, or no fields yet, there is no race to go by.
    #[test]
    fn missing_data_is_silent() {
        for table in [false, true] {
            let Some((mut world, unit, splashes)) = sounding(EntityKind::Player, HUMAN) else {
                return;
            };
            let unit = if table {
                let net = NetEntity {
                    kind: EntityKind::Player,
                    display_id: None,
                    scale: 1.0,
                };
                world.spawn((net, Transform::default())).id()
            } else {
                world.remove_resource::<RaceSplashes>();
                unit
            };
            let got = sinks(&mut world, unit, splashes);
            assert!(got.is_empty(), "table {table}: {got:?}");
        }
    }

    /// Two splashes sound at once in the whole world, whoever made them and of either kind. One of
    /// the unit's own doesn't hold its next one back, and other sounds don't count.
    #[test]
    fn a_third_splash_at_once_is_dropped() {
        use super::super::kit::{silent_loop, ChannelFade};
        use super::super::mixer::tests::mock_manager;
        const OTHER: u32 = 1;
        for (own, others, want) in [
            (vec![MEDIUM], vec![], true),
            (vec![], vec![SMALL], true),
            (vec![MEDIUM], vec![SMALL], false),
            (vec![], vec![MEDIUM, MEDIUM], false),
            (vec![MEDIUM], vec![OTHER, OTHER], true),
        ] {
            let Some((mut world, unit, splashes)) = sounding(EntityKind::Player, HUMAN) else {
                return;
            };
            let mut device = mock_manager();
            let other = world.spawn_empty().id();
            let sounding = own.iter().map(|&kit| (unit, kit));
            for (source, kit) in sounding.chain(others.iter().map(|&kit| (other, kit))) {
                let fade = ChannelFade::from_silence(1.0, 1.0);
                let channel = silent_loop(&mut device, kit, source, 0, fade);
                let mut out = world.non_send_resource_mut::<SoundOutput>();
                out.channels.push(channel);
            }
            let got = sinks(&mut world, unit, splashes);
            let want = Vec::from_iter(want.then_some(MEDIUM));
            assert_eq!(got, want, "own {own:?}, others {others:?}");
        }
    }

    /// The active mover's splash is our own unit's, which has no position with the listener on the
    /// character (`0x746763`).
    #[test]
    fn the_active_movers_splash_has_no_position() {
        for (kind, case, own, _) in super::super::OWN_CASES {
            let Some((mut world, unit, splashes)) = sounding(kind, HUMAN) else {
                return;
            };
            super::super::stand_off(&mut world, unit, case);
            let got = sinks(&mut world, unit, splashes);
            assert_eq!(
                got,
                Vec::from_iter(own.then_some(MEDIUM)),
                "{kind:?} {case:?}"
            );
        }
    }
}
