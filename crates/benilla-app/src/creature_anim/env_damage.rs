//! Environmental-damage feedback: the fall dust puff, fired by two independent sources as in the
//! reference. `SMSG_ENVIRONMENTALDAMAGELOG` plays its damage type's kit on the victim and no sound;
//! the landing predictor, run for every mover, plays the wound vocal ([`crate::sound`]) and
//! re-fires the fall kit at once ([`hard_landing_dust`]), so a damaging fall puffs twice.

use bevy::prelude::*;

use benilla_assets::{LockRecover, WorldAssets};

/// `EnvironmentalDamage.dbc`'s six damage-type kits; absent, no environmental kit plays.
#[derive(Resource)]
pub(crate) struct EnvDamageTable(pub(crate) benilla_formats::EnvironmentalDamageTable);

/// Load the table off the patch chain at startup.
pub(super) fn load_env_damage_table(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_environmental_damage(&mut chain)
    };
    match loaded {
        Ok(table) => commands.insert_resource(EnvDamageTable(table)),
        Err(e) => {
            warn!("anim: EnvironmentalDamage.dbc failed to load (no fall-damage dust): {e:#}")
        }
    }
}

/// The hard-landing floor, 13.0 yd of fall height (`0xa349f4`); below it only the land sound
/// plays. The server damages only from 14.57 yd (vmangos `Player.cpp:20968`), so a shorter hard
/// landing grunts and puffs with no damage packet.
pub(crate) const HARD_LANDING_DESCENT: f32 = 13.0;
/// The fall height from which even a dead or ghost body lands hard (`0xa349f8`).
const HARD_FOR_THE_DEAD: f64 = 70.0;

/// Whether the unit the client controls lands hard (`0x73d3fd`–`0x73d43b`): never on a soft
/// landing ([`benilla_movement::block::MoveBlock::lands_soft`]); past 70 yd always; past 13 yd
/// unless it is dead or a ghost.
pub(crate) fn lands_hard(drop: f64, soft: bool, dead_or_ghost: bool) -> bool {
    !soft
        && (drop >= HARD_FOR_THE_DEAD || (drop > f64::from(HARD_LANDING_DESCENT) && !dead_or_ghost))
}

/// A hard landing: the predictor's dust, and its grunt when `voiced`.
#[derive(Message, Clone, Copy)]
pub(crate) struct HardLanding {
    pub(crate) entity: Entity,
    /// Fall height in yd, from the fall's highest point.
    pub(crate) descent: f32,
    /// The grunt plays: a living body, and for a player one without `PLAYER_FLAGS` `0x4000`
    /// (`0x73d441`–`0x73d46a`).
    pub(crate) voiced: bool,
}

/// The predictor's dust leg: it re-fires the damage-type-2 kit, with damage 0, at the landing
/// frame.
pub(super) fn hard_landing_dust(
    mut landings: MessageReader<HardLanding>,
    table: Option<Res<EnvDamageTable>>,
    mut seq: ResMut<super::PlaySeq>,
    mut pushes: MessageWriter<super::KitPush>,
) {
    for l in landings.read() {
        // Type 2, fall: the predictor's only type.
        if let Some(kit_id) = table.as_ref().and_then(|t| t.0.kit_id(2)) {
            debug!(
                "anim: hard landing ({:.1} yd) → predicted dust kit {kit_id}",
                l.descent
            );
            // The damage handler's kit play, stage 0 (`0x755365`).
            pushes.write(super::KitPush {
                entity: l.entity,
                kit_id,
                seq: seq.next(),
                stage: 0,
            });
        }
    }
}

/// A flyer bumps the map's flight ceiling: its cry ([`crate::sound`]).
#[derive(Message, Clone, Copy)]
pub(crate) struct CeilingBump(pub(crate) Entity);

/// How far under the ceiling the top of a flyer bumps it (`0xa4040c`), in yards.
const CEILING_CLEARANCE: f32 = 2.0;
/// The one wait of every unit's bumps (`0x73a8cc`, `0x73aa45`).
const BUMP_WAIT: std::time::Duration = std::time::Duration::from_millis(2000);

/// What moves a unit, as [`super::select::unify`] reads it, and its height.
type Flyer = (
    Entity,
    &'static Transform,
    Option<&'static super::MovementState>,
    Option<&'static crate::net::RemoteMotion>,
    Option<&'static crate::net::Spline>,
    Option<&'static crate::net::UnitMoveModes>,
    Option<&'static crate::entities::CollisionHeight>,
);

/// The flight ceiling's bump (`0x73a890`, from a moving unit's update at `0x73ab75`): the anim 45
/// (`0x73a959`), a wound flinch (`0x73a962`) and the cry (`0x73a98c`).
pub(super) fn bump_flight_ceiling(
    time: Res<Time>,
    map: Option<Res<benilla_world::terrain_stream::FacetMap>>,
    flyers: Query<Flyer, With<crate::net::NetEntity>>,
    vehicles: super::driver::VehicleAnims,
    mut next: Local<Option<std::time::Duration>>,
    mut seq: ResMut<super::PlaySeq>,
    mut out: (
        MessageWriter<super::EmoteAnim>,
        MessageWriter<super::KeyWound>,
        MessageWriter<CeilingBump>,
    ),
) {
    use super::move_flags::{CAN_FLY, FLYING, INTEGRATED};
    let Some(map) = map else { return };
    let now = time.elapsed();
    if next.is_some_and(|next| now < next) {
        return;
    }
    for (entity, at, movement, remote, spline, modes, height) in &flyers {
        let flags = super::select::unify(movement, remote, spline, None, false, modes).flags;
        let moves = spline.is_some() || flags.intersects(INTEGRATED);
        if !flags.contains(CAN_FLY | FLYING) || !moves {
            continue;
        }
        // The first flyer starts the wait (`0x73a8b9`).
        if next.is_none() {
            *next = Some(now + BUMP_WAIT);
            return;
        }
        let [x, y, z] = benilla_assets::coords::bevy_to_wow(at.translation);
        let top = z + height.copied().unwrap_or_default().0;
        let ceiling = benilla_movement::map::flight_ceiling(&*map, x, y);
        if !ceiling.is_some_and(|c| c - CEILING_CLEARANCE < top) {
            continue;
        }
        // A vehicle's own anims keep these two off, not the cry (`0x73a951`).
        if !vehicles.outrank(entity) {
            out.0.write(super::EmoteAnim {
                entity,
                anim_id: 45,
                seq: seq.next(),
                via_player: false,
                play: default(),
            });
            out.1.write(super::KeyWound { entity });
        }
        out.2.write(CeilingBump(entity));
        *next = Some(now + BUMP_WAIT);
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::lands_hard;

    #[test]
    fn a_landing_is_hard_past_thirteen_yards_and_for_the_dead_past_seventy() {
        assert!(!lands_hard(13.0, false, false), "13 yd itself is soft");
        assert!(lands_hard(13.01, false, false));
        assert!(
            !lands_hard(69.9, false, true),
            "the dead land soft below 70 yd"
        );
        assert!(lands_hard(70.0, false, true), "and hard from 70 yd");
        assert!(!lands_hard(500.0, true, false), "a soft landing never is");
    }
    /// A moving flyer whose top is within 2 yd of the ceiling bumps it (`0x73a926`), the first 2 s
    /// after any flyer's first update (`0x73a8cc`) and then once in 2 s (`0x73aa45`).
    #[test]
    fn a_flyer_bumps_the_flight_ceiling_every_two_seconds() {
        use crate::creature_anim::move_flags as f;
        let flies = f::CAN_FLY | f::FLYING;
        for (flags, z, bumps) in [
            (flies | f::FORWARD, 97.0, true),
            (flies | f::FORWARD, 95.0, false),
            (flies, 97.0, false),
            (f::CAN_FLY | f::FORWARD, 97.0, false),
        ] {
            let mut world = bump_world();
            flyer(&mut world, flags, z);
            let bump = world.register_system(super::bump_flight_ceiling);
            let got = [0, 1999, 2000, 3999, 4000].map(|ms| bump_at(&mut world, bump, ms));
            let want = [false, false, bumps, false, bumps].map(|b| [usize::from(b); 3]);
            assert_eq!(got, want, "{flags:?} at {z}");
        }
    }

    /// A map whose flight ceiling is 100 yd.
    fn bump_world() -> super::World {
        use super::*;
        use benilla_world::terrain_stream::{FacetMap, FacetModels};
        struct NoModels;
        impl FacetModels for NoModels {
            fn m2(&self, _: &str) -> Option<std::sync::Arc<benilla_movement::doodad::Model>> {
                None
            }
            fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
                None
            }
        }
        let mut world = World::new();
        let mut map = FacetMap::new(false, |_, _| true);
        let bounds = Some([[100; 9], [0; 9]]);
        map.insert_tile(31, 31, &[], &[], &[], bounds, &NoModels);
        world.insert_resource(map);
        world.init_resource::<crate::creature_anim::PlaySeq>();
        world.init_resource::<Messages<crate::creature_anim::EmoteAnim>>();
        world.init_resource::<Messages<crate::creature_anim::KeyWound>>();
        world.init_resource::<Messages<CeilingBump>>();
        world
    }

    /// A unit 2 yd tall at height `z`, moving as `flags` say.
    fn flyer(
        world: &mut super::World,
        flags: crate::creature_anim::move_flags::MoveFlags,
        z: f32,
    ) -> super::Entity {
        use super::*;
        let net = crate::net::NetEntity {
            kind: benilla_protocol::EntityKind::Player,
            display_id: None,
            scale: 1.0,
        };
        let at = benilla_assets::coords::wow_to_bevy([100.0, 100.0, z]);
        let movement = crate::creature_anim::MovementState { flags, ..default() };
        let height = crate::entities::CollisionHeight(2.0);
        let unit = (net, Transform::from_translation(at), movement, height);
        world.spawn(unit).id()
    }

    /// The anims, flinches and cries of the bump's run at `ms`.
    fn bump_at(world: &mut super::World, bump: bevy::ecs::system::SystemId, ms: u64) -> [usize; 3] {
        use super::*;
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_millis(ms));
        world.insert_resource(time);
        world.run_system(bump).unwrap();
        fn sent<M: Message>(world: &mut World) -> usize {
            world.resource_mut::<Messages<M>>().drain().count()
        }
        [
            sent::<crate::creature_anim::EmoteAnim>(world),
            sent::<crate::creature_anim::KeyWound>(world),
            sent::<CeilingBump>(world),
        ]
    }

    /// A vehicle whose own anims outrank keeps anim 45 and the flinch off, and still cries
    /// (`0x73a951`).
    #[test]
    fn a_vehicles_own_anims_keep_the_bumps_anim_off() {
        use super::*;
        use crate::creature_anim::{move_flags as f, CastHold};
        use crate::vehicle::{Vehicle, VehicleBodyAnim, VehicleSeatLoop, VehicleTables};
        const RANKS: u32 = 7;
        const PLAIN: u32 = 8;
        const ROWLESS: u32 = 9;
        let mut rows = benilla_formats::VehicleCatalog::default();
        for (id, flags) in [(RANKS, 0x1_0000), (PLAIN, 0)] {
            let row = benilla_formats::VehicleRec {
                id,
                flags,
                ..default()
            };
            rows.vehicles.insert(id, row);
        }
        let tables = VehicleTables::of_catalog(rows);
        let hold = CastHold {
            anim_id: 51,
            spell_id: 1,
            ranged: false,
            start_anim: None,
            seq: 0,
            play: default(),
        };
        type Arm = fn(&mut EntityWorldMut, CastHold);
        let none: Arm = |_, _| {};
        let casts: Arm = |e, hold| {
            e.insert(hold);
        };
        let seated: Arm = |e, _| {
            e.insert(VehicleSeatLoop(vec![(0, 9)]));
        };
        let boarded: Arm = |e, _| {
            e.insert(VehicleBodyAnim(9));
        };
        for (what, id, arm, anim) in [
            ("idle", RANKS, none, true),
            ("casting", RANKS, casts, false),
            ("casting without the flag", PLAIN, casts, true),
            ("a seat's loop", PLAIN, seated, false),
            ("a seat's change", PLAIN, boarded, false),
            ("without a record", ROWLESS, seated, true),
        ] {
            let mut world = bump_world();
            world.insert_resource(tables.clone());
            let unit = flyer(&mut world, f::CAN_FLY | f::FLYING | f::FORWARD, 97.0);
            let raw_facing = 0.0;
            world.entity_mut(unit).insert(Vehicle { id, raw_facing });
            let bump = world.register_system(bump_flight_ceiling);
            assert_eq!(bump_at(&mut world, bump, 0), [0; 3]);
            arm(&mut world.entity_mut(unit), hold);
            let shown = usize::from(anim);
            assert_eq!(bump_at(&mut world, bump, 2000), [shown, shown, 1], "{what}");
        }
    }
}
