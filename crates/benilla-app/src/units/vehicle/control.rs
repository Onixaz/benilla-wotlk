//! The active mover as the vehicle UI hears of it. The mover global (`[0xca1238]`) is set by the
//! mover setter (`0x729010`), which runs its tail (`0x747f40`) on a new guid, and by the active
//! player's init (`0x6e7f50` -> `0x513880` -> `0x717c50`), which runs it whatever the global held.
//! The tail fires `VEHICLE_UPDATE` for a held mover, then sets the aim sliders (`0x74c5a0`):
//! `VEHICLE_ANGLE_SHOW` and `VEHICLE_POWER_SHOW` with 1 for a vehicle whose record aims (`0x400`)
//! or powers (`0x800`) and which may move, else bare, then the angle (`VEHICLE_ANGLE_UPDATE`,
//! `0x5fa910`). Each raises at its step, with the `World` lent.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_formats::VehicleRec;
use benilla_ui::script::ScriptValue;

use crate::player::Player;
use crate::ui_host::script::safe_world;
use benilla_session::net::{GuidIndex, ObjectStore, SelfGuid};

use crate::game_world::transport::TransportRider;

use super::aim::VehicleAim;
use super::passenger::is_vehicle_transport;
use super::{Passenger, SeatStop, Vehicle, VehicleTables, SEATED};

/// The active mover (`[0xca1238]`), 0 for none: what the mover setter and the active player's
/// init last stored, whether or not the object is held.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MoverGlobal(pub(crate) u64);

/// `0x74ba40`, for the mover: its or its charmer's passenger transition (`0x74ba50`-`0x74babd`) or
/// anim wait (`0x74ba6d`-`0x74ba7a`, `0x74babf`-`0x74bac6`), its charmer's stopped seat
/// (`0x74bad3`), or nobody it may move holds it (`0x74bae1`-`0x74bb03`).
pub(super) fn movement_prevented(
    mover: u64,
    store: &ObjectStore,
    passenger_of: impl Fn(u64) -> Option<Passenger>,
    waiting: impl Fn(u64) -> bool,
    held_unit: impl Fn(u64) -> bool,
    me: u64,
    stopped: bool,
) -> bool {
    // `0x74ba50`-`0x74ba6c`: the mover's own passenger state in a transition.
    if passenger_of(mover).is_some_and(|p| p.state != 0 && p.state != SEATED) {
        return true;
    }
    // `0x74ba6d`-`0x74ba7a`: the mover waiting for its vehicle's transition anim (`0x748073`).
    if waiting(mover) {
        return true;
    }
    // `0x74ba80`-`0x74baa7`: the charmer, held as a unit in the object manager.
    if let Some(charmer) = store.0.unit_charmed_by().filter(|&c| held_unit(c)) {
        // `0x74bab3`-`0x74babd`: its passenger state in a transition.
        if passenger_of(charmer).is_some_and(|p| p.state != 0 && p.state != SEATED) {
            return true;
        }
        // `0x74babf`-`0x74bac6`: it waiting for its vehicle's transition anim (`0x748073`).
        if waiting(charmer) {
            return true;
        }
        // `0x74bac8`-`0x74bad9`: it in a vehicle whose seat stopped its movement (`0x747fa0`).
        return charmer == me && stopped && passenger_of(charmer).is_some_and(|p| p.state != 0);
    }
    // `0x74bae1`-`0x74bb03`: `UNIT_FLAG_POSSESSED` (`0x1000000`) or our own body.
    store.0.unit_flags() & 0x100_0000 == 0 && mover != me
}

/// What a vehicle refuses of its mover's input.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct VehicleGates {
    /// A change of seats or a stopped seat holds it (`0x74ba40` at `0x5fa0b8`).
    pub(crate) held: bool,
    /// It rides a vehicle, which moves it (`0x74b8b0` at `0x5facce`).
    pub(crate) carried: bool,
    /// Its seat stops it turning (`0x74b900` at `0x5fa0fc`).
    pub(crate) fixed: bool,
}

/// What the mover's vehicle gates read, at the call that asks.
#[derive(SystemParam)]
pub(crate) struct MoverHold<'w, 's> {
    pub(super) index: Option<Res<'w, GuidIndex>>,
    pub(super) self_guid: Option<Res<'w, SelfGuid>>,
    stop: Option<Res<'w, SeatStop>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    passengers: Query<'w, 's, &'static Passenger>,
    riders: Query<'w, 's, &'static TransportRider>,
    waits: Query<'w, 's, (), With<super::TransitWait>>,
}

impl MoverHold<'_, '_> {
    fn entity(&self, guid: u64) -> Option<Entity> {
        self.index.as_deref()?.0.get(&guid).copied()
    }

    /// [`movement_prevented`] for the mover `guid`, which a unit not in view is not.
    pub(super) fn holds(&self, guid: u64) -> bool {
        let store = |g: u64| self.stores.get(self.entity(g)?).ok();
        store(guid).is_some_and(|own| {
            movement_prevented(
                guid,
                own,
                |g| self.passengers.get(self.entity(g)?).ok().copied(),
                |g| self.entity(g).is_some_and(|e| self.waits.contains(e)),
                |g| store(g).is_some_and(ObjectStore::is_unit),
                self.self_guid.as_deref().and_then(|g| g.0).unwrap_or(0),
                self.stop.as_deref().is_some_and(|s| s.at.is_some()),
            )
        })
    }

    /// The gates of the unit `player` drives.
    pub(crate) fn gates(&self, player: &Player) -> VehicleGates {
        let mover = player.mover(self.self_guid.as_deref().and_then(|g| g.0));
        let rider = mover.and_then(|g| self.riders.get(self.entity(g)?).ok());
        VehicleGates {
            held: mover.is_some_and(|g| self.holds(g)),
            carried: rider.is_some_and(|r| is_vehicle_transport(r.transport_guid)),
            fixed: player.seat_fixed(),
        }
    }
}

/// `0x5fa910`: the aim pitch normalised over the record's limits (`flags & 0x40`), else over
/// ±π/2, and the angle itself.
pub(super) fn angle_update(rec: &VehicleRec, pitch: f32) -> [f32; 2] {
    angle_update_limits(rec.flags, rec.pitch_min, rec.pitch_max, pitch)
}

/// [`angle_update`] over the copied row fields a move keeps after its table borrow ends.
pub(super) fn angle_update_limits(
    flags: u32,
    pitch_min: f32,
    pitch_max: f32,
    pitch: f32,
) -> [f32; 2] {
    let (min, max) = if flags & 0x40 != 0 {
        (pitch_min, pitch_max)
    } else {
        (-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2)
    };
    let range = max - min;
    let norm = if range.abs() <= 0.0001 {
        0.0
    } else {
        (pitch - min) / range
    };
    [norm, pitch]
}

/// `VEHICLE_ANGLE_UPDATE`'s arguments.
pub(super) fn angle_args([norm, angle]: [f32; 2]) -> Vec<ScriptValue> {
    vec![
        ScriptValue::Number(f64::from(norm)),
        ScriptValue::Number(f64::from(angle)),
    ]
}

/// `0x5fa910`: the active mover's vehicle record, if it has one, as `VEHICLE_ANGLE_UPDATE` at
/// `pitch`; the record's `0x40` picks its own limits (`0x5fa94d`) and no `0x400` gate applies.
pub(crate) fn report_angle(world: &mut World, pitch: f32) {
    let Some(mover) = world.get_resource::<MoverGlobal>().map(|m| m.0) else {
        return;
    };
    if mover == 0 {
        return;
    }
    let Some(e) = world
        .get_resource::<GuidIndex>()
        .and_then(|i| i.0.get(&mover).copied())
    else {
        return;
    };
    let Some(id) = world.get::<Vehicle>(e).map(|v| v.id) else {
        return;
    };
    let Some(args) = world
        .get_resource::<VehicleTables>()
        .and_then(|t| t.vehicle(id).map(|r| angle_args(angle_update(r, pitch))))
    else {
        return;
    };
    safe_world::raise(world, "VEHICLE_ANGLE_UPDATE", args);
}

/// The mover setter (`0x729010`): a guid other than the global's is stored and the tail runs.
pub(crate) fn set_active_mover(world: &mut World, guid: u64) {
    let old = world.get_resource_or_init::<MoverGlobal>().0;
    if old == guid {
        return;
    }
    // The clock read on entry, which the incoming mover's sync runs at (`0x729032`, pushed at
    // `0x7291f8`).
    let entry = crate::runtime::async_clock::now(world);
    crate::player::body_acks_before_the_return(world, guid);
    // The outgoing mover, still in view, clears its tracking with the stop leg (`0x72908d`) and
    // bit 31 (`0x729092`), then hands over (`0x7290c1`-`0x7290fd`).
    if old != 0 && held_unit(world, old) {
        crate::player::mover_sync::end_auto_move(world);
        unseed_relay(world, old);
        crate::player::mover_outgoing(world, old);
    }
    world.resource_mut::<MoverGlobal>().0 = guid;
    debug!("vehicle: active mover {guid:#x}");
    crate::player::mover_stored(world, guid);
    // A new mover in view is activated, then syncs, ahead of the tail (`0x7291a2`, `0x7291f3`,
    // `0x729205`).
    if guid != 0 && held_unit(world, guid) {
        crate::player::mover_activated(world, guid);
        crate::player::mover_sync::sync_at(world, true, entry);
    }
    set_mover_tail(world, guid);
}

/// Bit 31 of `guid`'s flag word cleared: its relayed moves' chain seeds afresh (`0x729092`).
fn unseed_relay(world: &mut World, guid: u64) {
    let e = world
        .get_resource::<GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied());
    if let Some(mut motion) = e.and_then(|e| world.get_mut::<crate::net::RemoteMotion>(e)) {
        motion.relay.unseed();
    }
}

/// `guid` names a unit in view (`0x4d4db0`).
fn held_unit(world: &World, guid: u64) -> bool {
    world
        .get_resource::<GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
        .is_some_and(|e| world.get::<ObjectStore>(e).is_some())
}

/// A unit's disable or destruction (`0x7351c8`, `0x734c16`): the global zeroed when it names that
/// unit, with no tail run.
pub(crate) fn mover_disabled(world: &mut World, guid: u64) {
    if let Some(mut global) = world.get_resource_mut::<MoverGlobal>() {
        if global.0 == guid && guid != 0 {
            global.0 = 0;
        }
    }
}

/// The unit system's init at a world session's start: no mover (`0x742b1e`), and no control update
/// held for a unit not in view (`0x742b85`).
pub(crate) fn init_unit_system(world: &mut World) {
    if let Some(mut global) = world.get_resource_mut::<MoverGlobal>() {
        global.0 = 0;
    }
    crate::player::clear_deferred_control(world);
}

/// The active player's mover init (`0x717c50`): our guid stored and the tail run, as at every
/// create of our own player.
pub(crate) fn take_own_mover(world: &mut World, guid: u64) {
    world.get_resource_or_init::<MoverGlobal>().0 = guid;
    debug!("vehicle: active mover {guid:#x} (our create's init)");
    // Its sync, past the mover's send, ahead of the tail (`0x717ccb`).
    crate::player::mover_sync::sync_at_site(world, true);
    set_mover_tail(world, guid);
}

/// The setter's tail (`0x747f40`): with the mover held, `VEHICLE_UPDATE` and its sliders, else the
/// sliders bare.
fn set_mover_tail(world: &mut World, guid: u64) {
    // A new mover starts unaimed, its keys let go; the launch power is a global only its verb
    // writes (`0xc24958`).
    if let Some(mut aim) = world.get_resource_mut::<VehicleAim>() {
        *aim = VehicleAim {
            power: aim.power,
            ..Default::default()
        };
    }
    let held = guid != 0 && held_unit(world, guid);
    if held {
        safe_world::raise(world, "VEHICLE_UPDATE", Vec::new());
    }
    update_sliders(world, held.then_some(guid));
}

/// What `0x74c5a0` fires for `unit`: the two shows' flags, and the angle the mover's record gives.
fn slider_facts(
    In(unit): In<Option<u64>>,
    index: Res<GuidIndex>,
    vehicles: Query<&Vehicle, With<ObjectStore>>,
    hold: MoverHold,
    mover: Option<Res<MoverGlobal>>,
    tables: Res<VehicleTables>,
    player: Option<Res<Player>>,
) -> (bool, bool, Option<[f32; 2]>) {
    let record_of = |g: u64| tables.vehicle(vehicles.get(*index.0.get(&g)?).ok()?.id);
    let Some(unit) = unit else {
        return (false, false, None);
    };
    let rec = record_of(unit);
    let free = !hold.holds(unit);
    let shown = |flag: u32| free && rec.is_some_and(|r| r.flags & flag != 0);
    // `0x5fa910` reads the active mover's own record, with the mover's pitch
    // (`0x74c62b`-`0x74c640`).
    let pitch = player.as_deref().map_or(0.0, |p| p.driven.block.pitch);
    let angle = mover
        .and_then(|m| record_of(m.0))
        .map(|r| angle_update(r, pitch));
    (shown(0x400), shown(0x800), angle)
}

/// `0x74c5a0` for `unit`, `None` the bare reset: each show, then the angle for a held unit.
pub(super) fn update_sliders(world: &mut World, unit: Option<u64>) {
    let Ok((angle_shown, power_shown, angle)) = world.run_system_cached_with(slider_facts, unit)
    else {
        return;
    };
    for (event, shown) in [
        ("VEHICLE_ANGLE_SHOW", angle_shown),
        ("VEHICLE_POWER_SHOW", power_shown),
    ] {
        let args = if shown {
            vec![ScriptValue::Int(1)]
        } else {
            Vec::new()
        };
        safe_world::raise(world, event, args);
    }
    if let Some(angle) = angle.filter(|_| unit.is_some()) {
        safe_world::raise(world, "VEHICLE_ANGLE_UPDATE", angle_args(angle));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_angle_normalises_over_the_record_s_limits() {
        let mut rec = VehicleRec {
            flags: 0x40,
            pitch_min: 0.0,
            pitch_max: 1.0,
            ..Default::default()
        };
        assert_eq!(angle_update(&rec, 0.25), [0.25, 0.25]);
        rec.flags = 0;
        assert_eq!(angle_update(&rec, 0.0), [0.5, 0.0]);
        rec.flags = 0x40;
        rec.pitch_max = 0.0;
        assert_eq!(angle_update(&rec, 0.3), [0.0, 0.3], "no range");
    }

    #[test]
    fn a_charmed_vehicle_may_move_unless_its_charmer_s_seat_stops_it() {
        const ME: u64 = 0x10;
        const CART: u64 = 0xF150_0000_0000_0001;
        let charmed = ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                (benilla_protocol::field::FIELD_UNIT_CHARMEDBY, ME as u32),
                (benilla_protocol::field::FIELD_UNIT_CHARMEDBY + 1, 0),
            ])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
        );
        let seated = |g: u64| {
            (g == ME).then_some(Passenger {
                vehicle: CART,
                seat: 0,
                state: SEATED,
            })
        };
        let held = |g: u64| g == ME;
        let no_wait = |_: u64| false;
        assert!(!movement_prevented(
            CART, &charmed, seated, no_wait, held, ME, false
        ));
        assert!(movement_prevented(
            CART, &charmed, seated, no_wait, held, ME, true
        ));
        let entering = |g: u64| {
            (g == ME).then_some(Passenger {
                vehicle: CART,
                seat: 0,
                state: 1,
            })
        };
        assert!(
            movement_prevented(CART, &charmed, entering, no_wait, held, ME, false),
            "a charmer in a transition holds the mover"
        );
        assert!(
            movement_prevented(CART, &charmed, |_| None, |g| g == CART, held, ME, false),
            "a mover waiting for its vehicle's anim holds it"
        );
        assert!(
            movement_prevented(CART, &charmed, seated, |g| g == ME, held, ME, false),
            "a charmer waiting for its vehicle's anim holds the mover"
        );
        let free = ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_OBJECT_TYPE,
                0x9,
            )])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
        );
        let unheld = |_: u64| false;
        assert!(
            movement_prevented(CART, &free, |_| None, no_wait, unheld, ME, false),
            "not ours to move"
        );
        assert!(
            !movement_prevented(ME, &free, |_| None, no_wait, unheld, ME, false),
            "our own body"
        );
        assert!(
            movement_prevented(CART, &charmed, |_| None, no_wait, unheld, ME, false),
            "an unheld charmer falls to not ours to move"
        );
        assert!(
            !movement_prevented(ME, &charmed, |_| None, no_wait, unheld, ME, false),
            "an unheld charmer falls to our own body"
        );
        let possessed = ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                (benilla_protocol::field::FIELD_UNIT_CHARMEDBY, ME as u32),
                (benilla_protocol::field::FIELD_UNIT_CHARMEDBY + 1, 0),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x100_0000),
            ])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
        );
        assert!(
            !movement_prevented(CART, &possessed, |_| None, no_wait, unheld, ME, false),
            "an unheld charmer falls to the possessed mover"
        );
    }

    /// The driver boarding or its seat stopped holds the vehicle it drives; a passenger moves with
    /// its vehicle alone (`0x74b8b0`).
    #[test]
    fn the_gates_read_the_driver_and_the_ride() {
        use bevy::ecs::system::RunSystemOnce;
        const ME: u64 = 0x10;
        const CART: u64 = 0xF150_0000_0000_0001;
        let store = |charmer: u64| {
            ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                    (
                        benilla_protocol::field::FIELD_UNIT_CHARMEDBY,
                        charmer as u32,
                    ),
                ])
                .into_created(benilla_protocol::messages::ObjectType::Unit),
            )
        };
        let gates = |state: u8, stopped: bool, driving: bool| {
            let mut w = World::new();
            let rider = TransportRider {
                transport_guid: CART,
                local_pos: [0.0; 3],
                local_orientation: 0.0,
                seat: 0,
            };
            let seat = Passenger {
                vehicle: CART,
                seat: 0,
                state,
            };
            let me = w.spawn((store(0), rider, seat)).id();
            let cart = w.spawn(store(ME)).id();
            w.insert_resource(GuidIndex([(ME, me), (CART, cart)].into_iter().collect()));
            w.insert_resource(SelfGuid(Some(ME)));
            w.insert_resource(SeatStop {
                at: stopped.then_some(0.0),
            });
            w.init_resource::<Player>();
            w.resource_mut::<Player>().foreign_mover = driving.then_some(CART);
            w.run_system_once(|hold: MoverHold, player: Res<Player>| {
                let g = hold.gates(&player);
                (g.held, g.carried)
            })
            .unwrap()
        };
        for (state, held) in [(1, true), (2, true), (SEATED, false), (4, true), (5, true)] {
            assert_eq!(
                gates(state, false, true),
                (held, false),
                "driver in {state}"
            );
            assert_eq!(
                gates(state, false, false),
                (held, true),
                "passenger in {state}"
            );
        }
        assert_eq!(gates(SEATED, true, true), (true, false), "its seat stopped");
        assert_eq!(
            gates(SEATED, true, false),
            (false, true),
            "a stop is the driver's"
        );
    }
}
