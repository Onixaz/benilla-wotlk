//! Where a unit stands while it rides a vehicle, read live off the vehicle's own place: a seated
//! unit's `Transform` follows its vehicle's only in the world update, behind the layer update.

use bevy::prelude::*;

use super::passenger::{SeatRecord, Transit};
use super::ride::RideFrames;
use super::transit::blend;
use super::{Passenger, VehicleTables};

/// Units' places, each through what it rides.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct UnitPlaces<'w, 's> {
    frames: RideFrames<'w, 's>,
    #[allow(clippy::type_complexity)] // a passenger's state and its motion, one read
    passengers: Query<
        'w,
        's,
        (
            &'static Passenger,
            Option<&'static Transit>,
            Option<&'static SeatRecord>,
        ),
    >,
    tables: Res<'w, VehicleTables>,
    time: Res<'w, Time<Real>>,
}

impl UnitPlaces<'_, '_> {
    /// The unit's position (`0x717fc0`): its own on what it rides, up the chain of vehicles.
    pub(crate) fn position(&self, entity: Entity) -> Option<Vec3> {
        Some(self.frames.of(entity)?.0)
    }

    /// A passenger's place through its enter and exit (`0x7482a0`): held where it stood in the two
    /// pre-delays (`0x7482c0`), from there to its position by the motion's blend in the two motions
    /// (`0x74830e`), its position once seated (`0x7483b5`) and for any other unit (`0x7483cb`).
    pub(crate) fn shown(&self, entity: Entity) -> Option<Vec3> {
        let now = self.position(entity)?;
        let Ok((p, Some(t), record)) = self.passengers.get(entity) else {
            return Some(now);
        };
        let Some(start) = t.from else {
            return Some(now);
        };
        let stood = start.stood_now(
            |unit| self.position(self.frames.held(unit)?),
            |object| self.frames.frame(object),
        );
        Some(match p.state {
            1 | 4 => stood,
            2 | 5 => stood.lerp(now, self.blend(p, t, record)),
            _ => now,
        })
    }

    /// The motion's blend as the last passengers' walk left it (`0x747d70` at `0x74b0fc`): the walk
    /// runs behind the layer update, so this frame's step reads the last frame's.
    fn blend(&self, p: &Passenger, t: &Transit, record: Option<&SeatRecord>) -> f32 {
        let Some(end) = t.end_s else {
            return 0.0; // the walk has not timed it yet (`0x747d7f`)
        };
        let walked = self.time.elapsed_secs_f64() - self.time.delta_secs_f64();
        let total = (end - t.start_s) as f32;
        let linear = if total < 0.0001 {
            1.0
        } else {
            (walked - t.start_s) as f32 / total
        };
        // No seat row, no blend (`0x747d79`).
        record
            .and_then(|r| r.seat(&self.tables))
            .map_or(0.0, |seat| blend(seat, p.state == 2, linear))
    }
}

#[cfg(test)]
#[path = "place_tests.rs"]
mod tests;
