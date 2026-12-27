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
        out.0.write(super::EmoteAnim {
            entity,
            anim_id: 45,
            seq: seq.next(),
            via_player: false,
            play: default(),
        });
        out.1.write(super::KeyWound { entity });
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
        use super::*;
        use crate::creature_anim::{move_flags as f, EmoteAnim, KeyWound, MovementState, PlaySeq};
        use benilla_world::terrain_stream::{FacetMap, FacetModels};
        use std::time::Duration;
        struct NoModels;
        impl FacetModels for NoModels {
            fn m2(&self, _: &str) -> Option<std::sync::Arc<benilla_movement::doodad::Model>> {
                None
            }
            fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
                None
            }
        }
        let flies = f::CAN_FLY | f::FLYING;
        for (flags, z, bumps) in [
            (flies | f::FORWARD, 97.0, true),
            (flies | f::FORWARD, 95.0, false),
            (flies, 97.0, false),
            (f::CAN_FLY | f::FORWARD, 97.0, false),
        ] {
            let mut world = World::new();
            let mut map = FacetMap::new(false, |_, _| true);
            let bounds = Some([[100; 9], [0; 9]]);
            map.insert_tile(31, 31, &[], &[], &[], bounds, &NoModels);
            world.insert_resource(map);
            world.init_resource::<PlaySeq>();
            world.init_resource::<Messages<EmoteAnim>>();
            world.init_resource::<Messages<KeyWound>>();
            world.init_resource::<Messages<CeilingBump>>();
            let net = crate::net::NetEntity {
                kind: benilla_protocol::EntityKind::Player,
                display_id: None,
                scale: 1.0,
            };
            let at = benilla_assets::coords::wow_to_bevy([100.0, 100.0, z]);
            let movement = MovementState { flags, ..default() };
            let height = crate::entities::CollisionHeight(2.0);
            world.spawn((net, Transform::from_translation(at), movement, height));
            let bump = world.register_system(bump_flight_ceiling);
            let mut got = Vec::new();
            for ms in [0, 1999, 2000, 3999, 4000] {
                let mut time = Time::<()>::default();
                time.advance_by(Duration::from_millis(ms));
                world.insert_resource(time);
                world.run_system(bump).unwrap();
                let anims = world.resource_mut::<Messages<EmoteAnim>>().drain().count();
                let wounds = world.resource_mut::<Messages<KeyWound>>().drain().count();
                let cries = world
                    .resource_mut::<Messages<CeilingBump>>()
                    .drain()
                    .count();
                assert_eq!([anims, wounds], [cries; 2]);
                got.push(cries == 1);
            }
            assert_eq!(got, [false, false, bumps, false, bumps], "{flags:?} at {z}");
        }
    }
}
