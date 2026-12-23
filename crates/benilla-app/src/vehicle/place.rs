//! Where a unit stands while it rides a vehicle, read live off the vehicle's own place: a seated
//! unit's `Transform` follows its vehicle's only in the world update, behind the layer update.

use bevy::prelude::*;

use benilla_assets::coords::wow_to_bevy;

use crate::net::GuidIndex;
use crate::transport::TransportRider;

use super::passenger::{is_vehicle_transport, Transit};
use super::transit::blend;
use super::{Passenger, Vehicle, VehicleTables};

/// Where a unit stood as an enter or exit state began (`0x748b4a`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stood {
    at: Vec3,
    /// What it rode then, and its place off that: from another unit's place, unturned
    /// (`0x74a2ab`-`0x74a2df`), or in a transport's own frame (`0x74a343`).
    off: Option<(u64, Vec3)>,
}

/// What a unit's place is read from.
type Riding = (
    &'static Transform,
    Option<&'static TransportRider>,
    Option<&'static Passenger>,
    Option<&'static Transit>,
);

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
        let (mut frame, mut rider, ..) = self.units.get(entity).ok()?;
        let mut on = Vec3::ZERO;
        for _ in 0..8 {
            let up = rider
                .filter(|r| is_vehicle_transport(r.transport_guid))
                .and_then(|r| Some((r, self.units.get(self.entity(r.transport_guid)?).ok()?)));
            let Some((r, (up_frame, up_rider, ..))) = up else {
                break;
            };
            on = wow_to_bevy(r.local_pos) + Quat::from_rotation_y(r.local_orientation) * on;
            (frame, rider) = (up_frame, up_rider);
        }
        let yaw = frame.rotation.to_euler(EulerRot::YXZ).0;
        Some(frame.translation + Quat::from_rotation_y(yaw) * on)
    }

    /// A passenger's place through its enter and exit (`0x7482a0`): held where it stood in the two
    /// pre-delays (`0x7482c0`), from there to its position by the motion's blend in the two motions
    /// (`0x74830e`), its position once seated (`0x7483b5`) and for any other unit (`0x7483cb`).
    pub(crate) fn shown(&self, entity: Entity) -> Option<Vec3> {
        let (own, _, passenger, transit) = self.units.get(entity).ok()?;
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

    /// Where `entity` stands, held off what it rides (`0x748b4a`, `0x74a200`).
    pub(super) fn stand(&self, entity: Entity) -> Option<Stood> {
        let at = self.position(entity)?;
        let rider = self.units.get(entity).ok()?.1;
        let off = rider.and_then(|r| {
            let on = self.entity(r.transport_guid)?;
            Some((r.transport_guid, self.off(r.transport_guid, on, at)?))
        });
        Some(Stood { at, off })
    }

    /// `at` off the unit or transport `on`.
    fn off(&self, guid: u64, on: Entity, at: Vec3) -> Option<Vec3> {
        if is_vehicle_transport(guid) {
            return Some(at - self.position(on)?);
        }
        let deck = self.units.get(on).ok()?.0;
        Some(deck.rotation.inverse() * (at - deck.translation))
    }

    /// Where it stood, carried by what it rode (`0x747e90`), or in the world with that gone
    /// (`0x747f1d`).
    fn stood(&self, s: Stood) -> Vec3 {
        let carried = s.off.and_then(|(guid, off)| {
            let on = self.entity(guid)?;
            if is_vehicle_transport(guid) {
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
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use benilla_formats::{VehicleCatalog, VehicleRec, VehicleSeatRec};
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    const CART: u64 = 0xF150_0000_0000_0001;
    const TURRET: u64 = 0xF150_0000_0000_0002;

    fn rider(on: u64, local_pos: [f32; 3], local_orientation: f32) -> TransportRider {
        TransportRider {
            transport_guid: on,
            local_pos,
            local_orientation,
            seat: 0,
        }
    }

    fn passenger(on: u64, state: u8) -> Passenger {
        Passenger {
            vehicle: on,
            seat: 0,
            state,
        }
    }

    /// A cart at (10, 1, 0) turned a quarter to the left, and a unit whose own frame is stale.
    fn world() -> (World, Entity, Entity) {
        let mut w = World::new();
        let mut cat = VehicleCatalog::default();
        let vehicle = VehicleRec {
            id: 36,
            seat_ids: [7, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        cat.vehicles.insert(36, vehicle);
        let seat = VehicleSeatRec {
            id: 7,
            ..Default::default()
        };
        cat.seats.insert(7, seat);
        w.insert_resource(VehicleTables {
            catalog: Arc::new(cat),
            ..Default::default()
        });
        w.init_resource::<Time<Real>>();
        let turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let vehicle = Vehicle {
            id: 36,
            raw_facing: 0.0,
        };
        let cart = w
            .spawn((
                vehicle,
                Transform::from_xyz(10.0, 1.0, 0.0)
                    .with_rotation(turn)
                    .with_scale(Vec3::splat(3.0)),
            ))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(CART, cart);
        w.insert_resource(index);
        let unit = w.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
        (w, cart, unit)
    }

    fn shown(w: &mut World, unit: Entity) -> Vec3 {
        let read = move |places: UnitPlaces| places.shown(unit);
        let at = w.run_system_once(read).unwrap().expect("a place");
        (at * 1000.0).round() / 1000.0
    }

    /// The start pose a state's change takes.
    fn stand(w: &mut World, unit: Entity) -> Option<Stood> {
        w.run_system_once(move |places: UnitPlaces| places.stand(unit))
            .unwrap()
    }

    /// A seated unit stands at its own place on the vehicle where that is now, turned with it and
    /// not scaled (`0x717fc0`), whatever its own frame holds; a unit on nothing at its own.
    #[test]
    fn a_seated_unit_stands_where_its_vehicle_is_now() {
        let (mut w, cart, unit) = world();
        assert_eq!(shown(&mut w, unit), Vec3::new(5.0, 0.0, 0.0));
        // 2 yd ahead of the cart and 1 up, in WoW's axes; ahead of it is the world's left.
        w.entity_mut(unit)
            .insert((rider(CART, [2.0, 0.0, 1.0], 0.0), passenger(CART, 3)));
        assert_eq!(shown(&mut w, unit), Vec3::new(8.0, 2.0, 0.0));
        w.get_mut::<Transform>(cart).unwrap().translation.x = 20.0;
        assert_eq!(shown(&mut w, unit), Vec3::new(18.0, 2.0, 0.0));
        w.resource_mut::<GuidIndex>().0.clear();
        assert_eq!(shown(&mut w, unit), Vec3::new(5.0, 0.0, 0.0), "no vehicle");
    }

    /// A vehicle that rides another carries its passengers through both (`0x717f7a`).
    #[test]
    fn a_seat_on_a_seated_vehicle_goes_through_both() {
        let (mut w, _, unit) = world();
        let turret = w
            .spawn((
                Transform::from_xyz(-50.0, 0.0, 0.0),
                rider(CART, [2.0, 0.0, 1.0], -std::f32::consts::FRAC_PI_2),
                passenger(CART, 3),
            ))
            .id();
        w.resource_mut::<GuidIndex>().0.insert(TURRET, turret);
        w.entity_mut(unit)
            .insert((rider(TURRET, [0.5, 0.0, 0.0], 0.0), passenger(TURRET, 3)));
        // The turret faces the world's own forward again.
        assert_eq!(shown(&mut w, unit), Vec3::new(8.0, 2.0, -0.5));
    }

    /// An enter: held where it stood through the pre-delay, carried by the vehicle as it moves and
    /// not as it turns (`0x747ec9`), then to its seat by the blend the last walk left (`0x7482a0`).
    #[test]
    fn an_enter_goes_from_where_it_stood_to_the_seat() {
        let (mut w, cart, unit) = world();
        // Its path on the cart begins at the world's (5, 0, 0).
        w.entity_mut(unit)
            .insert((rider(CART, [5.0, 0.0, -1.0], 0.0), passenger(CART, 1)));
        let stood = stand(&mut w, unit);
        let mut transit = Transit {
            start_s: 0.0,
            end_s: Some(1.0),
            from: None,
            stood,
            gravity: 0.0,
            arc_scale: 1.0,
        };
        w.entity_mut(unit)
            .insert((transit, rider(CART, [0.0, 0.0, 1.0], 0.0)));
        assert_eq!(shown(&mut w, unit), Vec3::new(5.0, 0.0, 0.0));
        let mut frame = w.get_mut::<Transform>(cart).unwrap();
        frame.translation.x = 12.0;
        frame.rotation = Quat::IDENTITY;
        assert_eq!(shown(&mut w, unit), Vec3::new(7.0, 0.0, 0.0), "carried");

        transit.end_s = None;
        w.entity_mut(unit).insert((transit, passenger(CART, 2)));
        assert_eq!(shown(&mut w, unit), Vec3::new(7.0, 0.0, 0.0), "not timed");
        transit.end_s = Some(1.0);
        w.entity_mut(unit).insert(transit);
        for ms in [250, 500] {
            w.resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(ms));
        }
        // 0.75 s in, the last walk at 0.25: a quarter of the way to (12, 2, 0).
        assert_eq!(shown(&mut w, unit), Vec3::new(8.25, 0.5, 0.0));
        w.entity_mut(unit).insert(passenger(CART, 3));
        assert_eq!(shown(&mut w, unit), Vec3::new(12.0, 2.0, 0.0), "seated");
    }

    /// An exit to the ground: held where it stood, which nothing carries (`0x747f1d`), then to the
    /// unit's own place.
    #[test]
    fn an_exit_goes_from_where_it_stood_to_its_own_place() {
        let (mut w, cart, unit) = world();
        let transit = Transit {
            start_s: 0.0,
            end_s: Some(1.0),
            from: None,
            stood: stand(&mut w, unit),
            gravity: 0.0,
            arc_scale: 1.0,
        };
        w.entity_mut(unit).insert((
            transit,
            passenger(CART, 4),
            Transform::from_xyz(1.0, 0.0, 0.0),
        ));
        w.get_mut::<Transform>(cart).unwrap().translation.x = 12.0;
        assert_eq!(shown(&mut w, unit), Vec3::new(5.0, 0.0, 0.0));
        w.entity_mut(unit).insert(passenger(CART, 5));
        for ms in [500, 100] {
            w.resource_mut::<Time<Real>>()
                .advance_by(Duration::from_millis(ms));
        }
        assert_eq!(shown(&mut w, unit), Vec3::new(3.0, 0.0, 0.0));
    }
}
