//! The water splash. The reference's per-frame water decision compares `surface − feet` against
//! `0.4·collisionHeight` and plays a positioned unit sound on a crossing in either direction,
//! waist-deep and before swimming starts at `0.75·h`, in magma and slime as in water. Wading below
//! the line makes only the footstep splashes.
//!
//! The sound is the race's ([`RaceSplashes`]), so a unit with no race, as servers send creatures,
//! crosses the line in silence.

use std::collections::HashMap;

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;

use benilla_assets::coords::bevy_to_wow;

use crate::entities::CollisionHeight;
use crate::net::{ActiveMover, NetEntity, ObjectStore};
use benilla_assets::WorldAssets;
use benilla_protocol::EntityKind;
use benilla_world::schedule::WorldStage;
use benilla_world::world_point::{Subject, WorldPoint};

use super::emote::voice_placement;
use super::kit::{play_kit_ext, KitRef, PlayExtras, SoundCategory, SoundKits, Volume};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The splash's SoundEntries id by race (`ChrRaces.dbc` `SplashSoundID`); absent when the client data
/// did not load.
#[derive(Resource)]
pub(super) struct RaceSplashes(pub(super) HashMap<u32, u32>);

/// How many splashes sound at once, over all units: the cap of the splash's sound type, 8
/// (`0x7467cd`; the cap table at `0x9f2268`).
const SPLASHES_AT_ONCE: usize = 2;

/// The splash line as a fraction of the unit's collision height, on depth below the surface from
/// the feet.
const SPLASH_DEPTH_FRAC: f32 = 0.4;

/// What [`water_splashes`] reads per unit; `WorldPoint` looks up the unit's room by entity.
type SplashQuery = (
    Entity,
    &'static NetEntity,
    &'static Transform,
    Option<&'static CollisionHeight>,
    Option<&'static ObjectStore>,
    Has<ActiveMover>,
);

/// Only units whose depth can have changed: depth is a function of pose and collision height,
/// so an unmoved unit cannot cross the line. A first frame counts as changed, so arming happens.
type SplashGate = Or<(Changed<Transform>, Changed<CollisionHeight>)>;

/// Whether a unit `h` tall with its feet at `wow` is past its splash line, in a liquid of any kind.
fn past_splash_line(world: &WorldPoint, unit: Entity, wow: [f32; 3], h: f32) -> bool {
    world
        .liquid_at(Subject::Unit(unit), wow)
        .is_some_and(|hit| hit.surface_z - wow[2] > SPLASH_DEPTH_FRAC * h)
}

/// What [`water_splashes`] keeps of a unit.
#[derive(Default)]
struct Splasher {
    /// Whether it was past its splash line; `None` until it is first seen.
    past: Option<bool>,
    /// The race byte of `UNIT_FIELD_BYTES_0` the unit was made with, which picks its sound once
    /// (`0x73feca`; `[unit+0x8f0]` has no later writer). `None` until its fields are here.
    race: Option<u8>,
}

/// Whether [`SPLASHES_AT_ONCE`] splashes sound already, whichever units made them.
fn splashes_full(out: &SoundOutput, splashes: &RaceSplashes) -> bool {
    let is_splash = |kit: u32| splashes.0.values().any(|&splash| splash == kit);
    out.channels.iter().filter(|c| is_splash(c.kit)).count() >= SPLASHES_AT_ONCE
}

/// Where a unit's splash plays, and how: the active mover's own is flat at 0.65 with the listener on
/// the character (`0x74675a`-`0x7467a5`, `0x7467b7`-`0x7467c6`).
fn splash_play(
    unit: Entity,
    at: Vec3,
    own: bool,
    config: &SoundConfig,
) -> (Option<Vec3>, PlayExtras) {
    let (pos, scale) = voice_placement(own, config.listener_at_character, at);
    let extras = PlayExtras {
        source: Some(unit),
        volume_mult: Volume(scale),
        ..default()
    };
    (pos, extras)
}

/// Play the water splash on a unit's `0.4·h` depth-line crossing, in either direction.
fn water_splashes(
    units: Query<SplashQuery, (With<NetEntity>, SplashGate)>,
    world: WorldPoint,
    splashes: Option<Res<RaceSplashes>>,
    mut splashers: Local<EntityHashMap<Splasher>>,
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
    for (entity, net, transform, collision, store, own) in &units {
        // Only a unit has the race byte: a corpse keeps an item there.
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        let wow = bevy_to_wow(transform.translation);
        // `None` only before the stamp runs; the constructor default covers it, as in the
        // reference.
        let h = collision.copied().unwrap_or_default().0;
        // By the unit's room claim, so a lake overhead does not splash a unit dry beneath it.
        let submerged = past_splash_line(&world, entity, wow, h);
        let splasher = splashers.entry(entity).or_default();
        if let (None, Some(store)) = (splasher.race, store) {
            splasher.race = Some(store.0.unit_race().unwrap_or(0));
        }
        // Any crossing splashes; a first-seen unit arms silently.
        let was = splasher.past.replace(submerged);
        if was.is_none_or(|w| w == submerged) {
            continue;
        }
        // A race with no `ChrRaces` row has no sound (`0x73fed6`), whatever the unit's kind or model.
        let Some((race, splashes)) = splasher.race.zip(splashes.as_deref()) else {
            continue;
        };
        let Some(&kit) = splashes.0.get(&u32::from(race)) else {
            continue;
        };
        // The unit's own last splash holds nothing back (`0x746720` asks for no handle), so a jump's
        // quick double crossing splashes twice.
        if !splashes_full(&out, splashes) {
            let (pos, extras) = splash_play(entity, transform.translation, own, &config);
            if let Err(e) = play_kit_ext(
                &mut kits,
                &assets,
                &mut out,
                &config,
                listener,
                KitRef::Id(kit),
                pos,
                SoundCategory::Sfx,
                extras,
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

    /// Our own splash is flat at 0.65 while the listener is at the character; without that, or for
    /// another unit, it plays in full where the unit is.
    #[test]
    fn our_own_splash_is_flat_and_quieter_with_the_listener_at_the_character() {
        let (unit, at) = (Entity::PLACEHOLDER, Vec3::X);
        for (own, listener_at_character, pos, scale) in [
            (true, true, None, 0.65),
            (true, false, Some(at), 1.0),
            (false, true, Some(at), 1.0),
        ] {
            let config = SoundConfig {
                listener_at_character,
                ..default()
            };
            let (got, extras) = splash_play(unit, at, own, &config);
            assert_eq!((got, extras.volume_mult.0), (pos, scale));
            assert_eq!(extras.source, Some(unit));
        }
    }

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

    /// The splash system over the install's sounds, with a unit of the default height, about 2 yd,
    /// 2 yd over a liquid of kind `liquid`.
    fn liquids(
        liquid: benilla_formats::LiquidKind,
        kind: EntityKind,
        race: u8,
    ) -> Option<(World, Entity, SystemId)> {
        let data = benilla_formats::wow_data_or_skip!(None);
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let mut world = World::new();
        benilla_world::world_point::init_world_point_resources(&mut world);
        benilla_world::liquid::lay_square_for_tests(&mut world, liquid, 1.0);
        let kits = benilla_formats::load_race_splash_sounds(&mut chain).expect("ChrRaces");
        world.insert_resource(RaceSplashes(kits));
        super::super::deviceless_rig(&mut world, chain);
        let net = NetEntity {
            kind,
            display_id: None,
            scale: 1.0,
        };
        let at = Transform::from_xyz(0.0, 3.0, 0.0);
        let unit = world.spawn((net, at, of_race(race))).id();
        let splashes = world.register_system(water_splashes);
        world.run_system(splashes).unwrap();
        assert!(opened(&world).is_empty(), "over it");
        Some((world, unit, splashes))
    }

    /// Which of the two splashes were ever played.
    fn opened(world: &World) -> Vec<u32> {
        let kits = world.resource::<SoundKits>();
        [SMALL, MEDIUM]
            .into_iter()
            .filter(|&kit| kits.opened(kit))
            .collect()
    }

    /// Puts the unit on the bed, 1 yd deep, and says which splashes were played.
    fn sinks(world: &mut World, unit: Entity, splashes: SystemId) -> Vec<u32> {
        world.get_mut::<Transform>(unit).unwrap().translation.y = 0.0;
        world.run_system(splashes).unwrap();
        opened(world)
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
                let Some((mut world, unit, splashes)) = liquids(liquid, kind, race) else {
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
            let Some((mut world, unit, splashes)) = liquids(Still, EntityKind::Player, made) else {
                return;
            };
            world.entity_mut(unit).insert(later);
            assert_eq!(sinks(&mut world, unit, splashes), [want]);
        }
    }

    /// Only a unit splashes: a corpse has an item where a unit has its race.
    #[test]
    fn a_corpse_does_not_splash() {
        let Some((mut world, corpse, splashes)) = liquids(Still, EntityKind::Corpse, HUMAN) else {
            return;
        };
        assert!(sinks(&mut world, corpse, splashes).is_empty());
    }

    /// With no `ChrRaces` loaded, or no fields yet, there is no race to go by.
    #[test]
    fn missing_data_is_silent() {
        for table in [false, true] {
            let Some((mut world, unit, splashes)) = liquids(Still, EntityKind::Player, HUMAN)
            else {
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
            let Some((mut world, unit, splashes)) = liquids(Still, EntityKind::Player, HUMAN)
            else {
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
}
