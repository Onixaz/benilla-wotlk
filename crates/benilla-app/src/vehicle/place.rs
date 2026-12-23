//! Where a unit stands while it rides a vehicle, read live off the vehicle's own place: a seated
//! unit's `Transform` follows its vehicle's only in the world update, behind the layer update.

use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;

use benilla_assets::coords::wow_to_bevy;
use benilla_protocol::{SessionEvent, SessionEventKind};

use crate::net::{GuidIndex, NetHandlerApp};
use crate::transport::TransportRider;

use super::passenger::{is_vehicle_transport, Transit, TransitWait};
use super::transit::blend;
use super::{Passenger, Vehicle, VehicleTables, SEATED};

/// Where a unit stood as an enter or exit state began (`0x748b4a`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stood {
    at: Vec3,
    /// What that place goes along with, 0 for nothing (`0x748ad8`).
    on: u64,
    /// Its place off `on`, once the passengers' walk has taken it (`0x74ad9e`, bit 0x1 at
    /// `0x74a210`).
    off: Option<Vec3>,
}

/// What a unit rode before a packet changed it, until [`super::passenger`] takes the change: a state
/// begins ahead of the new transport's store (`0x6ec50c`, `0x6ea269`), and a move held for the
/// vehicle's anim has changed nothing yet (`0x74c040`).
#[derive(Component)]
pub(crate) struct RodeBefore {
    /// The ride it still stands on.
    ride: Option<TransportRider>,
    /// Its transport ahead of the last change its passenger was told of (`0x748ad3`), 0 for none.
    last: u64,
    /// What that change went to, 0 for nothing and for a vehicle not held (`0x74cfd9`).
    to: u64,
}

/// Keeps `old` as `unit`'s ride ahead of a change to `new`, a transport and seat: only a real change
/// (`0x6ec414`-`0x6ec424`, `0x6ea1ea`-`0x6ea1f6`) its passenger is told of, with a vehicle or player
/// on either side (`0x6ec4a1`-`0x6ec4f9`, `0x6ea1fc`-`0x6ea256`).
fn keep(world: &mut World, unit: Entity, old: Option<TransportRider>, new: Option<(u64, i8)>) {
    if old.map(|r| (r.transport_guid, r.seat)) == new {
        return;
    }
    let last = old.map_or(0, |r| r.transport_guid);
    let on = new.map_or(0, |(on, _)| on);
    let lost = is_vehicle_transport(on) && !world.resource::<GuidIndex>().0.contains_key(&on);
    let to = if lost { 0 } else { on };
    let Ok(mut unit) = world.get_entity_mut(unit) else {
        return;
    };
    if unit.contains::<TransitWait>() {
        // The move waited on is dropped for this one (`0x74c052`), and never changed the ride.
        if let Some(mut before) = unit.get_mut::<RodeBefore>() {
            before.to = to;
        }
        return;
    }
    if !is_vehicle_transport(last) && !is_vehicle_transport(on) {
        return;
    }
    let on_vehicle = match unit.get::<RodeBefore>() {
        Some(before) => is_vehicle_transport(before.to),
        None => unit.get::<Passenger>().is_some_and(|p| p.state <= SEATED),
    };
    if lost && !on_vehicle {
        return; // no vehicle to leave for one not held (`0x74cfe3`, `0x74cfeb`)
    }
    if let Some(mut before) = unit.get_mut::<RodeBefore>() {
        (before.last, before.to) = (last, to);
    } else {
        unit.insert(RodeBefore {
            ride: old,
            last,
            to,
        });
    }
}

/// [`TransportRider`]'s hook for a unit that rode nothing.
pub(crate) fn ride_began(mut world: DeferredWorld, ctx: HookContext) {
    keep_after(&mut world, ctx.entity, None);
}

/// [`TransportRider`]'s hook for a ride written over or taken off.
pub(crate) fn ride_left(mut world: DeferredWorld, ctx: HookContext) {
    let old = world.get::<TransportRider>(ctx.entity).copied();
    keep_after(&mut world, ctx.entity, old);
}

/// [`keep`] once the change is in, against the ride it left.
fn keep_after(world: &mut DeferredWorld, unit: Entity, old: Option<TransportRider>) {
    world.commands().queue(move |world: &mut World| {
        let new = world.get::<TransportRider>(unit);
        let new = new.map(|r| (r.transport_guid, r.seat));
        keep(world, unit, old, new);
    });
}

/// Registered ahead of the object layer, whose monster move writes a riding unit's new transport
/// over the old in place (`0x73c926`).
pub(crate) fn keep_rides(app: &mut App) {
    app.net_handler(SessionEventKind::MonsterMove, on_monster_move);
}

fn on_monster_move(
    In(ev): In<SessionEvent>,
    mut commands: Commands,
    index: Res<GuidIndex>,
    riders: Query<&TransportRider>,
) {
    let SessionEvent::MonsterMove {
        guid,
        transport: Some(on),
        seat,
        ..
    } = ev
    else {
        return;
    };
    let Some(&unit) = index.0.get(&guid) else {
        return;
    };
    if let Ok(&old) = riders.get(unit) {
        commands.queue(move |world: &mut World| keep(world, unit, Some(old), Some((on, seat))));
    }
}

/// What a unit's place is read from.
type Riding = (
    &'static Transform,
    Option<&'static TransportRider>,
    Option<&'static Passenger>,
    Option<&'static Transit>,
    Option<&'static RodeBefore>,
);

/// What the unit's state still has it on: the ride a change not taken yet left, else its own.
fn ridden<'a>(
    rider: Option<&'a TransportRider>,
    before: Option<&'a RodeBefore>,
) -> Option<&'a TransportRider> {
    before.map_or(rider, |b| b.ride.as_ref())
}

/// Units' places, each through what it rides.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct UnitPlaces<'w, 's> {
    units: Query<'w, 's, Riding>,
    vehicles: Query<'w, 's, &'static Vehicle>,
    index: Res<'w, GuidIndex>,
    tables: Res<'w, VehicleTables>,
    time: Res<'w, Time<Real>>,
}

impl UnitPlaces<'_, '_> {
    /// The unit's position (`0x717fc0`): its own on what it rides, up the chain of vehicles
    /// (`0x717ec0`), each turned to its facing and none scaling. A boat's rider is composed already.
    pub(crate) fn position(&self, entity: Entity) -> Option<Vec3> {
        let (mut frame, rider, .., before) = self.units.get(entity).ok()?;
        let mut rider = ridden(rider, before);
        let mut on = Vec3::ZERO;
        for _ in 0..8 {
            let up = rider
                .filter(|r| is_vehicle_transport(r.transport_guid))
                .and_then(|r| Some((r, self.units.get(self.entity(r.transport_guid)?).ok()?)));
            let Some((r, (up_frame, up_rider, .., up_before))) = up else {
                break;
            };
            on = wow_to_bevy(r.local_pos) + Quat::from_rotation_y(r.local_orientation) * on;
            (frame, rider) = (up_frame, ridden(up_rider, up_before));
        }
        let yaw = frame.rotation.to_euler(EulerRot::YXZ).0;
        Some(frame.translation + Quat::from_rotation_y(yaw) * on)
    }

    /// A passenger's place through its enter and exit (`0x7482a0`): held where it stood in the two
    /// pre-delays (`0x7482c0`), from there to its position by the motion's blend in the two motions
    /// (`0x74830e`), its position once seated (`0x7483b5`) and for any other unit (`0x7483cb`).
    pub(crate) fn shown(&self, entity: Entity) -> Option<Vec3> {
        let (own, _, passenger, transit, _) = self.units.get(entity).ok()?;
        let Some(p) = passenger else {
            return Some(own.translation);
        };
        let now = self.position(entity)?;
        let Some((t, stood)) = transit.and_then(|t| Some((t, self.stood(t.stood?)))) else {
            return Some(now);
        };
        Some(match p.state {
            1 | 4 => stood,
            2 | 5 => stood.lerp(now, self.blend(p, t)),
            _ => now,
        })
    }

    /// Where `entity` stands as a change of ride begins `p`'s state (`0x748b4a`), and what that goes
    /// along with: for the two pre-delays its transport ahead of the change (`0x748ad3`), for a motion
    /// what it changed to (`0x748ac0`-`0x748ac9`), a boarder's vehicle and nothing for a leaver, whose
    /// seat's row a boat takes (`0x74b266`).
    pub(super) fn begin(&self, entity: Entity, p: &Passenger) -> Option<Stood> {
        let on = match p.state {
            1 | 4 => match self.units.get(entity).ok()?.4 {
                Some(before) => before.last,
                None => self.own(entity),
            },
            2 => p.vehicle,
            _ => 0,
        };
        self.stand(entity, on)
    }

    /// The same as a pre-delay's end begins its motion: along with the unit's own transport
    /// (`0x74afb1`, `0x74b025`), which a move held for the vehicle's anim has not changed.
    pub(super) fn go_on(&self, entity: Entity) -> Option<Stood> {
        self.stand(entity, self.own(entity))
    }

    fn stand(&self, entity: Entity, on: u64) -> Option<Stood> {
        let at = self.position(entity)?;
        Some(Stood { at, on, off: None })
    }

    /// The unit's own transport (`0x6e6f70`), 0 for none.
    fn own(&self, entity: Entity) -> u64 {
        let unit = self.units.get(entity).ok();
        let ride = unit.and_then(|(_, rider, .., before)| ridden(rider, before));
        ride.map_or(0, |r| r.transport_guid)
    }

    /// The change left its seat for a transport that is no vehicle, which clears the seat's row
    /// (`0x74b219`, `0x74b266`); a change to nothing keeps it (`0x74b213`).
    pub(super) fn seat_row_cleared(&self, entity: Entity) -> bool {
        let before = self.units.get(entity).ok().and_then(|unit| unit.4);
        before.is_some_and(|b| b.to != 0 && !is_vehicle_transport(b.to))
    }

    /// `s` with its place off what it goes along with, taken by the passengers' walk (`0x74ad9e`);
    /// off nothing held it is zero (`0x74a367`). `None` when it has one (`0x74af82`).
    pub(super) fn carry(&self, s: Stood) -> Option<Stood> {
        if s.off.is_some() {
            return None;
        }
        let off = self.entity(s.on).and_then(|on| self.off(s.on, on, s.at));
        let off = Some(off.unwrap_or(Vec3::ZERO));
        Some(Stood { off, ..s })
    }

    /// `at` off the unit `on`, unturned (`0x74a2ab`-`0x74a2df`), or in a transport's own frame
    /// (`0x74a343`).
    fn off(&self, guid: u64, on: Entity, at: Vec3) -> Option<Vec3> {
        if is_vehicle_transport(guid) {
            return Some(at - self.position(on)?);
        }
        let deck = self.units.get(on).ok()?.0;
        Some(deck.rotation.inverse() * (at - deck.translation))
    }

    /// Where it stood: in the world until the walk has its place off `on` (`0x7482e9`, `0x748390`)
    /// and with `on` nothing or gone (`0x747f1d`), else carried by it (`0x747e90`).
    fn stood(&self, s: Stood) -> Vec3 {
        let carried = s.off.and_then(|off| {
            let on = self.entity(s.on)?;
            if is_vehicle_transport(s.on) {
                return Some(self.position(on)? + off);
            }
            let deck = self.units.get(on).ok()?.0;
            Some(deck.translation + deck.rotation * off)
        });
        carried.unwrap_or(s.at)
    }

    /// The motion's blend as the last passengers' walk left it (`0x747d70` at `0x74b0fc`): the walk
    /// runs behind the layer update, so this frame's step reads the last frame's.
    fn blend(&self, p: &Passenger, t: &Transit) -> f32 {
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
        let vehicle = self.entity(p.vehicle);
        let id = vehicle
            .and_then(|v| self.vehicles.get(v).ok())
            .map(|v| v.id);
        let seat = id.and_then(|id| self.tables.seat(id, usize::from(p.seat)));
        // No seat row, no blend (`0x747d79`).
        seat.map_or(0.0, |seat| blend(seat, p.state == 2, linear))
    }

    fn entity(&self, guid: u64) -> Option<Entity> {
        self.index.0.get(&guid).copied()
    }
}

#[cfg(test)]
#[path = "place_tests.rs"]
mod tests;
