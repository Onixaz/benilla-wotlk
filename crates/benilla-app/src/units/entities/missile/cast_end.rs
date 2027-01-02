//! What a cast's end does to its missiles already flying: a failure fizzles them (`0x7feefb` ->
//! `0x6ff250`), our own cast's GO re-times them (`0x80f5df` -> `0x6ff210`).

use bevy::prelude::*;

use super::Missile;
use crate::units::creature_anim::{MissileRelease, ReleaseKind};

/// How long a fizzled missile takes to fade out and end (`0x6ff28d`).
const FIZZLE_SECS: f32 = 0.5;

/// Marks the missiles in flight a cast's end names, ahead of their step.
pub(in crate::units::entities) fn end_cast_missiles(
    mut releases: MessageReader<MissileRelease>,
    mut missiles: Query<&mut Missile>,
) {
    for release in releases.read() {
        for mut m in &mut missiles {
            // Only a trajectory missile carries the cast count a later packet names it by.
            let Some(cast_id) = m.flight.as_ref().map(|f| f.cast_id) else {
                continue;
            };
            match release.kind {
                // A second failure keeps the first one's deadline (`0x6ff27f`).
                ReleaseKind::Clear {
                    cast_count,
                    spell_id,
                } if m.caster == release.caster
                    && cast_id == cast_count
                    && m.spell_id == spell_id
                    && m.fizzle.is_none() =>
                {
                    debug!(
                        "missile: spell {spell_id} count {cast_count} fizzles, {:.3} s short",
                        m.arrive_in
                    );
                    m.fizzle = Some(FIZZLE_SECS);
                }
                // By the count alone, another caster's missile of that count too (`0x6ff226`);
                // only an arc is re-timed (`0x6ff13c`).
                ReleaseKind::Retime { cast_id: id, delay } if cast_id == id => {
                    let (left, spell_id) = (m.arrive_in, m.spell_id);
                    if let Some(arc) = m.flight.as_mut().and_then(|f| f.arc.as_mut()) {
                        debug!(
                            "missile: spell {spell_id} count {id} re-timed to {delay:.3} s, {left:.3} s left"
                        );
                        arc.retime(delay, left);
                    }
                }
                _ => {}
            }
        }
    }
}

impl Missile {
    /// A re-timed arc's deadline for this step (`0x701719`).
    pub(super) fn ease_retime(&mut self, dt: f32) {
        let eased = self.flight.as_mut().and_then(|f| f.arc.as_mut());
        if let Some((left, total)) = eased.and_then(|a| a.ease(dt)) {
            self.arrive_in = left + dt;
            self.flight_time = total;
        }
    }

    /// A step of a fizzle's fade: the model's alpha is the share of it left, and `true` ends the
    /// flight, with no arrival (`0x701cf8`).
    pub(super) fn fade_out(&mut self, entity: Entity, dt: f32, commands: &mut Commands) -> bool {
        let Some(left) = self.fizzle.as_mut() else {
            return false;
        };
        *left -= dt;
        if *left <= 0.0 {
            debug!("missile: spell {} fizzled out", self.spell_id);
            return true;
        }
        commands
            .entity(entity)
            .insert(benilla_world::model_fade::ModelFade(*left / FIZZLE_SECS));
        false
    }
}
