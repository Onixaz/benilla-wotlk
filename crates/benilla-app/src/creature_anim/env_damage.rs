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
}
