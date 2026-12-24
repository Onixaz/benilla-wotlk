//! Passengers: a unit whose movement transport is a vehicle or a player sits in one of its seats
//! (`0x6ea1d0` -> `0x74cf30` -> `0x74b200`), the reference's passenger object. The state runs
//! 0 (none) to 3 (seated) and back; the animated enter and exit states 1, 2, 4 and 5 are the
//! transitions' timing, built with their motion. The passenger's frame update (`0x74b0b0` ->
//! `0x74af70`) posts each state change (`0x74ad70`): the transition events of our player or a
//! group member or their pet (`0x749fb0`), then `VEHICLE_PASSENGERS_CHANGED` for one that touches
//! our own vehicle chain; the state setter's slider update for the mover comes first (`0x748eae`).
//! Each change raises at its step, with the `World` lent, ahead of the next.

use bevy::prelude::*;

use crate::net::{Guid, GuidIndex, ObjectStore, SelfGuid};
use crate::transport::TransportRider;

use benilla_formats::VehicleSeatRec;

use super::transit::skips_motion;
use super::{Vehicle, VehicleTables};

/// Seated (passenger state 3).
pub(crate) const SEATED: u8 = 3;

/// A unit seated in a vehicle: the vehicle's guid and the seat slot.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Passenger {
    pub(crate) vehicle: u64,
    pub(crate) seat: u8,
    pub(crate) state: u8,
}

/// A vehicle or a player guid, the transports a passenger rides (`0x74b8b0`): `HighGuid` `0xF150`,
/// or a player's (top nibble clear and a non-zero counter).
pub(crate) fn is_vehicle_transport(guid: u64) -> bool {
    let hi = (guid >> 32) as u32;
    (hi & 0xF0F0_0000) == 0xF050_0000
        || (hi & 0xF000_0000 == 0 && guid & 0x007F_FFFF_FFFF_FFFF != 0)
}

/// One passenger transition, with the seat's facts its events carry (`0x748810`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Transition {
    pub(crate) unit: u64,
    pub(crate) from: u8,
    pub(crate) to: u8,
    /// Seat flag `0x20000000`, the has-vehicle-UI bit.
    pub(crate) vehicle_ui: bool,
    /// `"Natural"`, `"Mechanical"` or `""`, from the seat's skin (`0xad8660`).
    pub(crate) skin: &'static str,
    /// The enter (`0x748810`) or exit (`0x74970f`) sound's `SoundEntries` name, or `""`.
    pub(crate) sound: String,
    /// Seat flag `0x800`, the control seat.
    pub(crate) control_seat: bool,
    /// The vehicle's `VehicleUIIndicator` id.
    pub(crate) indicator: u32,
}

/// `0x749fb0`'s event bits for a transition: 1 entering, 2 entered, 4 exiting, 8 exited.
pub(crate) fn event_bits(from: u8, to: u8) -> u8 {
    match to {
        0 if from == SEATED => 12,
        0 => 8,
        1 => 1,
        2 if from == 1 => 0,
        2 => 1,
        SEATED if from == 0 || from == SEATED => 3,
        SEATED => 2,
        4 => 4,
        5 if from == 4 => 0,
        5 => 4,
        _ => 0,
    }
}

/// A seat's skin word (`0x6137d0`'s table): 0 natural, 1 mechanical, else nothing.
pub(crate) fn skin_name(skin: i32) -> &'static str {
    match skin {
        0 => "Natural",
        1 => "Mechanical",
        _ => "",
    }
}

/// A transition the server's own move carries animates (`0x74b840`'s `0x20000000`): the transport
/// change came with a monster move (`0x73c8e0`) or a relayed move (`0x6ef860`'s heartbeat). The
/// object handlers set it; [`track_passengers`] reads and clears it.
#[derive(Component, Clone, Copy, Debug, Default)]
pub(crate) struct TransitionCue;

/// An animated enter or exit under way: when its state began and ends, and what the arc runs
/// with. The end and the arc are `0x74a200`'s, filled once the start pose is known.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Transit {
    pub(crate) start_s: f64,
    pub(crate) end_s: Option<f64>,
    /// The model's world position and yaw when the state began.
    pub(crate) from: Option<(Vec3, f32)>,
    pub(crate) gravity: f32,
    pub(crate) arc_scale: f32,
}

impl Transit {
    fn at(now: f64) -> Self {
        Self {
            start_s: now,
            end_s: None,
            from: None,
            gravity: 0.0,
            arc_scale: 1.0,
        }
    }
}

/// A transport change held for the vehicle's own seat anim (`0x74be10`, `0x748070`): the
/// reference defers the move that carries it until the vehicle's grab event (`0x747930`, enters),
/// the vehicle's anim ends, or the seat's fixed wait elapses, and never past 3 s. The change then
/// runs as it came, its server cue kept.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct TransitWait {
    start_s: f64,
    /// The fixed wait's end, or `None` to wait for the grab event / vehicle's anim.
    until_s: Option<f64>,
    vehicle: Entity,
    /// Seat index for `$VG0`..`$VG8` grab-event matching (`0x747930`).
    seat: u8,
    /// Enters listen for grab events (the passenger's flag `0x100`, `0x747930`); exits wait for anim end.
    entering: bool,
    /// Key-bone slot (`0..35`, excluding 26) for per-bone anims, or `None` for the whole model.
    key_bone: Option<u8>,
    cue: bool,
}

#[cfg(test)]
impl TransitWait {
    /// A wait on `vehicle`'s transition anim that never ends on its own, for tests of the
    /// passenger's flag `0x200` (`0x748073`).
    pub(crate) fn for_test(vehicle: Entity) -> Self {
        Self {
            start_s: f64::INFINITY,
            until_s: None,
            vehicle,
            seat: 0,
            entering: false,
            key_bone: None,
            cue: false,
        }
    }
}

/// The longest a transport change waits for the vehicle (`0x748070`).
const VEHICLE_WAIT_MAX_S: f64 = 3.0;

/// `0x756f80`: a seat's vehicle-anim bone column maps `0..35` (excluding 26) to that M2
/// `KeyBoneID`, and anything `< 0`, `>= 35`, or `26` to the whole model (`None`).
pub(crate) fn vehicle_anim_bone(bone: i32) -> Option<u8> {
    u8::try_from(bone).ok().filter(|&b| b < 35 && b != 26)
}

/// `0x747930` / `0x757060`: whether `ident` is a vehicle grab event (`$VG0`..`$VG8`) for `seat`
/// (`'0'` matches any seat; `'1' + seat` matches that seat).
pub(crate) fn is_grab_event(ident: [u8; 4], seat: u8) -> bool {
    ident[..3] == *b"$VG"
        && (ident[3] == b'0' || (ident[3] >= b'1' && ident[3] <= b'8' && seat == ident[3] - b'1'))
}

/// `0x74be10`'s seat test: the vehicle anim an enter (seat flag `0x400000`, column 33) or an exit
/// (`0x40000` for a unit whose extra flags carry `0x40`, else `0x80000`; column 34) plays on the
/// vehicle, its bone (`0x756f80`, columns 36-37), and the fixed wait under `0x8000000` (enter) or
/// `0x10000000` (exit), the seat's delay (columns 39-40) at most 3 s (`0x748070`).
pub(crate) fn vehicle_wait(
    seat: &VehicleSeatRec,
    entering: bool,
    flags2: u16,
) -> Option<(u16, Option<u8>, Option<f32>)> {
    let (flag, anim, bone) = if entering {
        (0x40_0000, seat.vehicle_anims[0], seat.vehicle_anim_bones[0])
    } else if flags2 & 0x40 != 0 {
        (0x4_0000, seat.vehicle_anims[1], seat.vehicle_anim_bones[1])
    } else {
        (0x8_0000, seat.vehicle_anims[1], seat.vehicle_anim_bones[1])
    };
    let anim = u16::try_from(anim).ok().filter(|&a| a <= 505)?;
    if seat.flags & flag == 0 {
        return None;
    }
    let fixed_flag = if entering { 0x800_0000 } else { 0x1000_0000 };
    let delay = if entering {
        seat.vehicle_enter_anim_delay
    } else {
        seat.vehicle_exit_anim_delay
    };
    Some((
        anim,
        vehicle_anim_bone(bone),
        (seat.flags & fixed_flag != 0).then(|| delay.min(3.0)),
    ))
}

/// The pre-delay states' end (`0x74a200`): the seat's delay, at most 10 s.
fn pre_delay_end(now: f64, delay: f32) -> f64 {
    now + f64::from(delay.min(10.0))
}

/// `0x749aa0`'s first state for an animated enter: the pre-delay with one, else the motion;
/// none for a seat that does not animate it (`flags & 0x1`, a speed).
pub(crate) fn enter_state(seat: &VehicleSeatRec) -> Option<u8> {
    (seat.flags & 0x1 != 0 && seat.enter_speed > 0.0001)
        .then_some(if seat.enter_pre_delay <= 0.0001 { 2 } else { 1 })
}

/// The same for an exit: the seat's exit bit, `0x8` for a voluntary exit and `0x8000` for any
/// other (`0x74bb60`), and a speed.
pub(crate) fn exit_state(seat: &VehicleSeatRec, voluntary: bool) -> Option<u8> {
    let bit = if voluntary { 0x8 } else { 0x8000 };
    (seat.flags & bit != 0 && seat.exit_speed > 0.0001)
        .then_some(if seat.exit_pre_delay <= 0.0001 { 5 } else { 4 })
}

/// Seat or unseat every rider from its movement transport each frame, the passengers' list alone
/// as `0x74b130` walks it: a held vehicle with a vehicle record seats it (`0x74b810` refuses a unit
/// without one), anything else unseats it. The server's own moves animate the change where the seat
/// does (`0x749aa0`); a transition under way runs out in [`advance_transits`].
pub(super) fn track_passengers(tracking: Tracking) {
    track(tracking, None);
}

/// A unit the tracking has something to do for: it rides, is seated, or a change of either waits.
type OnTransport = Or<(
    With<TransportRider>,
    With<Passenger>,
    With<TransitionCue>,
    With<TransitWait>,
)>;

/// The seat tracking's reads and writes.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Tracking<'w, 's> {
    commands: Commands<'w, 's>,
    #[allow(clippy::type_complexity)]
    units: Query<
        'w,
        's,
        (
            Entity,
            &'static Guid,
            Option<&'static TransportRider>,
            Option<&'static Passenger>,
            Has<TransitionCue>,
            Option<&'static super::aim::MoveFlags2>,
        ),
        (With<ObjectStore>, OnTransport),
    >,
    vehicles: Query<'w, 's, &'static Vehicle>,
    index: Res<'w, GuidIndex>,
    self_guid: Res<'w, SelfGuid>,
    group: Option<Res<'w, crate::ui_party::GroupState>>,
    tables: Res<'w, VehicleTables>,
    stop: ResMut<'w, super::SeatStop>,
    time: Res<'w, Time<Real>>,
    wait: VehicleWaits<'w, 's>,
    positions: Query<'w, 's, &'static GlobalTransform>,
}

/// The move queue's flush on `unit` (`0x6ed7e0`), its passenger leg (`0x6ed7f9`-`0x6ed829`): a
/// record waiting on its vehicle's anim stops waiting and runs its held transport change inside
/// the call (`0x748230` at `0x6ed822`, its `0x747990` at `0x74828c`). With no wait there is no
/// change held to delete (`0x747910` at `0x6ed829`).
pub(crate) fn flush_transit_wait(world: &mut World, unit: Entity) {
    if world.get::<TransitWait>(unit).is_some() {
        let _ = world.run_system_cached_with(track_released, unit);
    }
}

/// [`track_passengers`] on `unit` alone, its wait over.
fn track_released(In(unit): In<Entity>, tracking: Tracking) {
    track(tracking, Some(unit));
}

/// The tracking over every unit, or over `released` alone with its wait ended.
fn track(tracking: Tracking, released: Option<Entity>) {
    let Tracking {
        mut commands,
        units,
        vehicles,
        index,
        self_guid,
        group,
        tables,
        mut stop,
        time,
        mut wait,
        positions,
    } = tracking;
    let now = time.elapsed_secs_f64();
    // A seat's stop lasts 2 s at most (`0x74af70`).
    if released.is_none() && stop.at.is_some_and(|at| now - at >= super::SEAT_STOP_SECS) {
        stop.at = None;
    }
    let vehicle_of = |guid: u64| index.0.get(&guid).and_then(|&e| vehicles.get(e).ok());
    let passenger_of = |guid: u64| {
        index
            .0
            .get(&guid)
            .and_then(|&e| units.get(e).ok())
            .and_then(|(_, _, _, p, ..)| p.copied())
    };
    // The top of a passenger chain (`0x74c650`): a unit riding nothing is its own root.
    let root = |mut guid: u64| {
        for _ in 0..8 {
            match passenger_of(guid) {
                Some(p) => guid = p.vehicle,
                None => break,
            }
        }
        guid
    };
    let me = self_guid.0.unwrap_or(0);
    let ctx = SignalCtx {
        me,
        my_root: root(me),
        group: group.as_deref(),
        tables: &tables,
    };
    let grab_events: Vec<(Entity, [u8; 4])> = wait
        .anim_events
        .as_mut()
        .filter(|_| released.is_none())
        .map(|ev| {
            ev.read()
                .filter(|ev| ev.ident[..3] == *b"$VG")
                .map(|ev| (ev.entity, ev.ident))
                .collect()
        })
        .unwrap_or_default();
    for (e, guid, rider, held, cue, flags2) in &units {
        if released.is_some_and(|r| r != e) {
            continue;
        }
        let guid = guid.0;
        if cue {
            commands.entity(e).remove::<TransitionCue>();
        }
        // A change held for the vehicle's anim waits it out, then runs with its cue.
        let mut cue = cue;
        if let Ok(w) = wait.held.get(e) {
            if released.is_none() && !wait.done(w, now, &grab_events) {
                continue;
            }
            debug!(
                "vehicle: passenger {guid:#x} done waiting for its vehicle after {:.3} s",
                now - w.start_s
            );
            cue |= w.cue;
            commands.entity(e).remove::<TransitWait>();
        }
        let wanted = rider
            .filter(|r| is_vehicle_transport(r.transport_guid) && r.seat >= 0)
            .filter(|r| vehicle_of(r.transport_guid).is_some())
            .map(|r| Passenger {
                vehicle: r.transport_guid,
                seat: r.seat as u8,
                state: SEATED,
            });
        let held_c = held.copied();
        // A transition under way keeps its course while the transport agrees with it.
        if let Some(h) = held_c {
            let same = |w: &Passenger| w.vehicle == h.vehicle && w.seat == h.seat;
            if matches!(h.state, 1 | 2) && wanted.as_ref().is_some_and(same) {
                continue;
            }
            if matches!(h.state, 4 | 5) && wanted.is_none() {
                continue;
            }
        }
        if wanted == held_c {
            continue;
        }
        let seat_rec = |p: &Passenger| {
            vehicle_of(p.vehicle).and_then(|v| tables.seat(v.id, usize::from(p.seat)))
        };
        // A server move into or out of a seat first waits on the vehicle's own seat anim
        // (`0x74c040`): an enter on the seat taken, an exit on the seat left.
        if cue && !wait.held.contains(e) {
            let side = wanted.or(held_c);
            let entering = wanted.is_some();
            let vehicle = side.and_then(|s| index.0.get(&s.vehicle).copied());
            let pick = side
                .as_ref()
                .and_then(seat_rec)
                .and_then(|s| vehicle_wait(s, entering, flags2.map_or(0, |f| f.0)));
            if let (Some((anim, key_bone, fixed)), Some(vehicle), Some(side)) =
                (pick, vehicle, side)
            {
                debug!(
                    "vehicle: passenger {guid:#x} waits for its vehicle's anim {anim} \
                     (bone {key_bone:?}, fixed {fixed:?}) at {now:.3} s"
                );
                wait.play(&mut commands, vehicle, anim, key_bone);
                // An exit's anim on the ride loop's own bone takes it over (`0x7479e0`).
                if !entering {
                    match key_bone {
                        None => super::ride::end_ride_loop(&mut commands, vehicle, side.seat),
                        Some(kb) => super::ride::key_bones(&mut commands, vehicle, move |k| {
                            k.forget_ride(e, kb);
                        }),
                    }
                }
                commands.entity(e).insert(TransitWait {
                    start_s: now,
                    until_s: fixed.map(|f| now + f64::from(f)),
                    vehicle,
                    seat: side.seat,
                    entering,
                    key_bone,
                    cue,
                });
                continue;
            }
        }
        let from = held_c.map_or(0, |p| p.state);
        let next = match wanted {
            // `0x749aa0`: a server move animates an enter where the seat does.
            Some(w) => {
                let state = cue
                    .then(|| seat_rec(&w).and_then(enter_state))
                    .flatten()
                    .unwrap_or(SEATED);
                Some(Passenger { state, ..w })
            }
            // An exit animates from a seat that allows it, under a server move or a seat
            // flagged to animate any exit (`flagsB & 0x1000000`).
            None => held_c.and_then(|h| {
                let seat = seat_rec(&h)?;
                let allowed = cue || seat.flags_b & 0x100_0000 != 0;
                let voluntary = flags2.is_some_and(|f| f.0 & 0x40 != 0);
                let state = allowed.then(|| exit_state(seat, voluntary)).flatten()?;
                Some(Passenger { state, ..h })
            }),
        };
        // `0x74ad70`: an animated change whose end lies too far goes straight to its last state.
        let far = |p: &Passenger| {
            let at = |g: Option<Entity>| {
                g.and_then(|e| positions.get(e).ok())
                    .map(|t| t.translation())
            };
            at(Some(e))
                .zip(at(index.0.get(&p.vehicle).copied()))
                .is_some_and(|(from, to)| skips_motion(from, to))
        };
        let next = match next {
            Some(p) if matches!(p.state, 1 | 2) && far(&p) => {
                Some(Passenger { state: SEATED, ..p })
            }
            Some(p) if matches!(p.state, 4 | 5) && far(&p) => None,
            other => other,
        };
        let to = next.map_or(0, |p| p.state);
        let seat_side = next.or(held_c).expect("one side is seated");
        debug!(
            "vehicle: passenger {guid:#x} state {from} -> {to} on {:#x} seat {} at {now:.3} s \
             (server move {cue})",
            seat_side.vehicle, seat_side.seat
        );
        match next {
            Some(p) => {
                commands.entity(e).insert(p);
            }
            None => {
                commands.entity(e).remove::<Passenger>();
            }
        }
        if matches!(to, 1 | 2 | 4 | 5) {
            let mut t = Transit::at(now);
            if let Some(seat) = seat_rec(&seat_side) {
                if to == 1 {
                    t.end_s = Some(pre_delay_end(now, seat.enter_pre_delay));
                } else if to == 4 {
                    t.end_s = Some(pre_delay_end(now, seat.exit_pre_delay));
                }
            }
            commands.entity(e).insert(t);
        } else {
            commands.entity(e).remove::<Transit>();
        }
        // Every state change clears our seat's stop (`0x7489c0`); our own seated or cleared state
        // syncs the mover (`0x748fd1`, `0x748ff4`).
        if guid == me {
            stop.at = None;
            if matches!(to, 0 | 3) {
                commands.queue(|world: &mut World| {
                    crate::player::mover_sync::sync_at_site(world, true);
                });
            }
        }
        let post = signal(&ctx, guid, from, to, &seat_side, &root, &vehicle_of);
        commands.queue(move |world: &mut World| post.raise(world));
    }
}

/// The vehicle-anim wait's reads and its play: who waits, the vehicle's animation state, per-bone
/// slots, grab events, and the one-shot that plays the seat anim on the vehicle.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct VehicleWaits<'w, 's> {
    held: Query<'w, 's, &'static TransitWait>,
    anims: Query<
        'w,
        's,
        (
            &'static crate::creature_anim::AnimDriver,
            &'static AnimationPlayer,
            &'static AnimationTransitions,
            &'static benilla_assets::ModelAnimations,
            Option<&'static benilla_world::rig_anim::KeyBoneAnims>,
        ),
    >,
    /// The vehicles whose model queues the anim until it loads.
    loading: Query<'w, 's, (), With<crate::creature_anim::LoadSeat>>,
    anim_data: Option<Res<'w, crate::creature_anim::AnimData>>,
    anim_events: Option<MessageReader<'w, 's, crate::creature_anim::AnimSoundEvent>>,
    seq: Option<ResMut<'w, crate::creature_anim::PlaySeq>>,
    out: Option<MessageWriter<'w, crate::creature_anim::EmoteAnim>>,
}

impl VehicleWaits<'_, '_> {
    /// Play the seat's anim on the vehicle (`0x756f80`): on `key_bone`'s subtree when in `0..35`
    /// (excluding 26), else on the whole model.
    fn play(&mut self, commands: &mut Commands, vehicle: Entity, anim: u16, key_bone: Option<u8>) {
        if let Some(kb) = key_bone {
            let catalog = self.anim_data.as_deref().map(|d| &d.0);
            if let Ok((_, _, _, anims, _)) = self.anims.get(vehicle) {
                if anims.pose.key_bone(kb).is_some() {
                    if let Some(clip) =
                        crate::creature_anim::resolved_clip_index(anims, anim, catalog)
                    {
                        let duration = anims.clips[clip].duration;
                        super::ride::key_bones(commands, vehicle, move |k| {
                            k.play(kb, clip, duration, false);
                        });
                    }
                }
            }
            return;
        }
        let seq = self.seq.as_mut().map_or(0, |s| s.next());
        if let Some(out) = self.out.as_mut() {
            out.write(crate::creature_anim::EmoteAnim {
                entity: vehicle,
                anim_id: anim,
                seq,
                via_player: false,
                play: crate::creature_anim::AnimPlayFlags(
                    crate::creature_anim::AnimPlayFlags::SEAT,
                ),
            });
        }
    }

    /// The wait is over: its fixed time has passed (`0x748070`), a matching `$VG0`..`$VG8` grab
    /// event fired on an enter (`0x747930`), the vehicle's anim has ended, or 3 s have (`0x7490c0`).
    fn done(&self, w: &TransitWait, now: f64, grab_events: &[(Entity, [u8; 4])]) -> bool {
        let waited = now - w.start_s;
        if waited >= VEHICLE_WAIT_MAX_S {
            return true;
        }
        if let Some(until) = w.until_s {
            return now >= until;
        }
        if let Some(kb) = w.key_bone {
            let Ok((_, _, _, anims, kba)) = self.anims.get(w.vehicle) else {
                return waited > 0.1;
            };
            let Some(slot) = kba.and_then(|k| k.get(kb)) else {
                // Inserted via commands on the first frame; if still absent after a frame, done.
                return waited > 0.1;
            };
            if w.entering {
                if let Some(clip) = anims.clips.get(slot.clip) {
                    let grabbed = clip.events.iter().any(|ev| {
                        is_grab_event(ev.ident, w.seat)
                            && ev.time > slot.prev_elapsed
                            && ev.time <= slot.elapsed
                    });
                    if grabbed {
                        return true;
                    }
                }
            }
            // A ride loop on the bone cut the anim or followed its end (`0x748f91`, `0x757396`).
            return slot.finished || slot.looping;
        }
        if w.entering
            && grab_events
                .iter()
                .any(|&(e, ident)| e == w.vehicle && is_grab_event(ident, w.seat))
        {
            return true;
        }
        let catalog = self.anim_data.as_deref().map(|d| &d.0);
        let live = self
            .anims
            .get(w.vehicle)
            .is_ok_and(|(drv, player, tr, anims, _)| {
                crate::creature_anim::oneshot_is_live(drv, player, tr, anims, catalog)
            });
        // The play lands a frame after it is sent, or as the model loads.
        !live && !self.loading.contains(w.vehicle) && waited > 0.1
    }
}

/// What a transition's signals read.
struct SignalCtx<'a> {
    me: u64,
    my_root: u64,
    group: Option<&'a crate::ui_party::GroupState>,
    tables: &'a VehicleTables,
}

/// One state change's interface signals, raised at its step: the setter's slider update when the
/// passenger or its vehicle is the mover (`0x748eae`), the transition events of our player or a
/// group member or its pet (`0x74ad70` -> `0x749fb0`), then `VEHICLE_PASSENGERS_CHANGED` for one
/// touching our chain.
#[derive(Clone, Debug)]
pub(crate) struct Posted {
    unit: u64,
    vehicle: u64,
    transition: Option<Transition>,
    passengers_changed: bool,
    /// The change runs the death anim a dead passenger's seat held back (`0x748ce3`-`0x748cf2`).
    ends_seat: bool,
}

impl Posted {
    /// Raise the change's signals in their order, each at its step with the `World` lent.
    pub(crate) fn raise(self, world: &mut World) {
        if self.ends_seat {
            crate::death::seat_left_dead(world, self.unit);
        }
        let mover = world
            .get_resource::<super::control::MoverGlobal>()
            .map_or(0, |m| m.0);
        if mover != 0 && (mover == self.unit || mover == self.vehicle) {
            super::control::update_sliders(world, Some(mover));
        }
        if let Some(t) = self.transition {
            crate::ui_script::safe_world::lend(world, |s| fire_transition(s, &t));
        }
        if self.passengers_changed {
            crate::ui_script::safe_world::raise(world, "VEHICLE_PASSENGERS_CHANGED", Vec::new());
        }
    }
}

/// `0x749650`: a transition's events bit by bit, each once per token naming the unit (`0x748810`
/// for the two enters, the unit signal for the exiting, the exit sound for the exited).
pub(crate) fn fire_transition(script: &mut benilla_ui::script::UiScript, t: &Transition) {
    use benilla_ui::script::ScriptValue;
    let bits = event_bits(t.from, t.to);
    let enter = |name: &str, script: &mut benilla_ui::script::UiScript| {
        script.fire_unit_event(
            t.unit,
            name,
            vec![
                ScriptValue::Bool(t.vehicle_ui),
                ScriptValue::Str(t.skin.to_string()),
                ScriptValue::Str(t.sound.clone()),
                ScriptValue::Bool(t.control_seat),
                ScriptValue::Int(i64::from(t.indicator)),
            ],
        )
    };
    if bits & 1 != 0 {
        enter("UNIT_ENTERING_VEHICLE", script);
    }
    if bits & 2 != 0 {
        enter("UNIT_ENTERED_VEHICLE", script);
    }
    if bits & 4 != 0 {
        script.fire_unit_event(t.unit, "UNIT_EXITING_VEHICLE", vec![]);
    }
    if bits & 8 != 0 {
        script.fire_unit_event(
            t.unit,
            "UNIT_EXITED_VEHICLE",
            vec![ScriptValue::Str(t.sound.clone())],
        );
    }
}

/// A transition's event facts off `seat` and the vehicle's record `rec` (`0x748810`); the sound
/// is the seat's enter sound for an enter, its exit sound otherwise (`0x74970f`).
fn transition(
    tables: &VehicleTables,
    unit: u64,
    from: u8,
    to: u8,
    seat: Option<&VehicleSeatRec>,
    indicator: u32,
) -> Transition {
    let entering = matches!(to, 1..=3);
    Transition {
        unit,
        from,
        to,
        vehicle_ui: seat.is_some_and(|s| s.flags & 0x2000_0000 != 0),
        skin: seat.map_or("", |s| skin_name(s.ui_skin)),
        sound: seat
            .map(|s| {
                let id = if entering {
                    s.enter_ui_sound_id
                } else {
                    s.exit_ui_sound_id
                };
                tables.sound_name(id).to_string()
            })
            .unwrap_or_default(),
        control_seat: seat.is_some_and(|s| s.flags & 0x800 != 0),
        indicator,
    }
}

/// One state change's signals: `VEHICLE_PASSENGERS_CHANGED` for one touching our chain
/// (`0x74ad70`), and the transition events for our player or a group member or its pet
/// (`0x749fb0`, the party and raid tests `0x52c8c0` and `0x573200`).
fn signal<'v>(
    ctx: &SignalCtx<'_>,
    guid: u64,
    from: u8,
    to: u8,
    seat_side: &Passenger,
    root: &impl Fn(u64) -> u64,
    vehicle_of: &impl Fn(u64) -> Option<&'v Vehicle>,
) -> Posted {
    // The vehicle's root against ours, before or after the change, on a step to or from 0 or 3.
    let settles = |s: u8| s == 0 || s == SEATED;
    let passengers_changed = (root(seat_side.vehicle) == ctx.my_root || guid == ctx.me)
        && (settles(from) || settles(to));
    let in_group = guid == ctx.me || ctx.group.is_some_and(|g| g.is_member_or_pet(guid));
    let transition = in_group.then(|| {
        let tables = ctx.tables;
        let vehicle = vehicle_of(seat_side.vehicle);
        let rec = vehicle.and_then(|v| tables.vehicle(v.id));
        let seat = vehicle.and_then(|v| tables.seat(v.id, usize::from(seat_side.seat)));
        transition(
            tables,
            guid,
            from,
            to,
            seat,
            rec.map_or(0, |r| r.ui_indicator_id),
        )
    });
    Posted {
        unit: guid,
        vehicle: seat_side.vehicle,
        transition,
        passengers_changed,
        ends_seat: from != 5 && matches!(to, 0 | 5),
    }
}

/// The party stats' seat arm (`0x6cf740`, update flag `0x80000`): a seat id with a row enters it,
/// with no vehicle record (`0x6cf988`); any other leaves the seat (`0x6cf9a3`). Raised in the
/// handler's turn, for any member, held or not.
pub(crate) fn party_seat_events(
    ui: &mut crate::ui_script::live::UiEvents,
    tables: &VehicleTables,
    guid: u64,
    seat_id: u32,
) {
    let t = match tables.catalog.seats.get(&seat_id) {
        Some(seat) => transition(tables, guid, 0, SEATED, Some(seat), 0),
        None => transition(tables, guid, SEATED, 0, None, 0),
    };
    ui.write(move |s| fire_transition(s, &t));
}

/// Run each transition to its next state at its end (`0x74af70`): the pre-delay to the motion,
/// the motion to seated or to none.
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // a Bevy system's full input set
pub(super) fn advance_transits(
    mut commands: Commands,
    units: Query<(Entity, &Guid, &Passenger, Option<&Transit>)>,
    vehicles: Query<&Vehicle>,
    index: Res<GuidIndex>,
    self_guid: Res<SelfGuid>,
    group: Option<Res<crate::ui_party::GroupState>>,
    tables: Res<VehicleTables>,
    mut stop: ResMut<super::SeatStop>,
    time: Res<Time<Real>>,
    positions: Query<&GlobalTransform>,
) {
    let now = time.elapsed_secs_f64();
    if units.iter().all(|(.., t)| t.is_none()) {
        return;
    }
    let vehicle_of = |guid: u64| index.0.get(&guid).and_then(|&e| vehicles.get(e).ok());
    // Each passenger's vehicle, for the chain roots the signals compare.
    let rides: std::collections::HashMap<u64, u64> =
        units.iter().map(|(_, g, p, _)| (g.0, p.vehicle)).collect();
    let root = |mut guid: u64| {
        for _ in 0..8 {
            match rides.get(&guid) {
                Some(&v) => guid = v,
                None => break,
            }
        }
        guid
    };
    let me = self_guid.0.unwrap_or(0);
    let ctx = SignalCtx {
        me,
        my_root: root(me),
        group: group.as_deref(),
        tables: &tables,
    };
    for (e, guid, p, t) in &units {
        let Some(t) = t else { continue };
        let Some(end) = t.end_s.filter(|&end| now >= end) else {
            continue;
        };
        let from = p.state;
        // The pre-delay's end posts again (`0x74af70` -> `0x74ad70`): a far end goes straight to
        // the last state.
        let far = || {
            let at = |g: Option<Entity>| {
                g.and_then(|e| positions.get(e).ok())
                    .map(|t| t.translation())
            };
            at(Some(e))
                .zip(at(index.0.get(&p.vehicle).copied()))
                .is_some_and(|(from, to)| skips_motion(from, to))
        };
        let to = match from {
            1 if far() => SEATED,
            1 => 2,
            2 => SEATED,
            4 if far() => 0,
            4 => 5,
            5 => 0,
            _ => continue,
        };
        let seat_side = *p;
        debug!(
            "vehicle: passenger {:#x} state {from} -> {to} on {:#x} seat {} at {now:.3} s \
             (timed, due {end:.3} s)",
            guid.0, p.vehicle, p.seat
        );
        // Written through commands, ahead of the change's post.
        match to {
            0 => {
                commands.entity(e).remove::<(Passenger, Transit)>();
            }
            SEATED => {
                commands
                    .entity(e)
                    .insert(Passenger {
                        state: SEATED,
                        ..*p
                    })
                    .remove::<Transit>();
            }
            _ => {
                commands
                    .entity(e)
                    .insert((Passenger { state: to, ..*p }, Transit::at(end)));
            }
        }
        if guid.0 == me {
            stop.at = None;
        }
        // The change's post, raised once its write applies and ahead of the next change's.
        let post = signal(&ctx, guid.0, from, to, &seat_side, &root, &vehicle_of);
        commands.queue(move |world: &mut World| post.raise(world));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The IoC catapult's second seat: its enter waits a fixed 0.6 s on vehicle anim 112, its
    /// exit 0.35 s on 107 for a unit without extra flag `0x40`; a seat without the flags waits
    /// on nothing.
    #[test]
    fn a_seat_s_vehicle_anim_holds_the_change() {
        let seat = VehicleSeatRec {
            flags: 0x7b5b_000b,
            vehicle_anims: [112, 107, 111],
            vehicle_anim_bones: [-1, -1, -1],
            vehicle_enter_anim_delay: 0.6,
            vehicle_exit_anim_delay: 0.35,
            ..Default::default()
        };
        assert_eq!(vehicle_wait(&seat, true, 0), Some((112, None, Some(0.6))));
        assert_eq!(vehicle_wait(&seat, false, 0), Some((107, None, Some(0.35))));
        assert_eq!(
            vehicle_wait(&seat, false, 0x40),
            None,
            "0x40 asks for 0x40000"
        );
        let driver = VehicleSeatRec {
            flags: 0x7310_8c0b,
            vehicle_anims: [-1, 107, 111],
            vehicle_anim_bones: [-1, -1, -1],
            ..Default::default()
        };
        assert_eq!(vehicle_wait(&driver, true, 0), None);
        assert_eq!(vehicle_wait(&driver, false, 0), None);
        let unfixed = VehicleSeatRec {
            flags: 0x40_0000,
            vehicle_anims: [112, -1, -1],
            vehicle_anim_bones: [4, -1, -1],
            vehicle_enter_anim_delay: 9.0,
            ..Default::default()
        };
        assert_eq!(vehicle_wait(&unfixed, true, 0), Some((112, Some(4), None)));
    }

    /// `0x756f80` maps bones `0..35` (excluding 26) to that key bone and everything else to whole
    /// model; `0x747930` matches `$VG0` for any seat and `$VG1`..`$VG8` for seats 0..7.
    #[test]
    fn vehicle_bone_mapping_and_grab_events_match_reference() {
        assert_eq!(vehicle_anim_bone(-1), None);
        assert_eq!(vehicle_anim_bone(0), Some(0));
        assert_eq!(vehicle_anim_bone(25), Some(25));
        assert_eq!(vehicle_anim_bone(26), None);
        assert_eq!(vehicle_anim_bone(34), Some(34));
        assert_eq!(vehicle_anim_bone(35), None);

        assert!(is_grab_event(*b"$VG0", 0));
        assert!(is_grab_event(*b"$VG0", 3));
        assert!(is_grab_event(*b"$VG1", 0));
        assert!(!is_grab_event(*b"$VG1", 1));
        assert!(is_grab_event(*b"$VG2", 1));
        assert!(is_grab_event(*b"$VG8", 7));
        assert!(!is_grab_event(*b"$VT0", 0));
    }

    use std::sync::Arc;

    use benilla_formats::{VehicleCatalog, VehicleRec, VehicleSeatRec};
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::ObjectFields;
    use bevy::ecs::system::RunSystemOnce;

    const ME: u64 = 0x10;
    const CART: u64 = 0xF150_0000_0000_0001;
    const STRANGER: u64 = 0x20;
    const OTHER_CART: u64 = 0xF150_0000_0000_0002;

    fn rider(vehicle: u64, seat: i8) -> TransportRider {
        TransportRider {
            transport_guid: vehicle,
            local_pos: [0.0; 3],
            local_orientation: 0.0,
            seat,
        }
    }

    fn world() -> (World, Entity, Entity) {
        let mut w = World::new();
        let mut index = GuidIndex::default();
        let mut spawn = |w: &mut World, guid: u64| {
            let e = w
                .spawn((
                    Guid(guid),
                    ObjectStore(
                        ObjectFields::from_pairs(&[(
                            benilla_protocol::field::FIELD_OBJECT_TYPE,
                            0x9,
                        )])
                        .into_created(ObjectType::Unit),
                    ),
                ))
                .id();
            index.0.insert(guid, e);
            e
        };
        let me = spawn(&mut w, ME);
        let cart = spawn(&mut w, CART);
        let stranger = spawn(&mut w, STRANGER);
        let other = spawn(&mut w, OTHER_CART);
        for v in [cart, other] {
            w.entity_mut(v).insert(Vehicle {
                id: 36,
                raw_facing: 0.0,
            });
        }
        w.entity_mut(stranger).insert(rider(OTHER_CART, 0));
        w.insert_resource(index);
        w.insert_resource(SelfGuid(Some(ME)));
        let mut cat = VehicleCatalog::default();
        cat.vehicles.insert(
            36,
            VehicleRec {
                id: 36,
                seat_ids: [7, 0, 0, 0, 0, 0, 0, 0],
                ui_indicator_id: 5,
                ..Default::default()
            },
        );
        cat.seats.insert(
            7,
            VehicleSeatRec {
                id: 7,
                flags: 0x2000_0000 | 0x800,
                ui_skin: 1,
                ..Default::default()
            },
        );
        w.insert_resource(VehicleTables {
            catalog: Arc::new(cat),
            ..Default::default()
        });
        w.init_resource::<super::super::SeatStop>();
        w.init_resource::<Time<Real>>();
        // A VM whose listener logs every event with its arguments; `"player"` names us.
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script.set_unit_guids(&benilla_ui::script::UnitGuids {
            player: ME,
            ..Default::default()
        });
        script
            .run(
                "LOG = {} local f = CreateFrame('Frame') f:RegisterAllEvents() \
                 f:SetScript('OnEvent', function(_, e, ...) \
                   local t = { e } for i = 1, select('#', ...) do t[#t + 1] = tostring((select(i, ...))) end \
                   LOG[#LOG + 1] = table.concat(t, ' ') end)",
            )
            .unwrap();
        w.insert_non_send_resource(script);
        (w, me, cart)
    }

    /// The events the VM heard since the last look.
    fn heard(w: &mut World) -> Vec<String> {
        w.non_send_resource::<benilla_ui::script::UiScript>()
            .eval::<Vec<String>>("local t = LOG LOG = {} return t")
            .unwrap()
    }

    /// Our player boards a control seat with the vehicle UI and leaves it again, each change's
    /// events then `VEHICLE_PASSENGERS_CHANGED` at its step; a stranger seated on another vehicle
    /// is a passenger with no events.
    #[test]
    fn our_player_boards_and_leaves_with_the_seat_facts() {
        let (mut w, me, _) = world();
        w.entity_mut(me).insert(rider(CART, 0));
        w.run_system_once(track_passengers).unwrap();
        assert_eq!(
            w.entity(me).get::<Passenger>(),
            Some(&Passenger {
                vehicle: CART,
                seat: 0,
                state: SEATED,
            })
        );
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERING_VEHICLE player true Mechanical  true 5",
                "UNIT_ENTERED_VEHICLE player true Mechanical  true 5",
                "VEHICLE_PASSENGERS_CHANGED",
            ],
            "the stranger is silent"
        );
        w.entity_mut(me).remove::<TransportRider>();
        w.run_system_once(track_passengers).unwrap();
        assert!(w.entity(me).get::<Passenger>().is_none());
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_EXITING_VEHICLE player",
                "UNIT_EXITED_VEHICLE player ",
                "VEHICLE_PASSENGERS_CHANGED",
            ]
        );
    }

    /// A dead passenger's death runs as its seat state goes to 5 or 0 (`0x748ce3`-`0x748cf2`), ahead
    /// of the exit's signals: our own refresh is `PLAYER_DEAD` (`0x520fa2`), and nothing at any
    /// other step or health.
    #[test]
    fn a_dead_passenger_dies_as_its_seat_ends() {
        for (health, dies) in [(0, true), (5, false)] {
            let (mut w, me, _) = world();
            w.init_resource::<crate::ui_script::live::UiEvents>();
            let died = |w: &mut World| {
                let mut ui = w.resource_mut::<crate::ui_script::live::UiEvents>();
                !ui.take_fired("PLAYER_DEAD").is_empty()
            };
            w.entity_mut(me).insert((
                ObjectStore(
                    ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, health),
                    ])
                    .into_created(ObjectType::Player),
                ),
                rider(CART, 0),
            ));
            w.run_system_once(track_passengers).unwrap();
            assert!(!died(&mut w), "seated at {health}");
            w.entity_mut(me).remove::<TransportRider>();
            w.run_system_once(track_passengers).unwrap();
            assert_eq!(died(&mut w), dies, "at {health}");
        }
    }

    /// The party stats' seat arm: a seat id with a row enters it with no vehicle record, any other
    /// leaves.
    #[test]
    fn the_party_stats_seat_arm_enters_and_leaves() {
        let (mut w, ..) = world();
        let tables = w.resource::<VehicleTables>().clone();
        let mut ui = crate::ui_script::live::UiEvents::default();
        party_seat_events(&mut ui, &tables, ME, 7);
        party_seat_events(&mut ui, &tables, ME, 0);
        w.insert_resource(ui);
        crate::ui_script::live::fire_handler_events(&mut w);
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERING_VEHICLE player true Mechanical  true 0",
                "UNIT_ENTERED_VEHICLE player true Mechanical  true 0",
                "UNIT_EXITING_VEHICLE player",
                "UNIT_EXITED_VEHICLE player ",
            ]
        );
    }

    /// A server move onto an animated seat runs the pre-delay and the motion before the seat,
    /// firing entering first and entered last.
    #[test]
    fn a_cued_enter_animates_through_its_states() {
        let (mut w, me, _) = world();
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        let seat = cat.seats.get_mut(&7).unwrap();
        seat.flags |= 0x1;
        seat.enter_speed = 2.0;
        seat.enter_pre_delay = 0.5;
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        w.entity_mut(me).insert((rider(CART, 0), TransitionCue));
        w.run_system_once(track_passengers).unwrap();
        assert_eq!(w.entity(me).get::<Passenger>().unwrap().state, 1);
        assert!(
            w.entity(me).get::<TransitionCue>().is_none(),
            "the cue is spent"
        );
        let t = *w.entity(me).get::<Transit>().unwrap();
        assert_eq!(t.end_s, Some(t.start_s + 0.5));
        // Past the pre-delay: the motion, whose end the drawing fills; then seated.
        w.resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_secs(1));
        w.run_system_once(advance_transits).unwrap();
        assert_eq!(w.entity(me).get::<Passenger>().unwrap().state, 2);
        w.entity_mut(me).get_mut::<Transit>().unwrap().end_s = Some(0.0);
        w.run_system_once(advance_transits).unwrap();
        assert_eq!(w.entity(me).get::<Passenger>().unwrap().state, SEATED);
        assert!(w.entity(me).get::<Transit>().is_none());
        // Entering at the first step, entered at the seat; each step to or from 0 or 3 touches
        // our chain.
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERING_VEHICLE player true Mechanical  true 5",
                "VEHICLE_PASSENGERS_CHANGED",
                "UNIT_ENTERED_VEHICLE player true Mechanical  true 5",
                "VEHICLE_PASSENGERS_CHANGED",
            ]
        );
    }

    /// A server move onto an animated seat 200 yd off goes straight to the seat in one post, its
    /// two enter events and one `VEHICLE_PASSENGERS_CHANGED` (`0x74ad70`); its exit straight off.
    #[test]
    fn a_far_animated_change_posts_once_at_its_last_state() {
        let (mut w, me, cart) = world();
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        let seat = cat.seats.get_mut(&7).unwrap();
        seat.flags |= 0x1 | 0x8000;
        seat.enter_speed = 2.0;
        seat.enter_pre_delay = 0.5;
        seat.exit_speed = 2.0;
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        w.entity_mut(me)
            .insert(GlobalTransform::from_translation(Vec3::new(
                200.0, 0.0, 0.0,
            )));
        w.entity_mut(cart).insert(GlobalTransform::default());
        w.entity_mut(me).insert((rider(CART, 0), TransitionCue));
        w.run_system_once(track_passengers).unwrap();
        assert_eq!(w.entity(me).get::<Passenger>().unwrap().state, SEATED);
        assert!(w.entity(me).get::<Transit>().is_none());
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_ENTERING_VEHICLE player true Mechanical  true 5",
                "UNIT_ENTERED_VEHICLE player true Mechanical  true 5",
                "VEHICLE_PASSENGERS_CHANGED",
            ]
        );
        w.entity_mut(me)
            .remove::<TransportRider>()
            .insert(TransitionCue);
        w.run_system_once(track_passengers).unwrap();
        assert!(w.entity(me).get::<Passenger>().is_none());
        assert_eq!(
            heard(&mut w),
            [
                "UNIT_EXITING_VEHICLE player",
                "UNIT_EXITED_VEHICLE player ",
                "VEHICLE_PASSENGERS_CHANGED",
            ]
        );
    }

    /// The control grant during our seat's wait on its vehicle's enter anim: the setter's flush of
    /// our player (`0x6ee920` -> `0x6ed7e0`) ends the wait and runs the held enter inside its
    /// call (`0x748230` at `0x6ed822`, `0x747990` at `0x74828c`), where the frame's tracking
    /// would still wait.
    #[test]
    fn the_setter_s_flush_ends_a_vehicle_wait_and_seats_in_its_call() {
        let (mut w, me, cart) = world();
        let (tx, _rx) = crossbeam_channel::unbounded();
        w.insert_resource(crate::net::NetCommands(tx));
        w.init_resource::<crate::player::Player>();
        w.insert_resource(super::super::MoverGlobal(ME));
        w.entity_mut(me).insert((
            rider(CART, 0),
            TransitionCue,
            TransitWait {
                start_s: 0.0,
                until_s: Some(2.5),
                vehicle: cart,
                seat: 0,
                entering: true,
                key_bone: None,
                cue: true,
            },
        ));
        w.run_system_once(track_passengers).unwrap();
        assert!(w.entity(me).get::<Passenger>().is_none(), "the frame waits");
        assert!(heard(&mut w).is_empty());
        super::super::set_active_mover(&mut w, CART);
        assert!(
            w.entity(me).get::<TransitWait>().is_none(),
            "the wait ended"
        );
        assert_eq!(
            w.entity(me)
                .get::<Passenger>()
                .map(|p| (p.vehicle, p.state)),
            Some((CART, SEATED)),
            "seated in the setter's call"
        );
        assert!(heard(&mut w)
            .iter()
            .any(|e| e == "UNIT_ENTERED_VEHICLE player true Mechanical  true 5"));
    }

    /// A server's exit whose seat plays an anim on the whole vehicle: the play ends the seat's own
    /// ride loop there (`0x7479e0`), and the wait lasts while the vehicle's model loads
    /// (`0x832ae4`), at most 3 s (`0x748070`).
    #[test]
    fn an_exits_vehicle_anim_ends_its_ride_loop_and_waits_out_a_loading_model() {
        use crate::creature_anim::LoadSeat;
        use crate::vehicle::VehicleSeatLoop;
        let advance = |w: &mut World, ms| {
            w.resource_mut::<Time<Real>>()
                .advance_by(std::time::Duration::from_millis(ms));
            w.run_system_once(track_passengers).unwrap();
        };
        for loading in [false, true] {
            let (mut w, me, cart) = world();
            let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
            let seat = cat.seats.get_mut(&7).unwrap();
            seat.flags |= 0x8_0000;
            seat.vehicle_anims = [-1, 107, -1];
            seat.vehicle_anim_bones = [-1; 3];
            w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
            w.entity_mut(me).insert(rider(CART, 0));
            w.run_system_once(track_passengers).unwrap();
            w.entity_mut(cart)
                .insert(VehicleSeatLoop(vec![(0, 111), (1, 112)]));
            if loading {
                w.entity_mut(cart).insert(LoadSeat::default());
            }
            w.entity_mut(me)
                .remove::<TransportRider>()
                .insert(TransitionCue);
            w.run_system_once(track_passengers).unwrap();
            assert!(w.entity(me).contains::<TransitWait>());
            assert_eq!(
                w.entity(cart).get::<VehicleSeatLoop>().unwrap().0,
                [(1, 112)]
            );
            advance(&mut w, 1000);
            assert_eq!(w.entity(me).contains::<Passenger>(), loading);
            advance(&mut w, 2100);
            assert!(!w.entity(me).contains::<Passenger>());
        }
    }

    /// A transport without a vehicle record seats nobody (`0x74b810`).
    #[test]
    fn no_vehicle_record_no_seat() {
        let (mut w, me, cart) = world();
        w.entity_mut(cart).remove::<Vehicle>();
        w.entity_mut(me).insert(rider(CART, 0));
        w.run_system_once(track_passengers).unwrap();
        assert!(w.entity(me).get::<Passenger>().is_none());
    }

    #[test]
    fn vehicle_transports_are_vehicles_and_players() {
        assert!(is_vehicle_transport(0xF150_0000_0000_0001), "a vehicle");
        assert!(is_vehicle_transport(0x0000_0000_0000_0010), "a player");
        assert!(!is_vehicle_transport(0x1FC0_0000_0000_2B10), "a boat");
        assert!(!is_vehicle_transport(0xF130_0000_0000_0001), "a creature");
        assert!(!is_vehicle_transport(0), "nobody");
    }

    /// `0x749fb0`: on, off, and a seat change.
    #[test]
    fn transitions_map_to_their_event_bits() {
        assert_eq!(event_bits(0, SEATED), 3, "entering, entered");
        assert_eq!(event_bits(SEATED, 0), 12, "exiting, exited");
        assert_eq!(event_bits(SEATED, SEATED), 3, "a seat change enters again");
        assert_eq!(event_bits(1, 2), 0);
        assert_eq!(event_bits(4, 5), 0);
        assert_eq!(event_bits(0, 1), 1);
    }
}
