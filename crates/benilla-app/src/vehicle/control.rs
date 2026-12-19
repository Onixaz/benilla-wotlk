//! The active mover as the vehicle UI hears of it. The mover global (`[0xca1238]`) is set by the
//! mover setter (`0x729010`), which runs its tail (`0x747f40`) on a new guid, and by the active
//! player's init (`0x6e7f50` -> `0x513880` -> `0x717c50`), which runs it whatever the global held.
//! The tail fires `VEHICLE_UPDATE` for a held mover, then sets the aim sliders (`0x74c5a0`):
//! `VEHICLE_ANGLE_SHOW` and `VEHICLE_POWER_SHOW` with 1 for a vehicle whose record aims (`0x400`)
//! or powers (`0x800`) and which may move, else bare, then the angle (`VEHICLE_ANGLE_UPDATE`,
//! `0x5fa910`). Each raises at its step, with the `World` lent.

use bevy::prelude::*;

use benilla_formats::VehicleRec;
use benilla_ui::script::ScriptValue;

use crate::net::{GuidIndex, ObjectStore, SelfGuid};
use crate::player::Player;
use crate::ui_script::safe_world::raise;

use super::aim::VehicleAim;
use super::{Passenger, SeatStop, Vehicle, VehicleTables, SEATED};

/// The active mover (`[0xca1238]`), 0 for none: what the mover setter and the active player's
/// init last stored, whether or not the object is held.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MoverGlobal(pub(crate) u64);

/// `0x74ba40`, for the mover: a transition holds it (its own or its charmer's, the latter's state
/// `0x74baba`), or its charmer's seat stops it, or nobody it may move holds it.
pub(super) fn movement_prevented(
    mover: u64,
    store: &ObjectStore,
    passenger_of: impl Fn(u64) -> Option<Passenger>,
    me: u64,
    stopped: bool,
) -> bool {
    if passenger_of(mover).is_some_and(|p| p.state != 0 && p.state != SEATED) {
        return true;
    }
    if let Some(charmer) = store.0.unit_charmed_by() {
        let Some(p) = passenger_of(charmer) else {
            return false;
        };
        if p.state != 0 && p.state != SEATED {
            return true;
        }
        // A charmer in a vehicle whose seat stopped its movement (the passenger's flag `0x8`,
        // `0x74bad3`); only our own seat stops (`0x747fa0`).
        return charmer == me && stopped && p.state == SEATED;
    }
    // `UNIT_FLAG_POSSESSED` (`0x1000000`) or our own body.
    store.0.unit_flags() & 0x100_0000 == 0 && mover != me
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
    raise(world, "VEHICLE_ANGLE_UPDATE", args);
}

/// The mover setter (`0x729010`): a guid other than the global's is stored and the tail runs.
pub(crate) fn set_active_mover(world: &mut World, guid: u64) {
    let old = world.get_resource_or_init::<MoverGlobal>().0;
    if old == guid {
        return;
    }
    crate::player::body_acks_before_the_return(world, guid);
    // The outgoing mover, still in view, clears its tracking with the stop leg (`0x72908d`), then
    // hands over (`0x7290c1`-`0x7290fd`).
    if old != 0 && held_unit(world, old) {
        crate::player::mover_sync::end_auto_move(world);
        crate::player::mover_outgoing(world, old);
    }
    world.resource_mut::<MoverGlobal>().0 = guid;
    debug!("vehicle: active mover {guid:#x}");
    crate::player::mover_stored(world, guid);
    // A new mover in view syncs, ahead of the tail (`0x7291a2`, `0x729205`).
    if guid != 0 && held_unit(world, guid) {
        crate::player::mover_sync::sync_at_site(world, true);
    }
    set_mover_tail(world, guid);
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
        raise(world, "VEHICLE_UPDATE", Vec::new());
    }
    update_sliders(world, held.then_some(guid));
}

/// What `0x74c5a0` fires for `unit`: the two shows' flags, and the angle the mover's record gives.
fn slider_facts(
    In(unit): In<Option<u64>>,
    index: Res<GuidIndex>,
    units: Query<(&ObjectStore, Option<&Vehicle>)>,
    passengers: Query<&Passenger>,
    self_guid: Res<SelfGuid>,
    mover: Option<Res<MoverGlobal>>,
    tables: Res<VehicleTables>,
    stop: Res<SeatStop>,
    player: Option<Res<Player>>,
) -> (bool, bool, Option<[f32; 2]>) {
    let entity = |g: u64| index.0.get(&g).copied();
    let passenger_of = |g: u64| entity(g).and_then(|e| passengers.get(e).ok()).copied();
    let record_of = |g: u64| {
        let (_, v) = units.get(entity(g)?).ok()?;
        tables.vehicle(v?.id)
    };
    let Some(unit) = unit else {
        return (false, false, None);
    };
    let rec = record_of(unit);
    let enable = entity(unit)
        .and_then(|e| units.get(e).ok())
        .is_some_and(|(store, _)| {
            !movement_prevented(
                unit,
                store,
                passenger_of,
                self_guid.0.unwrap_or(0),
                stop.at.is_some(),
            )
        });
    let shown = |flag: u32| enable && rec.is_some_and(|r| r.flags & flag != 0);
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
        raise(world, event, args);
    }
    if let Some(angle) = angle.filter(|_| unit.is_some()) {
        raise(world, "VEHICLE_ANGLE_UPDATE", angle_args(angle));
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
        assert!(!movement_prevented(CART, &charmed, seated, ME, false));
        assert!(movement_prevented(CART, &charmed, seated, ME, true));
        let entering = |g: u64| {
            (g == ME).then_some(Passenger {
                vehicle: CART,
                seat: 0,
                state: 1,
            })
        };
        assert!(
            movement_prevented(CART, &charmed, entering, ME, false),
            "a charmer in a transition holds the mover"
        );
        let free = ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_OBJECT_TYPE,
                0x9,
            )])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
        );
        assert!(
            movement_prevented(CART, &free, |_| None, ME, false),
            "not ours to move"
        );
        assert!(
            !movement_prevented(ME, &free, |_| None, ME, false),
            "our own body"
        );
    }
}
