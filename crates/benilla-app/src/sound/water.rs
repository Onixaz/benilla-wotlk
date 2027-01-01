//! The water splash. The reference's per-frame water decision compares `surface − feet` against
//! `0.4·collisionHeight`. On a crossing in either direction it plays a positioned unit sound and
//! makes a full ring of foam, waist-deep and before swimming starts at `0.75·h`, in magma and slime
//! as in water. Wading below the line makes only the footstep splashes, and a unit that swims makes
//! neither ([`Splasher`]).
//!
//! The ring is the foam's ([`crate::units::unit_liquid`]), which is handed the crossings
//! ([`LineCrossings`]): it asks for neither a race nor a sound.
//!
//! The sound is the race's ([`RaceSplashes`]), so a unit with no race, as servers send creatures,
//! crosses the line in silence.

use std::collections::HashMap;

use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;

use benilla_assets::coords::bevy_to_wow;

use crate::net::{CreatureSwimming, RemoteMotion, Spline, UnitBody, UnitMoveModes};
use crate::player::{Player, SKIPS_SWIM_DECISION};
use crate::units::creature_anim::select::unify;
use crate::units::creature_anim::{move_flags, MovementState};
use crate::units::entities::CollisionHeight;
use benilla_assets::WorldAssets;
use benilla_protocol::EntityKind;
use benilla_session::net::{ActiveMover, Embodied, NetEntity, ObjectStore};
use benilla_world::schedule::WorldStage;
use benilla_world::world_point::{Subject, WorldPoint};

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

/// The splash line as a fraction of the unit's collision height, on depth below the surface from
/// the feet.
const SPLASH_DEPTH_FRAC: f32 = 0.4;

/// What [`water_splashes`] reads per unit: where it stands, then what [`unify`] makes its movement
/// flags of, the second flags word and the race. `WorldPoint` looks up the unit's room by entity.
type SplashQuery = (
    Entity,
    &'static NetEntity,
    Ref<'static, Transform>,
    Option<Ref<'static, CollisionHeight>>,
    Option<&'static MovementState>,
    Option<&'static RemoteMotion>,
    Option<&'static Spline>,
    Has<CreatureSwimming>,
    Option<&'static UnitMoveModes>,
    Option<&'static UnitBody>,
    Has<Embodied>,
    Option<&'static ObjectStore>,
    Has<ActiveMover>,
);

/// Units whose depth or movement flags can have changed: depth is a function of pose and collision
/// height, so an unmoved unit cannot cross the line. A first frame counts as changed.
type SplashGate = Or<(
    Changed<Transform>,
    Changed<CollisionHeight>,
    Changed<MovementState>,
    Changed<RemoteMotion>,
    Changed<UnitMoveModes>,
    Added<CreatureSwimming>,
)>;

/// The depth of any liquid over a unit's feet at `wow`, 0 for none (`0x730d42`).
fn depth_over_feet(world: &WorldPoint, unit: Entity, wow: [f32; 3]) -> f32 {
    world
        .liquid_at(Subject::Unit(unit), wow)
        .map_or(0.0, |hit| hit.surface_z - wow[2])
}

/// What the swim decision (`0x730d10`) keeps of a unit for its splash and ring.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Splasher {
    /// The depth of the last decision that found the unit not swimming (`[unit+0x784]`, stored at
    /// `0x730e4a`); 0 as the unit is made (`0x73f6bf`).
    depth: f32,
    /// Whether the unit swam as the last decision ended, which is what the next one finds.
    swims: bool,
    /// The race byte of `UNIT_FIELD_BYTES_0` the unit was made with, which picks its sound once
    /// (`0x73feca`; `[unit+0x8f0]` has no later writer). `None` until its fields are here.
    race: Option<u8>,
}

impl Splasher {
    /// A unit as it is made, with the swimming flag it was sent.
    fn made(swims: bool) -> Self {
        Self {
            depth: 0.0,
            swims,
            race: None,
        }
    }

    /// One decision of a unit `h` tall and `depth` deep, which leaves it swimming if `swims`: whether
    /// it crossed the splash line. The flag is read before the decision changes it (`0x730db9`), so
    /// the one that starts a swim still counts. One that finds the unit swimming neither crosses
    /// nor keeps the depth, even as it ends the swim.
    fn decide(&mut self, depth: f32, h: f32, swims: bool) -> bool {
        if std::mem::replace(&mut self.swims, swims) {
            return false;
        }
        // The line stays unrounded on the x87 (`0x730ded`-`0x730df3`): `0.4f · h` is exact in `f64`.
        let line = f64::from(SPLASH_DEPTH_FRAC) * f64::from(h);
        let before = std::mem::replace(&mut self.depth, depth);
        (line < f64::from(depth)) != (line < f64::from(before))
    }
}

/// Whether [`SPLASHES_AT_ONCE`] splashes sound already, whichever units made them.
fn splashes_full(out: &SoundOutput, splashes: &RaceSplashes) -> bool {
    let is_splash = |kit: u32| splashes.0.values().any(|&splash| splash == kit);
    out.channels.iter().filter(|c| is_splash(c.kit)).count() >= SPLASHES_AT_ONCE
}

/// Finds the units that cross their `0.4·h` depth line, in either direction, while they do not swim:
/// states them for the foam and plays their splash.
fn water_splashes(
    units: Query<SplashQuery, (With<NetEntity>, SplashGate)>,
    world: WorldPoint,
    player: Option<Res<Player>>,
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
    let listener = listener.pos;
    for (
        entity,
        net,
        transform,
        collision,
        movement,
        remote,
        spline,
        marked,
        modes,
        body,
        embodied,
        store,
        own,
    ) in &units
    {
        // Only a unit has the race byte: a corpse keeps an item there.
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        let flags2 = match player.as_deref().filter(|_| embodied) {
            Some(player) => player.move_flags2(),
            None => body.map_or(0, |b| b.block.flags2),
        };
        // The second word's `0x4` skips the whole decision (`0x730d1f`).
        if flags2 & SKIPS_SWIM_DECISION != 0 {
            continue;
        }
        let swims = |marked| {
            unify(movement, remote, spline, None, marked, modes)
                .flags
                .intersects(move_flags::SWIMMING)
        };
        let first = !splashers.contains_key(&entity);
        // The mark is the decision's own, so a new unit has only the flag it was sent.
        let splasher = splashers
            .entry(entity)
            .or_insert_with(|| Splasher::made(swims(false)));
        if let (None, Some(store)) = (splasher.race, store) {
            splasher.race = Some(store.0.unit_race().unwrap_or(0));
        }
        let moved = transform.is_changed() || collision.as_ref().is_some_and(|c| c.is_changed());
        if !moved {
            splasher.swims = swims(marked);
            continue;
        }
        let wow = bevy_to_wow(transform.translation);
        // `None` only before the stamp runs; the constructor default covers it, as in the
        // reference.
        let h = collision.map_or_else(CollisionHeight::default, |c| *c).0;
        // By the unit's room claim, so a lake overhead does not splash a unit dry beneath it.
        let depth = depth_over_feet(&world, entity, wow);
        if !splasher.decide(depth, h, swims(marked)) {
            continue;
        }
        // Everything below is the sound's alone.
        crossings.0.insert(entity);
        // The first decision of a unit that is no player has no sound: its create runs it
        // (`0x73fd0b`) before it sets the splash kit (`0x73fef2`). A player's runs after both
        // (`0x6e8397`), so one that comes into view waist-deep splashes.
        let silent = first && net.kind != EntityKind::Player;
        if silent {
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
    app.init_resource::<LineCrossings>().add_systems(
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
    use benilla_formats::LiquidKind::*;
    use bevy::ecs::system::{RunSystemOnce, SystemId};

    /// `CharacterSplashSoundMedium`, every race's but the Dwarf's, and `CharacterSplashSoundSmall`.
    const MEDIUM: u32 = 1096;
    const SMALL: u32 = 1090;

    const HUMAN: u8 = 1;
    const DWARF: u8 = 3;

    /// The fields of a unit of `race`; its class byte is set, as a creature's is too.
    fn of_race(race: u8) -> ObjectStore {
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_BYTES_0,
            0x100 | u32::from(race),
        )]))
    }

    /// A dry unit; the tests' are 2 yd tall, with the splash line at 0.8 yd.
    const DRY: Splasher = Splasher {
        depth: 0.0,
        swims: false,
        race: None,
    };

    /// The depth over the feet, and so the splash line, is the same in every kind of liquid.
    #[test]
    fn magma_and_slime_have_a_splash_line_as_water_has() {
        for kind in [Still, Ocean, Slime, Magma] {
            for (depth, past) in [(0.7, false), (0.9, true)] {
                let mut world = World::new();
                benilla_world::world_point::init_world_point_resources(&mut world);
                benilla_world::world_point::lay_liquid_for_tests(&mut world, kind, depth);
                let unit = world.spawn_empty().id();
                let got = world
                    .run_system_once(move |point: WorldPoint| {
                        depth_over_feet(&point, unit, [0.0; 3])
                    })
                    .unwrap();
                let mut splasher = DRY;
                assert_eq!(
                    splasher.decide(got, 2.0, false),
                    past,
                    "{kind:?} {depth} yd"
                );
            }
        }
    }

    /// Either way over the line splashes, once; at the line itself a unit is not past it.
    #[test]
    fn a_crossing_splashes_either_way() {
        let mut unit = DRY;
        let line = SPLASH_DEPTH_FRAC * 2.0;
        for (depth, splashes) in [
            (0.5, false),
            (line, false),
            (0.9, true),
            (1.2, false),
            (line, true),
            (0.0, false),
        ] {
            assert_eq!(unit.decide(depth, 2.0, false), splashes, "to {depth}");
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
        let past = |depth| {
            let mut unit = DRY;
            unit.decide(depth, h, false)
        };
        assert!(past(at), "the line's f32 is past it");
        assert!(!past(under), "one step less is not");
        assert!(!past(f32::NAN), "a NaN depth is not past it");
        let mut unit = DRY;
        assert!(unit.decide(at, h, false));
        assert!(unit.decide(under, h, false), "back over it");
        assert!(unit.decide(1.5, h, false));
        assert!(
            unit.decide(f32::NAN, h, false),
            "nor is a NaN after a deep one"
        );
    }

    /// The decision that starts a swim splashes (a jump into deep water); none that finds the unit
    /// swimming does, or keeps its depth, the one that ends the swim included.
    #[test]
    fn a_swimmer_crosses_the_line_in_silence() {
        let mut unit = DRY;
        assert!(unit.decide(3.0, 2.0, true), "the jump in");
        assert!(!unit.decide(0.2, 2.0, true), "swimming, out of the water");
        assert!(!unit.decide(3.0, 2.0, true), "and back");
        assert!(!unit.decide(0.2, 2.0, false), "the decision that ends it");
        assert_eq!(unit.depth, 3.0, "the depth before the swim");
        assert!(unit.decide(0.2, 2.0, false), "the next one, on foot");
    }

    /// A unit sent as swimming has crossed nothing yet: it splashes as it stops, waist-deep, and
    /// again as it leaves the water.
    #[test]
    fn a_unit_first_seen_swimming_splashes_when_it_stands() {
        let mut unit = Splasher::made(true);
        assert!(!unit.decide(3.0, 2.0, true));
        assert!(!unit.decide(1.4, 2.0, false));
        assert!(unit.decide(1.4, 2.0, false), "it stands");
        assert!(unit.decide(0.5, 2.0, false), "it walks out");
    }

    /// The splash system with no sounds at all, and a unit of the default height, about 2 yd, its feet
    /// at `feet`, in a liquid of kind `liquid` whose surface is at 1 yd.
    fn soundless(
        liquid: benilla_formats::LiquidKind,
        kind: EntityKind,
        race: u8,
        feet: f32,
    ) -> (World, Entity, SystemId) {
        let mut world = World::new();
        benilla_world::world_point::init_world_point_resources(&mut world);
        benilla_world::world_point::lay_liquid_for_tests(&mut world, liquid, 1.0);
        super::super::glue::test_rig(&mut world);
        world.init_resource::<AudioListener>();
        world.init_resource::<LineCrossings>();
        let net = NetEntity {
            kind,
            display_id: None,
            scale: 1.0,
        };
        let at = Transform::from_xyz(0.0, feet, 0.0);
        let unit = world.spawn((net, at, of_race(race))).id();
        let splashes = world.register_system(water_splashes);
        (world, unit, splashes)
    }

    /// [`soundless`] with the install's sounds.
    fn liquids(
        liquid: benilla_formats::LiquidKind,
        kind: EntityKind,
        race: u8,
        feet: f32,
    ) -> Option<(World, Entity, SystemId)> {
        let data = benilla_formats::wow_data_or_skip!(None);
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let (mut world, unit, splashes) = soundless(liquid, kind, race, feet);
        let kits = benilla_formats::load_race_splash_sounds(&mut chain).expect("ChrRaces");
        world.insert_resource(RaceSplashes(kits));
        super::super::deviceless_rig(&mut world, chain);
        Some((world, unit, splashes))
    }

    /// [`liquids`] in still water, with a unit that has a Human's splash.
    fn waters(kind: EntityKind, feet: f32) -> Option<(World, Entity, SystemId)> {
        liquids(Still, kind, HUMAN, feet)
    }

    /// Runs the system and says which of the two splashes were ever played.
    fn sounds(world: &mut World, splashes: SystemId) -> Vec<u32> {
        world.run_system(splashes).unwrap();
        let kits = world.resource::<SoundKits>();
        [SMALL, MEDIUM]
            .into_iter()
            .filter(|&kit| kits.opened(kit))
            .collect()
    }

    /// Runs the system with the unit over the liquid, then on the bed, 1 yd deep, and says which
    /// splashes were played.
    fn sinks(world: &mut World, unit: Entity, splashes: SystemId) -> Vec<u32> {
        assert!(sounds(world, splashes).is_empty(), "over it");
        world.get_mut::<Transform>(unit).unwrap().translation.y = 0.0;
        sounds(world, splashes)
    }

    /// Runs the system and says whether a splash was ever played.
    fn splashed(world: &mut World, splashes: SystemId) -> bool {
        !sounds(world, splashes).is_empty()
    }

    /// Runs the system and says which units it states for the ring.
    fn crossings(world: &mut World, splashes: SystemId) -> Vec<Entity> {
        world.run_system(splashes).unwrap();
        let crossings = &world.resource::<LineCrossings>().0;
        crossings.iter().copied().collect()
    }

    /// The ring asks for no sound: not for a loaded kit, nor for a race. It comes in the frame of the
    /// crossing alone, out of the liquid as into it.
    #[test]
    fn a_crossing_is_stated_for_the_ring_without_a_sound() {
        for liquid in [Still, Slime, Magma] {
            for (kind, race) in [
                (EntityKind::Player, HUMAN),
                (EntityKind::Unit, HUMAN),
                (EntityKind::Unit, 0),
            ] {
                let (mut world, unit, splashes) = soundless(liquid, kind, race, 3.0);
                let case = format!("{liquid:?} {kind:?} race {race}");
                for (feet, crosses) in [(3.0, false), (0.0, true), (-0.1, false), (0.5, true)] {
                    world.get_mut::<Transform>(unit).unwrap().translation.y = feet;
                    let want = Vec::from_iter(crosses.then_some(unit));
                    assert_eq!(crossings(&mut world, splashes), want, "{case}, to {feet}");
                    let still = crossings(&mut world, splashes);
                    assert!(still.is_empty(), "{case}, unmoved at {feet}");
                }
            }
        }
    }

    /// A creature first seen waist-deep is silent, but its decision has crossed the line. One sent as
    /// swimming has not, nor has a corpse, which makes no decision.
    #[test]
    fn a_first_sight_waist_deep_is_stated_for_the_ring() {
        use move_flags::{MoveFlags, SWIMMING};
        for (kind, sent, crosses) in [
            (EntityKind::Player, MoveFlags::empty(), true),
            (EntityKind::Unit, MoveFlags::empty(), true),
            (EntityKind::Player, SWIMMING, false),
            (EntityKind::Unit, SWIMMING, false),
            (EntityKind::Corpse, MoveFlags::empty(), false),
        ] {
            let (mut world, unit, splashes) = soundless(Still, kind, HUMAN, 0.0);
            world.entity_mut(unit).insert(UnitMoveModes(sent));
            let want = Vec::from_iter(crosses.then_some(unit));
            assert_eq!(crossings(&mut world, splashes), want, "{kind:?} {sent:?}");
        }
    }

    /// The sound is the race's, for a player and a creature alike, in every kind of liquid. A race
    /// with no row has none: 0, which servers send for creatures, and one past the last.
    #[test]
    fn a_unit_splashes_with_its_races_sound() {
        for (liquid, race, want) in [
            (Still, HUMAN, Some(MEDIUM)),
            (Still, DWARF, Some(SMALL)),
            (Still, 0, None),
            (Still, 22, None),
            (Slime, HUMAN, Some(MEDIUM)),
            (Slime, 0, None),
            (Magma, HUMAN, Some(MEDIUM)),
            (Magma, 0, None),
        ] {
            for kind in [EntityKind::Player, EntityKind::Unit] {
                let Some((mut world, unit, splashes)) = liquids(liquid, kind, race, 3.0) else {
                    return;
                };
                let got = sinks(&mut world, unit, splashes);
                assert_eq!(got, Vec::from_iter(want), "{liquid:?} {kind:?} race {race}");
            }
        }
    }

    /// The sound is picked once, as the unit is made: neither a later race byte nor a morph and a
    /// mount change it.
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
            let Some((mut world, unit, splashes)) = liquids(Still, EntityKind::Player, made, 3.0)
            else {
                return;
            };
            assert!(
                !splashed(&mut world, splashes),
                "over it, with the race it was made with"
            );
            world.entity_mut(unit).insert(later);
            assert_eq!(sinks(&mut world, unit, splashes), [want]);
        }
    }

    /// Only a unit splashes: a corpse has an item where a unit has its race.
    #[test]
    fn a_corpse_does_not_splash() {
        let Some((mut world, corpse, splashes)) = waters(EntityKind::Corpse, 3.0) else {
            return;
        };
        assert!(sinks(&mut world, corpse, splashes).is_empty());
    }

    /// A player that comes into view waist-deep splashes, but not one sent as swimming, nor a
    /// creature, though it has a race.
    #[test]
    fn a_player_first_seen_in_water_splashes_and_a_creature_does_not() {
        for (kind, sent, splash) in [
            (EntityKind::Player, move_flags::MoveFlags::empty(), true),
            (EntityKind::Unit, move_flags::MoveFlags::empty(), false),
            (EntityKind::Player, move_flags::SWIMMING, false),
        ] {
            let Some((mut world, unit, splashes)) = waters(kind, 0.0) else {
                return;
            };
            world.entity_mut(unit).insert(UnitMoveModes(sent));
            assert_eq!(splashed(&mut world, splashes), splash, "{kind:?} {sent:?}");
        }
    }

    /// A unit that swims, by the mark or by the flag it was sent, crosses the line in silence and
    /// without a ring, and so does one whose second word skips the decision.
    #[test]
    fn a_swimming_unit_is_silent_through_the_system() {
        for case in ["on foot", "marked", "sent", "skips"] {
            let Some((mut world, unit, splashes)) = waters(EntityKind::Unit, 3.0) else {
                return;
            };
            assert!(!splashed(&mut world, splashes), "over the water");
            let mut e = world.entity_mut(unit);
            match case {
                "marked" => {
                    e.insert(CreatureSwimming);
                }
                "sent" => {
                    e.insert(UnitMoveModes(move_flags::SWIMMING));
                }
                "skips" => {
                    let mut body = UnitBody::default();
                    body.block.flags2 = SKIPS_SWIM_DECISION;
                    e.insert(body);
                }
                _ => {}
            }
            // Its flags change while it stands still, so the next decision finds it swimming.
            assert!(!splashed(&mut world, splashes), "{case}, unmoved");
            world.get_mut::<Transform>(unit).unwrap().translation.y = 0.0;
            let on_foot = case == "on foot";
            assert_eq!(splashed(&mut world, splashes), on_foot, "{case}");
            let crossed = world.resource::<LineCrossings>().0.contains(&unit);
            assert_eq!(crossed, on_foot, "{case}, the ring");
        }
    }

    /// With no `ChrRaces` loaded, or no fields yet, there is no race to go by.
    #[test]
    fn missing_data_is_silent() {
        for table in [false, true] {
            let Some((mut world, unit, splashes)) = waters(EntityKind::Player, 3.0) else {
                return;
            };
            let unit = if table {
                let net = NetEntity {
                    kind: EntityKind::Player,
                    display_id: None,
                    scale: 1.0,
                };
                let at = Transform::from_xyz(0.0, 3.0, 0.0);
                let bare = world.spawn((net, at)).id();
                world.run_system(splashes).unwrap();
                bare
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
            let Some((mut world, unit, splashes)) = waters(EntityKind::Player, 3.0) else {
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
            let Some((mut world, unit, splashes)) = liquids(Still, kind, HUMAN, 3.0) else {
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
