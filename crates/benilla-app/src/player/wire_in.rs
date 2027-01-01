//! Server-authored movement edges applied to our mover, the inbound mirror of
//! [`super::movement_net`]. [`receive_server_moves`] runs in each forced-move packet's handler
//! step: a speed, a mode, a collision height, a knockback and a near teleport are queued there on
//! the mover at the handler's time. [`apply_server_moves`], called by [`super::control`] before
//! input, takes control changes, worldports, the take-control edge with the events held across it,
//! and the bare self-addressed move ([`apply_self_move`]): a `MSG_MOVE_*` naming our own guid,
//! which owes no ack and which the reference applies.

use crate::units::creature_anim::move_event::Repicks;
use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_protocol::MoveMode;
use bevy::prelude::*;

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_movement::blend::BLENDS;

use crate::units::creature_anim::{move_flags, wrap_pi};
use benilla_session::net::{
    ClientCommand, KnockBackMessage, MoveModeMessage, NetCommands, SelfCreateMover,
    SelfMoveMessage, SpeedChangeMessage, TeleportMessage, WorldportMessage,
};
use benilla_world::world_map::CurrentMap;

use super::camera::FlyCam;
use super::{movement_net, Player, SETTLE_TIMEOUT};

/// The pitch a login opens at when no saved camera pose names one.
const LOGIN_PITCH: f32 = -0.45;

/// The outgoing mover's flush (`0x6ee920` -> `0x6ed7e0`) on the body we drive, each queued event
/// in order (`0x6ed0f0` at `0x6ed84e`): the walk toggle's sets its run mode; a server's is applied
/// and acked through the move sender (`0x6ed70a`), the mover sync its ack runs inline
/// (`0x74167a`, `0x7415ce`); the input's channels are let go unsent by the halt that follows
/// (`0x6ed871` -> `0x6e9980`), whose stops send nothing (`send` 0 at `0x6e99bc`, `0x6e99f0`,
/// `0x6e9a32`). The setter's sync, gated at `0x7291a2`, takes the held keys up for the next mover
/// (`0x5fbbc0` at `0x729205`).
pub(super) fn flush_outgoing(world: &mut World, unit: Option<u64>) {
    flush_queue(world, true, unit);
}

/// The queue's flush (`0x6ed7e0`) on the body we drive, the unit `unit`: the blend bits leave its
/// second word first (`0x6ed7f3`), so no event's ack carries them; its passenger record's
/// wait on its vehicle ended, the held change run ([`crate::units::vehicle::flush_transit_wait`],
/// `0x6ed7f9`-`0x6ed829`); each queued event in order ([`flush_events`]); then the halt
/// (`0x6ed871` -> `0x6e9980`), which the outgoing mover's flush always runs (`halt_always`,
/// `0x6ee920` pushes 1) and the incoming one's only when no path without `0x400` holds the body
/// (`0x6ed85c`-`0x6ed86d`, `0x6ee870` pushes 0).
fn flush_queue(world: &mut World, halt_always: bool, unit: Option<u64>) {
    // The mover's second word: the one its statuses carry, and the block's own.
    let mut player = world.resource_mut::<Player>();
    player.modes.flags2 &= !BLENDS;
    player.driven.block.flags2 &= !BLENDS;
    let unit = unit.and_then(|g| {
        world
            .get_resource::<benilla_session::net::GuidIndex>()
            .and_then(|i| i.0.get(&g).copied())
    });
    if let Some(e) = unit {
        crate::units::vehicle::flush_transit_wait(world, e);
    }
    let decks = world
        .run_system_cached(|t: super::TransportQuery| super::driven::decks(&t))
        .unwrap_or_default();
    // The packet clock less the clock now (`0x86ae20`).
    let now_ms = crate::host::async_clock::now(world);
    let packet_offset = benilla_protocol::client_uptime_ms().wrapping_sub(now_ms);
    let sender = world.get_resource::<NetCommands>().map(|n| n.0.clone());
    // The loop reads the queue's head afresh each pass (`0x6ed832`), so what a sync queues
    // is flushed too.
    loop {
        let queued = world.resource_mut::<Player>().driven.queue.take();
        if queued.is_empty() {
            break;
        }
        flush_events(world, queued, &decks, packet_offset, sender.as_ref());
    }
    let mut player = world.resource_mut::<Player>();
    if halt_always || !player.path_holds() {
        let (flags, speed) = {
            let b = &player.driven.block;
            (b.flags, b.move_speed(false) as f32)
        };
        player.driven.repick.halted(flags, speed);
        player.driven.block.halt();
        player.move_flags = MoveFlags::empty();
        player.wire_tail = Default::default();
    }
    player.walking = player.driven.block.flags & benilla_movement::flags::WALKING != 0;
    // The events are the flushed unit's own, stamped before the body changes hands.
    if let Some(cue) = player.driven.repick.take() {
        let body = unit.or_else(|| {
            let mut q = world.query_filtered::<Entity, With<benilla_session::net::Embodied>>();
            q.single(world).ok()
        });
        stamp_repick(world, body, cue);
    }
}

/// Stamps a move event that re-picks on `unit`.
fn stamp_repick(world: &mut World, unit: Option<Entity>, cue: crate::net::MoveEventCue) {
    if let Some(mut u) = unit.and_then(|e| world.get_entity_mut(e).ok()) {
        match u.get_mut::<crate::net::MoveEventCue>() {
            Some(mut held) => held.tell(cue),
            None => {
                u.insert(cue);
            }
        }
    }
}

/// One batch of the flush's events, in order ([`flush_outgoing`]).
fn flush_events(
    world: &mut World,
    queued: Vec<super::move_queue::Queued>,
    decks: &[super::driven::Deck],
    packet_offset: u32,
    sender: Option<&crossbeam_channel::Sender<ClientCommand>>,
) {
    use super::move_queue::MoveEvent;
    for q in queued {
        match q.event {
            MoveEvent::RunMode { run } => world
                .resource_mut::<Player>()
                .driven
                .block
                .set_run_mode(run),
            MoveEvent::Server(ack) => {
                // A teleport still waiting on its transport is applied as the flush runs its
                // event (`0x6ed0f0`), which does not wait (`0x71c600` is the executor's alone).
                if let movement_net::OwedAck::Teleport(t) = ack {
                    let _ = world.run_system_cached_with(snap_flushed_teleport, t);
                }
                let asked = {
                    let mut player = world.resource_mut::<Player>();
                    let time = player.driven.last_ms.unwrap_or(q.time);
                    let mut asked =
                        super::driven::flush_server(&mut player, ack, time, decks, packet_offset);
                    if let Some(sender) = sender {
                        let ran = std::mem::take(&mut asked.ran);
                        movement_net::send_ran(sender, &mut player, ran);
                    }
                    asked
                };
                if asked.sync_halts {
                    super::mover_sync::halted(world);
                }
                if let Some(time) = asked.sync_at {
                    super::mover_sync::sync_at(world, true, time);
                }
            }
            _ => {}
        }
    }
}

/// The snap of a flushed teleport that waited on its transport ([`flush_events`]).
fn snap_flushed_teleport(
    In(t): In<TeleportMessage>,
    clock: crate::host::async_clock::AsyncClock,
    mut player: ResMut<Player>,
    mut cameras: Query<&mut FlyCam, With<Camera>>,
    transports: super::TransportQuery,
) {
    if player.teleport_wait != Some(t) {
        return;
    }
    player.teleport_wait = None;
    if let Ok(mut cam) = cameras.single_mut() {
        apply_teleport(
            &mut player,
            &mut cam,
            &t,
            &transports,
            clock.frame().elapsed_secs(),
        );
    }
}

/// Our player's hand-over status, `CMSG_MOVE_NOT_ACTIVE_MOVER` (`0x2d1` at `0x7290fd`): its own
/// block's as the flush halted it, with its seat or deck (`0x71f0c0`).
fn send_not_active_mover(net_cmds: &NetCommands, player: &mut Player, me: u64) {
    super::move_trace::mover_claim("NOT_ACTIVE_MOVER", me);
    let transport = player
        .transport_clock
        .fill_mover(movement_net::wire_transport(player));
    // The mover is being handed over: the next one's boarding is no change of transport.
    player.transport_clock.hand_over();
    let b = player.driven.block;
    let flags =
        movement_net::outbound_flags(b.flags, transport.is_some()) | player.modes.wire_flags();
    // Our body's second word, and its pitch where either word writes one (`0x4f4ed0`).
    let flags2 = player.move_flags2();
    let pitches = movement_net::pitches(flags, flags2);
    let pos = bevy_to_wow(player.pos);
    let facing = player.face_yaw.rem_euclid(std::f32::consts::TAU);
    let pitch = if pitches { player.mover_pitch } else { 0.0 };
    let _ = net_cmds.0.send(ClientCommand::NotActiveMover {
        guid: me,
        flags,
        flags2,
        pos,
        orientation: facing,
        pitch,
        fall_time: b.fall_time_ms,
        jump: flags
            .intersects(crate::units::creature_anim::move_flags::FALLING)
            .then_some(benilla_protocol::JumpInfo {
                zspeed: b.fall_velocity,
                cos_angle: b.move_dir_2d.x,
                sin_angle: b.move_dir_2d.y,
                xy_speed: b.current_speed,
            }),
        transport,
    });
    // A movement send: a position report, its angles the last sent (`0x71f0c0`).
    player.last_pos = pos;
    player.reported_angles.stamp(facing, pitch, pitches);
}

/// The world-entry grant of the active player's init (`0x6e7f50`): our body is in control again
/// (`0x6e80b6`). A possession in hand keeps its own state.
fn hand_back_control(player: &mut Player) {
    if player.foreign_mover.is_none() {
        player.control_lost = false;
    }
}

/// [`hand_back_control`] at our own create's step, our unit's control bit set (`0x6e80b6`), so a
/// control update later in the same poll wins.
pub(crate) fn hand_back_control_at_create(world: &mut World) {
    let me = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|g| g.0);
    if let Some(e) = me.and_then(|g| unit_entity(world, g)) {
        world.entity_mut(e).insert(LocalControl);
    }
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        hand_back_control(&mut player);
    }
}

/// A unit's local-control bit (`[unit+0xa30] & 0x400`), which the control update writes
/// (`0x71c930`) and the mover setter's callers test (`0x714ac0`).
#[derive(Component, Clone, Copy, Debug, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct LocalControl;

/// The one control update held for a unit not in view (`[0xca1248]`, `[0xca1250]`), replayed at
/// that unit's create.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeferredControl(pub(crate) Option<(u64, bool)>);

/// The deferral's store (`0x716060`): a held grant for another unit keeps its slot against a
/// revoke (`0x716087`-`0x716092`); anything else takes it.
fn defer_control(world: &mut World, guid: u64, allow: bool) {
    let mut slot = world.get_resource_or_init::<DeferredControl>();
    let keep = slot
        .0
        .is_some_and(|(held, held_allow)| held != guid && held_allow && !allow);
    if !keep {
        slot.0 = Some((guid, allow));
    }
}

/// The unit system's init empties the slot (`0x742b85`).
pub(crate) fn clear_deferred_control(world: &mut World) {
    if let Some(mut slot) = world.get_resource_mut::<DeferredControl>() {
        slot.0 = None;
    }
}

/// The unit `guid` names, held as a unit (`0x4d4db0`, mask 8).
fn unit_entity(world: &World, guid: u64) -> Option<Entity> {
    let e = *world
        .get_resource::<benilla_session::net::GuidIndex>()?
        .0
        .get(&guid)?;
    world
        .get::<benilla_session::net::ObjectStore>(e)
        .is_some_and(benilla_session::net::ObjectStore::is_unit)
        .then_some(e)
}

/// Whether `guid` is a held unit with its local-control bit set (`0x714ac0`).
pub(crate) fn in_local_control(world: &World, guid: u64) -> bool {
    unit_entity(world, guid).is_some_and(|e| world.get::<LocalControl>(e).is_some())
}

/// The active camera's target (`[camera+0x88]`, set at `0x4f6f50`): the far-sight toggle's
/// object, else our player (`0x5186a0`).
fn camera_target(world: &World) -> Option<u64> {
    world
        .get_resource::<crate::player::far_sight::FarSightCamera>()
        .and_then(|c| c.0)
        .or_else(|| {
            world
                .get_resource::<benilla_session::net::SelfGuid>()
                .and_then(|g| g.0)
        })
}

/// `SMSG_CLIENT_CONTROL_UPDATE` in its handler's step (`0x72d0b0`): a unit in view runs the update
/// (`0x72d101`), any other is deferred to its create (`0x72d11b`).
pub(crate) fn control_update(world: &mut World, guid: u64, allow: bool) {
    match unit_entity(world, guid) {
        Some(e) => run_control_update(world, e, guid, allow),
        None => defer_control(world, guid, allow),
    }
}

/// A unit's create (`0x7401e6`) or revive (`0x74039f`) replays the update deferred for it and
/// empties the slot.
pub(crate) fn replay_deferred_control(world: &mut World, guid: u64) {
    let Some((held, allow)) = world.get_resource::<DeferredControl>().and_then(|d| d.0) else {
        return;
    };
    if held != guid {
        return;
    }
    if let Some(e) = unit_entity(world, guid) {
        run_control_update(world, e, guid, allow);
        world.resource_mut::<DeferredControl>().0 = None;
    }
}

/// The update on a held unit (`0x72cca0`): its control bit and, for our player, the UI's flag
/// (`0x71c930` at `0x72ccb0`); then the mover setter (`0x729010`) as the camera's target decides.
fn run_control_update(world: &mut World, unit: Entity, guid: u64, allow: bool) {
    if allow {
        world.entity_mut(unit).insert(LocalControl);
    } else {
        world.entity_mut(unit).remove::<LocalControl>();
    }
    let ev = benilla_protocol::SessionEvent::ClientControl {
        mover: guid,
        allow_move: allow,
    };
    crate::net::handlers::step(world, crate::net::control_flag_half, ev);
    let global = world
        .get_resource::<crate::units::vehicle::MoverGlobal>()
        .map_or(0, |g| g.0);
    let camera = camera_target(world);
    let store = if camera == Some(guid) {
        // The camera on the unit: in control it is the mover (`0x72cce4`); out of control, and
        // the mover, none is (`0x72ccf3`, `0x72cd0f`).
        if allow {
            Some(guid)
        } else {
            (global == guid).then_some(0)
        }
    } else if global == guid && !allow {
        // The camera elsewhere and the mover out of control (`0x72cd1e`-`0x72cd42`): the camera's
        // unit when it is in control (`0x72cd7c`), else none (`0x72cd0f`).
        Some(camera.filter(|&c| in_local_control(world, c)).unwrap_or(0))
    } else {
        None
    };
    if let Some(guid) = store {
        crate::units::vehicle::set_active_mover(world, guid);
    }
}

/// The setter's outgoing half (`0x7290c1`-`0x7290fd`), for a held outgoing mover past its tracking
/// clear: unless a server path is on it whose flags lack `0x400` (`0x7290c7`-`0x7290d8`), which a
/// monster move builds at its receipt, the flush of whichever mover we drive
/// ([`flush_outgoing`], `0x7290dc`), then for our player alone `CMSG_MOVE_NOT_ACTIVE_MOVER`
/// (`0x7290ee`-`0x7290fd`).
pub(crate) fn mover_outgoing(world: &mut World, old: u64) {
    let self_guid = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|g| g.0);
    let Some(net) = world
        .get_resource::<NetCommands>()
        .map(|n| NetCommands(n.0.clone()))
    else {
        return;
    };
    let Some(player) = world.get_resource::<Player>() else {
        return;
    };
    let path_holds = player.path_holds();
    if player.foreign_mover.or(self_guid) != Some(old) || path_holds {
        return;
    }
    flush_outgoing(world, Some(old));
    if self_guid == Some(old) {
        send_not_active_mover(&net, &mut world.resource_mut::<Player>(), old);
    }
}

/// The setter's store (`0x72910a`) as the body we drive sees it, then `CMSG_SET_ACTIVE_MOVER` for a
/// mover (`0x729121`-`0x729157`): none leaves nothing to drive; a unit is driven from the next
/// re-seat.
pub(crate) fn mover_stored(world: &mut World, guid: u64) {
    let self_guid = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|g| g.0);
    if let Some(unit) = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
    {
        crate::net::keep_relayed_word(world, unit);
    }
    let modes = (guid != 0).then(|| unit_modes(world, guid));
    let seat = crate::units::vehicle::seat_of(world, guid);
    if guid != 0 {
        keep_ended_path(world, guid);
    }
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        if guid == 0 {
            player.control_lost = true;
        } else {
            hand_over_driven(&mut player, self_guid, guid, modes.unwrap_or_default());
            player.control_lost = false;
            player.foreign_mover = (self_guid != Some(guid)).then_some(guid);
            player.reseat = true;
            // The seat is the mover's own, the vehicle taken riding none of ours.
            player.seat = seat;
        }
    }
    if guid == 0 {
        return;
    }
    super::move_trace::mover_claim("SET_ACTIVE_MOVER", guid);
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::SetActiveMover { guid });
    }
}

/// A path that ended with no mover on a unit other than our player stays on that unit past the
/// store of `new` (`0x6eaecb`), for its next activation to stop (`0x6ee8e8`).
fn keep_ended_path(world: &mut World, new: u64) {
    let Some(unit) = world
        .get_resource::<Player>()
        .and_then(|p| p.foreign_mover)
        .filter(|&g| g != new)
        .and_then(|g| {
            world
                .get_resource::<benilla_session::net::GuidIndex>()?
                .0
                .get(&g)
                .copied()
        })
    else {
        return;
    };
    let mut player = world.resource_mut::<Player>();
    let Some(path) = player.driven.path.take_if(|p| !p.live()) else {
        return;
    };
    let block = player.driven.block;
    match world.get_mut::<crate::net::UnitBody>(unit) {
        Some(mut body) => {
            body.block = block;
            body.path = Some(path);
        }
        None => {
            world.entity_mut(unit).insert(crate::net::UnitBody {
                block,
                path: Some(path),
                ..Default::default()
            });
        }
    }
}

/// A fall queued on the unit we drive at the last update's time (`0x6eccf0`).
pub(crate) fn queue_fall(world: &mut World) {
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        let time = player.driven.last_ms.unwrap_or_default();
        player.driven.queue.enqueue(super::move_queue::Queued {
            time,
            event: super::move_queue::MoveEvent::FallTry,
        });
    }
}

/// The mover's queue flushed, its server events run and acked, ahead of a monster move on it: at
/// the move's head (`0x73c90b`), or as it begins to wait on its vehicle's seat anim (`0x74c08a`);
/// both push 0.
pub(crate) fn flush_for_move(world: &mut World, guid: u64) {
    let self_guid = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|g| g.0);
    if world
        .get_resource::<Player>()
        .is_some_and(|p| p.active && p.mover(self_guid) == Some(guid))
    {
        flush_queue(world, false, None);
    }
}

/// The setter's incoming half for a mover in view (`0x7291a4`-`0x7291f3`): a unit other than our
/// player takes our body's hold bit (`0x7291d4`-`0x7291e7`), then its activation (`0x6ee870`):
/// the queue's flush with (0, 0) (`0x6ee878`, [`flush_queue`]), the ridden transport's clock
/// stored (`0x6ee89e`-`0x6ee8c6`, which our sends do not read yet: #1880), a path ended off the
/// mover stopped as the active mover's, its done owed (`0x6ee8e8` -> `0x6eae70`), bit 31 cleared
/// (`0x6ee8f3`), and with no path left or one marked `0x400`, a fall queued at the last update's
/// time (`0x6eccf0` at `0x6ee910`).
pub(crate) fn mover_activated(world: &mut World, guid: u64) {
    let self_guid = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|g| g.0);
    let ours = self_guid == Some(guid);
    let unit = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied());
    if world.get_resource::<Player>().is_none() {
        return;
    }
    if !ours {
        let mut player = world.resource_mut::<Player>();
        let own = player
            .body_path
            .as_ref()
            .map(|(_, b)| b.flags)
            .or(player.body_block.map(|b| b.flags))
            .unwrap_or(player.driven.block.flags);
        if own & 0x200 != 0 {
            player.driven.block.flags |= 0x200;
        }
    }
    flush_queue(world, false, Some(guid));
    // The flush halts the unit's own word (`0x6ed871`), which waits on its relayed motion until the
    // re-seat; a path the re-seat drops stops as one that ends does (`0x6eb1f5`).
    if !ours {
        let mut repick = Repicks::default();
        if let Some(m) = unit.and_then(|e| world.get::<crate::net::RemoteMotion>(e)) {
            repick.halted(m.flags.bits(), m.base_speed.unwrap_or(m.speed));
        }
        repick.event(unit.is_some_and(|e| world.get::<crate::net::Spline>(e).is_some()));
        if let Some(cue) = repick.take() {
            stamp_repick(world, unit, cue);
        }
    }
    let at = world
        .resource::<Player>()
        .driven
        .last_ms
        .unwrap_or_default();
    // A path marked `0x400` stops as the active mover's (`0x6eaec9`-`0x6eaf36`): removed, a fall
    // tried, its done sent and the done's sync run (`0x71f280`, `0x71f28a`). Our body's is on the
    // block we drive; another unit's on its own body. A parabolic one lands again (`0x6eae9c`).
    let mut landed = Repicks::default();
    let ended = if ours {
        let mut player = world.resource_mut::<Player>();
        match player.driven.path.take() {
            Some(p) if !p.live() => {
                landed.path_stopped(p.flags, &player.driven.block);
                let b = super::driven::drop_path(&mut player.driven.block);
                Some((p.id, b))
            }
            other => {
                player.driven.path = other;
                None
            }
        }
    } else {
        unit.and_then(|e| world.get_mut::<crate::net::UnitBody>(e))
            .and_then(|mut body| {
                let body = &mut *body;
                let p = body.path.take_if(|p| !p.live())?;
                landed.path_stopped(p.flags, &body.block);
                Some((p.id, super::driven::drop_path(&mut body.block)))
            })
    };
    if let Some(cue) = landed.take() {
        stamp_repick(world, unit, cue);
    }
    if let Some((id, b)) = ended {
        let decks = world
            .run_system_cached(|t: super::TransportQuery| super::driven::decks(&t))
            .unwrap_or_default();
        if let Some(net) = world
            .get_resource::<NetCommands>()
            .map(|n| NetCommands(n.0.clone()))
        {
            super::server_ride::send_done(
                &net,
                &mut world.resource_mut::<Player>(),
                id,
                &b,
                &decks,
            );
        }
        super::mover_sync::halted(world);
        super::mover_sync::sync_at(world, true, at);
    }
    if let Some(mut motion) = unit.and_then(|e| world.get_mut::<crate::net::RemoteMotion>(e)) {
        motion.relay.unseed();
    }
    // The fall waits on no path, or one marked `0x400` (`0x6ee8fa`-`0x6ee905`).
    let path_runs = if ours {
        world.resource::<Player>().path_holds()
    } else {
        unit.and_then(|e| world.get::<crate::net::UnitBody>(e))
            .and_then(|b| b.path.as_ref())
            .is_some_and(benilla_movement::spline::Path::live)
    };
    if !path_runs {
        queue_fall(world);
    }
}

/// The store's change of the unit we drive as the driven state's queue and path see it: each unit
/// keeps its own (`[movement+0x13c]`, `[movement+0xbc]`), which the movers walk runs as that
/// unit's (`0x6f09f0` at `0x6f147f`), so what the flush left (`0x7290c7`-`0x7290d8`) stays on the
/// unit it was queued on. Our body's wait for it in [`Player::body_queue`] and come back with the
/// reins; another unit's are let go here, no walk being built for a unit we no longer drive.
fn hand_over_driven(
    player: &mut Player,
    self_guid: Option<u64>,
    new: u64,
    modes: super::state::MoveModes,
) {
    let old = player.foreign_mover.or(self_guid);
    if old == Some(new) {
        return;
    }
    // The unit taken is the mover from the store on, its own root and modes what the setter's
    // sync gates on (`0x5fbbc0` at `0x729205`): our body's wait in `own_modes`.
    if Some(new) == self_guid {
        if let Some(own) = player.own_modes {
            player.modes = own;
        }
    } else {
        if player.own_modes.is_none() {
            player.own_modes = Some(player.modes);
        }
        player.modes = modes;
    }
    // Each unit keeps what its own sends left on it; one not ours is taken as a fresh unit.
    let incoming = if Some(new) == self_guid {
        player.own_sent.take()
    } else {
        None
    };
    let sent = player.swap_sent(incoming.unwrap_or_default());
    if old.is_some() && old == self_guid {
        player.own_sent = Some(sent);
    }
    // The block is the new unit's from here (`[movement+0x44]`), put where that unit stands as it
    // is taken, however alike the last one's pose.
    player.driven.wrote = None;
    // The activation queues an event on the unit taken, which lists it (`0x6ee910` -> `0x6eccf0`,
    // `0x6ecd3f`), or keeps its live path, which keeps it listed; its update ends in a decision.
    player.driven.unlisted = false;
    player.driven.passed_over = false;
    let queue = std::mem::take(&mut player.driven.queue);
    let own_block = player.driven.block;
    let path = player.driven.path.take().map(|p| (p, player.driven.block));
    if path.is_some() {
        player.driven.block.release_path();
    }
    // The ride the outgoing unit was on, a seat's on the legacy walk too, is its own, and so are
    // its moves (`[movement+0x44]`): the unit taken rides none of it and moves on its own block,
    // which the setter's sync starts from (`0x5fbbc0` at `0x729205`).
    player.server_riding = false;
    player.driven.block.halt();
    player.move_flags = MoveFlags::empty();
    // An outgoing unit other than our player loses the hold bit (`0x7290ba`).
    if old.is_some() && old != self_guid {
        player.driven.block.flags &= !0x200;
    }
    if old.is_some() && old == self_guid {
        player.body_queue = queue;
        player.body_block = path.is_none().then_some(own_block);
        player.body_path = path;
        player.body_ended = None;
    } else if Some(new) == self_guid {
        // Our body's queue, block and path come back with the reins, its own (`[movement+0x13c]`,
        // `[movement+0x44]`, `[movement+0xbc]`), for the activation to run on (`0x6ee870` at
        // `0x7291f3`). A path its last update ran out was stopped there as a unit we do not move
        // (`0x6eae7c`), kept marked `0x400`. A seat's ride on the legacy walk is re-read from our
        // body's own spline at the ride's step, ahead of the input.
        player.driven.queue = std::mem::take(&mut player.body_queue);
        let at = player.driven.last_ms.unwrap_or_default();
        match player.body_path.take() {
            Some((path, block)) if !path.runs_out_by(at) => {
                player.driven.block = block;
                player.driven.path = Some(path);
                player.server_riding = true;
            }
            Some((mut path, mut block)) => {
                path.stop(&mut block);
                player.driven.block = block;
                player.driven.path = Some(path);
            }
            None => {
                if let Some(block) = player.body_block {
                    player.driven.block = block;
                }
                player.driven.path = player.body_ended.take();
            }
        }
        player.body_block = None;
        player.body_ended = None;
    }
}

/// The modes `guid`'s own word and second word hold, as the take-control edge reads them.
fn unit_modes(world: &World, guid: u64) -> super::state::MoveModes {
    let Some(e) = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
    else {
        return Default::default();
    };
    let word = world
        .get::<crate::net::UnitMoveModes>(e)
        .map_or(MoveFlags::empty(), |m| m.0);
    let swim_fly = if world.get::<crate::net::SwimFlyTransition>(e).is_some() {
        benilla_protocol::messages::FLAG2_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY
    } else {
        0
    };
    let word2 = world
        .get::<crate::units::vehicle::MoveFlags2>(e)
        .map_or(0, |m| m.0)
        | swim_fly;
    super::state::MoveModes::of_unit(word, word2)
}

/// Our own body's update while another unit is the mover (`0x6f13e0`): skipped while its path
/// runs (`0x6f1421`), then the executor runs its queue on its own block (`0x6ef860`), in order and
/// up to the first event not yet due (`0x6ef894`-`0x6ef89a`): a server's event, its effect already
/// there, goes to its acks from its own status ([`Player::body_owed`], `0x6ef860` -> `0x7413f0`);
/// an input event left at the setter's skipped flush runs its case on the block (the move start's
/// `0x988a20` at `0x6efa80`, the walk toggle's `0x98b0e0` at `0x6efe0b`, `0x6efe3f`) and is
/// refused at the send, our body not the mover (`0x71ef20` at `0x71efd9`, its guid against
/// `[0xca1238]` at `0x71ef28`). While our body waits on its vehicle's transition anim
/// (`waiting`, the passenger's `0x200` set at `0x748073`) the queue stays whole (`0x6ef8a0`-
/// `0x6ef8bc` -> `0x6f081c`). `liquid` answers whether a block stands in liquid.
pub(super) fn run_body_queue(
    player: &mut Player,
    now_ms: u32,
    waiting: bool,
    liquid: &dyn Fn(&benilla_movement::block::MoveBlock) -> bool,
) {
    if player.foreign_mover.is_none() || player.body_queue.is_empty() {
        return;
    }
    if player
        .body_path
        .as_ref()
        .is_some_and(|(p, _)| !p.runs_out_by(now_ms))
    {
        return;
    }
    // A path run out stops as a unit we do not move stops it, kept marked `0x400` (`0x6eae7c`,
    // the return at `0x6eaecb`); its walk's end has told the landing or the event.
    if let Some((mut path, mut block)) = player.body_path.take() {
        path.stop(&mut block);
        player.body_ended = Some(path);
        player.body_block = Some(block);
    }
    let mut block = player.body_block.unwrap_or_default();
    while let Some(q) = if waiting {
        None
    } else {
        player.body_queue.pop_due(now_ms)
    } {
        let held = block.flags & 0x200 != 0;
        let rooted = block.flags
            & (benilla_movement::flags::ROOT | benilla_movement::flags::PENDING_ROOT)
            != 0;
        match q.event {
            super::move_queue::MoveEvent::Server(ack) => {
                player.body_repick.event(ack.repicks(block.flags));
                player.body_owed.push(ack);
            }
            // A movement event under the hold or a root is dropped (`0x6ef927`, `0x6ef967`).
            e if e.is_movement() && (held || rooted) => {}
            e => {
                if let super::driven::Case::Ran = super::driven::run_case(&mut block, e, liquid) {
                    player.body_repick.event(e.repicks(block.flags));
                }
            }
        }
    }
    player.body_block = Some(block);
}

/// [`run_body_queue`] at the movement idle's clock, over the world's liquid and decks.
pub(super) fn body_update(
    In(now_ms): In<u32>,
    mut player: ResMut<Player>,
    point: benilla_world::world_point::WorldPoint,
    transports: super::TransportQuery,
    mut me: Query<
        (
            Has<crate::units::vehicle::TransitWait>,
            Option<&mut crate::net::MoveEventCue>,
        ),
        With<benilla_session::net::SelfPlayer>,
    >,
) {
    let decks = super::driven::decks(&transports);
    let liquid = |b: &benilla_movement::block::MoveBlock| {
        super::swim::surface_over_feet(&point, super::driven::world_of(b, &decks)).is_some()
    };
    let (waiting, cue) = match me.single_mut() {
        Ok((waiting, cue)) => (waiting, cue),
        Err(_) => (false, None),
    };
    run_body_queue(&mut player, now_ms, waiting, &liquid);
    if let Some(found) = player.body_repick.take() {
        if let Some(mut cue) = cue {
            cue.tell(found);
        }
    }
}

/// The update of the units neither ours nor the mover (`0x6f13e0`): each off a path (`0x6f1421`)
/// runs the server's events queued on it and acks them from its own status, whoever moves it
/// (`0x6ef860` -> `0x7413f0`); one gone took its queue along.
pub(super) fn other_units_update(world: &mut World) {
    use movement_net::OwedAck;
    let self_guid = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|g| g.0);
    let Some(player) = world.get_resource::<Player>() else {
        return;
    };
    let mover = player.mover(self_guid);
    let mut units: Vec<u64> = player
        .held_modes
        .iter()
        .map(|m| m.guid)
        .chain(player.held_speeds.iter().map(|s| s.guid))
        .chain(player.held_heights.iter().map(|h| h.guid))
        .filter(|&g| mover.is_some() && Some(g) != mover && Some(g) != self_guid)
        .collect();
    units.sort_unstable();
    units.dedup();
    for guid in units {
        let unit = world
            .get_resource::<benilla_session::net::GuidIndex>()
            .and_then(|i| i.0.get(&guid).copied());
        // One whose move waits on its vehicle keeps its queue whole (`0x6ef8b5`).
        if unit.is_some_and(|e| {
            world.get::<crate::net::Spline>(e).is_some()
                || world.get::<crate::units::vehicle::TransitWait>(e).is_some()
        }) {
            continue;
        }
        let mut player = world.resource_mut::<Player>();
        let modes: Vec<_> = player
            .held_modes
            .extract_if(.., |m| m.guid == guid)
            .collect();
        let speeds: Vec<_> = player
            .held_speeds
            .extract_if(.., |s| s.guid == guid)
            .collect();
        let heights: Vec<_> = player
            .held_heights
            .extract_if(.., |h| h.guid == guid)
            .collect();
        let Some(body) = unit.and_then(|e| {
            Some(OwnBody::of(
                world.get::<Transform>(e)?,
                world.get(e),
                world.get(e),
            ))
        }) else {
            continue;
        };
        // Its word took each change at its handler; run again from the state before the first.
        let now = unit_modes(world, guid);
        let mut own = now;
        for m in modes.iter().rev() {
            own.set(m.mode, !m.apply);
        }
        let mut owed: Vec<OwedAck> = Vec::with_capacity(modes.len() + speeds.len());
        for m in modes {
            let (before, before2) = (own.wire_flags(), own.flags2);
            own.set(m.mode, m.apply);
            owed.push(OwedAck::Mode {
                msg: m,
                flipped: before ^ own.wire_flags(),
                before,
                before2,
            });
        }
        owed.extend(speeds.into_iter().map(OwedAck::Speed));
        for h in heights {
            set_collision_height(world, guid, h.height);
            owed.push(OwedAck::Height(h));
        }
        owed.sort_by_key(OwedAck::arrival);
        info!("{} move events run on {guid:#x} (acked)", owed.len());
        // Each is an event of the unit's own (`0x7413f0` -> `0x73ed10`) over its word.
        let moves = unit.map_or(0, |e| {
            let relayed = world.get::<crate::net::RemoteMotion>(e);
            let body = || world.get::<crate::net::UnitBody>(e).map(|b| b.block.flags);
            relayed.map(|m| m.flags.bits()).or_else(body).unwrap_or(0)
        });
        let mut repick = Repicks::default();
        for ack in &owed {
            repick.event(ack.repicks(moves));
        }
        let net = world.get_resource::<NetCommands>().map(|n| n.0.clone());
        if let (Some(net), Some(mut player)) = (net, world.get_resource_mut::<Player>()) {
            movement_net::ack_body(
                &net,
                &mut player.transport_clock,
                &owed,
                now.wire_flags(),
                now.flags2,
                body.pos,
                body.yaw,
                body.tail,
            );
        }
        if let Some(cue) = repick.take() {
            stamp_repick(world, unit, cue);
        }
    }
}

/// A monster move on our own body while another unit is the mover, its own unit's (`0x73c8e0`):
/// its queue flushes at the head (`0x73c90b` -> `0x6ed7e0`), each server event run on its own
/// state and owed from its own status, its block halted unless a path without `0x400` runs
/// (`0x6ed85c`-`0x6ed871`), a path run out by `now_ms` carrying `0x400` from its stop
/// (`0x6eae7c`); then the move replaces or ends its own path (`[movement+0xbc]`), which `build`
/// builds on its block (`seed` when it has none), under the body's own root, which refuses it
/// (`0x6eb6a1`). A seat's path, `build` `None`, is on the legacy walk. A move that leaves no path
/// returns the block put at its end, faced as the move says (`0x73d199`: `0x6ee510` at
/// `0x73d218`, `0x6f11b0` at `0x73d233`), and owes no done off the mover (`0x6eaecb`).
pub(super) fn our_body_moved(
    player: &mut Player,
    seed: benilla_movement::block::MoveBlock,
    now_ms: u32,
    build: Option<impl FnOnce(&mut crate::net::UnitBody)>,
) -> Option<benilla_movement::block::MoveBlock> {
    player.foreign_mover?;
    let (path, mut block) = match player.body_path.take() {
        Some((mut p, mut b)) if p.runs_out_by(now_ms) => {
            p.stop(&mut b);
            player.body_ended = Some(p);
            (None, b)
        }
        Some((p, b)) => (Some(p), b),
        // Its own block's state where its update kept one, at the pose `seed` reads.
        None => (
            None,
            match player.body_block.take() {
                Some(own) => benilla_movement::block::MoveBlock {
                    flags: own.flags,
                    ..seed
                },
                None => seed,
            },
        ),
    };
    // The flush (`0x6ed7e0`): the blend bits first (`0x6ed7f3`), then the server's events owed, the
    // walk toggle's mode set (`0x6ed0f0`), the input's other events let go with no send.
    block.flags2 &= !BLENDS;
    if let Some(own) = player.own_modes.as_mut() {
        own.flags2 &= !BLENDS;
    }
    for q in player.body_queue.take() {
        match q.event {
            super::move_queue::MoveEvent::Server(mut ack) => {
                // The word it held ahead of the event, which an earlier ack is sent with.
                if let movement_net::OwedAck::Mode { before2, .. } = &mut ack {
                    *before2 &= !BLENDS;
                }
                player.body_owed.push(ack);
            }
            super::move_queue::MoveEvent::RunMode { run } => block.set_run_mode(run),
            _ => {}
        }
    }
    if path
        .as_ref()
        .is_none_or(|p| p.flags & super::controller::SPLINE_TIME_SKIP != 0)
    {
        block.halt();
    }
    use benilla_movement::flags::{PENDING_ROOT, ROOT};
    let own = player.own_modes.unwrap_or_default();
    block.flags &= !(ROOT | PENDING_ROOT);
    if own.rooted {
        block.flags |= ROOT;
    }
    if own.pending_root {
        block.flags |= PENDING_ROOT;
    }
    let Some(build) = build else {
        player.body_block = Some(block);
        return None;
    };
    let mut body = crate::net::UnitBody {
        block,
        path,
        listed: true,
        ..Default::default()
    };
    build(&mut body);
    let block = body.block;
    // The move's path replaces our body's (`[movement+0xbc]`): one that ended at once stays on it
    // marked `0x400` (`0x6f11b0` -> `0x6eae70`).
    let (live, ended) = match body.path {
        Some(p) if p.live() => (Some(p), None),
        other => (None, other),
    };
    player.body_ended = ended;
    player.body_path = live.map(|p| (p, block));
    player.body_block = player.body_path.is_none().then_some(block);
    player.body_block
}

/// Our own body as it stands while another unit is the mover: its world pose and facing, and its
/// passenger tail while aboard a vehicle.
#[derive(Clone, Copy, Debug)]
pub(super) struct OwnBody {
    pub(super) pos: Vec3,
    pub(super) yaw: f32,
    pub(super) tail: Option<benilla_protocol::TransportPose>,
}

impl OwnBody {
    /// Our body's pose, with its seat's tail as the vehicle follow writes a seated body's.
    pub(super) fn of(
        t: &Transform,
        rider: Option<&crate::game_world::transport::TransportRider>,
        seat: Option<&crate::units::vehicle::Passenger>,
    ) -> Self {
        Self {
            pos: t.translation,
            yaw: super::server_ride::yaw_of(t.rotation),
            tail: crate::units::vehicle::seat_tail(rider, seat),
        }
    }
}

/// Our body's acks still owed when the mover setter (`0x729010`) hands the reins back to it go out
/// ahead of the setter, from its own status in wire order: its own queue acked each event as it
/// ran it (`0x6ef860` -> `0x7413f0`), before the outgoing mover's flush, and the effects are
/// already on its state.
pub(crate) fn body_acks_before_the_return(world: &mut World, guid: u64) {
    let ours = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .is_some_and(|g| g.0 == Some(guid));
    let away = world
        .get_resource::<Player>()
        .is_some_and(|p| p.foreign_mover.is_some());
    if !(ours && away) {
        return;
    }
    let Some(net) = world
        .get_resource::<NetCommands>()
        .map(|n| NetCommands(n.0.clone()))
    else {
        return;
    };
    let mut q = world.query_filtered::<(
        &Transform,
        Option<&crate::game_world::transport::TransportRider>,
        Option<&crate::units::vehicle::Passenger>,
    ), With<benilla_session::net::SelfPlayer>>();
    let body = q
        .single(world)
        .ok()
        .map(|(t, rider, seat)| OwnBody::of(t, rider, seat));
    let Some(mut player) = world.get_resource_mut::<Player>() else {
        return;
    };
    let mut owed = std::mem::take(&mut player.body_owed);
    // Unstreamed, they drop (`0x732482`).
    let Some(b) = body.filter(|_| !owed.is_empty()) else {
        return;
    };
    owed.sort_by_key(movement_net::OwedAck::arrival);
    let own = player.own_modes.unwrap_or(player.modes);
    movement_net::ack_body(
        &net.0,
        &mut player.transport_clock,
        &owed,
        own.wire_flags(),
        own.flags2,
        b.pos,
        b.yaw,
        b.tail,
    );
}

/// Apply this frame's server-authored movement and send each ack. Returns the forced speed and
/// mode changes for the controller to queue as the mover's events in wire order, except
/// pre-control or detached, where they are acked here.
/// `now_ms` is the movement clock, `self_pose` the streamed self entity's translation and yaw, the
/// take-control target, and `driven` that body's guid, its own modes word
/// ([`crate::net::UnitMoveModes`]) and its second flags word.
// `control`'s own transports query, passed through.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(super) fn apply_server_moves(
    time: &Time,
    now_ms: u32,
    commands: &mut Commands,
    player: &mut Player,
    cam: &mut FlyCam,
    net_cmds: &NetCommands,
    worldports: &mut MessageReader<WorldportMessage>,
    self_moves: &mut MessageReader<SelfMoveMessage>,
    self_creates: &mut MessageReader<SelfCreateMover>,
    self_guid: Option<u64>,
    transports: &super::TransportQuery,
    present: &dyn Fn(u64) -> bool,
    self_pose: Option<(Vec3, f32)>,
    driven: Option<(u64, MoveFlags, u16)>,
    own_body: Option<OwnBody>,
) -> Vec<movement_net::OwedAck> {
    let mut creates: Vec<SelfCreateMover> = self_creates.read().copied().collect();
    // A teleport that waited on its transport lands once the transport is in view, ahead of the
    // executor that runs its event (`0x6ef8c2`-`0x6ef8d3`).
    if let Some(t) = player
        .teleport_wait
        .filter(|t| !awaits_transport(t, present))
    {
        player.teleport_wait = None;
        apply_teleport(player, cam, &t, transports, time.elapsed_secs());
    }
    // Cross-map worldport: snap, bump `CurrentMap` for the terrain streamer, ack if required.
    for w in worldports.read() {
        player.teleported = true;
        player.awaits_create = w.needs_ack;
        if w.needs_ack {
            // One beside the port is the old world's, whose bodies the port destroyed (`0x403ba7`).
            creates.clear();
        }
        let riding = w.transport_entry.is_some() && player.ride.is_some();
        if riding {
            // Riding through: the pose is deck-local (`Player.cpp:2114`) and the boat survived the
            // purge. No settle hold: it would drop `MOVEFLAG_ONTRANSPORT` from the next move
            // packet, which the server reads as a deboard mid-ocean.
            let ride = player.ride.as_mut().expect("riding checked above");
            ride.local_pos = wow_to_bevy(w.position);
            if let Ok((boat, ..)) = transports.get(ride.entity) {
                let boat_yaw = boat.rotation.to_euler(EulerRot::YXZ).0;
                ride.boat_yaw = boat_yaw;
                player.pos = boat.translation + boat.rotation * ride.local_pos;
                let dyaw = wrap_pi(w.orientation + boat_yaw - player.face_yaw);
                player.face_yaw = wrap_pi(player.face_yaw + dyaw);
                player.model_yaw = wrap_pi(player.model_yaw + dyaw);
                cam.yaw = wrap_pi(cam.yaw + dyaw);
            } else {
                warn!("worldport: riding but the boat entity is missing — using raw pose");
                player.pos = wow_to_bevy(w.position);
                player.ride = None;
            }
        } else {
            // No transport carried through: a world pose, and any ride is stale.
            player.ride = None;
            player.pos = wow_to_bevy(w.position);
            player.face_yaw = w.orientation;
            player.model_yaw = w.orientation; // the body snaps too, no chase
            cam.yaw = w.orientation;
            player.settling = true; // hold (gravity off) until the new map's ground streams in
            player.settle_since = time.elapsed_secs();
            player.settle_deadline = time.elapsed_secs() + SETTLE_TIMEOUT;
            // The physics world is still the old map's until the streamer swaps it.
            player.world_stale = true;
        }
        player.move_flags = MoveFlags::empty();
        player.airborne_since = None; // a snap ends any jump arc (no phantom FALL_LAND)
        commands.insert_resource(CurrentMap(w.map_id));
        if w.needs_ack {
            if riding {
                // A riding crossing never settles, so it acks now.
                let _ = net_cmds.0.send(ClientCommand::WorldportAck);
                info!(
                    "worldport: mapId {} @ {:?} (riding, boat-local pose, acked)",
                    w.map_id, w.position
                );
            } else {
                // The ack waits for the settle release: the reference acks after its blocking
                // load, and vmangos keeps us out of world until the ack, with no timeout.
                player.owes_worldport_ack = true;
                info!(
                    "worldport: mapId {} @ {:?} (world pose, ack deferred to release)",
                    w.map_id, w.position
                );
            }
        } else {
            info!(
                "worldport: initial login on mapId {} @ {:?}",
                w.map_id, w.position
            );
        }
    }
    // Our body's create forces its mover state in (`0x6f1520`), not a possessed unit's.
    for c in &creates {
        // The body is there again, whichever unit we drive.
        player.awaits_create = false;
        if player.foreign_mover.is_none() {
            apply_self_create(player, c, now_ms);
        }
    }
    // Bare self-addressed moves, after the teleports so a same-frame teleport wins the pose.
    for m in self_moves.read() {
        if player.active {
            apply_self_move(m, player, cam, time, transports);
        }
    }

    // Take control when the server first reports our position, and again on a mover change; only
    // the login (`first`) settles, flags a stale world and seats the camera.
    let seizing = !player.active || player.reseat;
    // A hand-over adopts only the new mover's own pose: the mover setter gives the new mover its
    // own unit's state, never the last one's (`0x729010`), so a frame whose driven body is still
    // the outgoing one re-seats nothing.
    let new_mover = player.foreign_mover.or(self_guid);
    let own_pose = !player.active || driven.map(|(g, ..)| g) == new_mover;
    if seizing && own_pose {
        if let Some((pos, yaw)) = self_pose {
            let first = !player.active;
            player.reseat = false;
            // On a seat it faces as its vehicle does now.
            let yaw = player.seat.map_or(yaw, |s| s.facing());
            // A mover change tears down the outgoing mover's state, as the reference's mover
            // setter halts the mover it takes (`0x6ed7e0` -> `0x6e9980`). A login needs none:
            // `release_on_session_end` already reset the whole resource.
            if !first {
                player.vel_y = 0.0;
                player.horiz_vel = Vec3::ZERO;
                player.move_flags = MoveFlags::empty();
                player.autorun = false;
                // A fall the activation started goes on (`0x6eccf0` at `0x6ee910`).
                player.airborne_since =
                    (player.driven.block.flags & benilla_movement::flags::FALLING != 0)
                        .then(|| time.elapsed_secs());
                player.ride = None;
                // The modes are the unit's own: a possessed unit keeps the root it took while we
                // only watched it (the Eye of Acherus is rooted before it is handed over).
                let unit = driven.map_or_else(Default::default, |(_, w, w2)| {
                    super::state::MoveModes::of_unit(w, w2)
                });
                // Our body keeps its own modes while another unit moves, and takes them back.
                match player.foreign_mover {
                    Some(_) => {
                        if player.own_modes.is_none() {
                            player.own_modes = Some(player.modes);
                        }
                        player.modes = unit;
                    }
                    None => player.modes = player.own_modes.take().unwrap_or(unit),
                }
                // Flight is the body's own movement state: the reference keeps one per unit and the
                // mover setter (`0x6ee870`) leaves it, so our body lands back in its own, not in the
                // possessed unit's, and a taken unit keeps the `FLYING` its own block holds
                // (`0x729010` hands that block the control).
                let taken_flying = driven.is_some_and(|(_, w, _)| {
                    w.intersects(crate::units::creature_anim::move_flags::FLYING)
                });
                if player.foreign_mover.is_some() && taken_flying {
                    use benilla_movement::flags as bf;
                    let b = &mut player.driven.block;
                    b.flags =
                        (b.flags & !(bf::FALLING | bf::FALLING_FAR | bf::SWIMMING)) | bf::FLYING;
                }
                match player.foreign_mover {
                    Some(_) if player.own_flying.is_none() => {
                        player.own_flying = Some(player.flying);
                        player.flying = taken_flying;
                    }
                    None => {
                        if let Some(own) = player.own_flying.take() {
                            player.flying = own;
                        }
                    }
                    Some(_) => {}
                }
            }
            player.pos = pos;
            player.active = true;
            // Our create's deck carries us from the seat on, the pose its own frame's.
            if let Some(t) = player.create_deck.take().filter(|_| first) {
                seat_on_create_deck(player, transports, t);
            }
            if first {
                player.settling = true; // settle once the initial ground loads
                player.tells_fall = true;
                player.settle_since = time.elapsed_secs();
                player.settle_deadline = time.elapsed_secs() + SETTLE_TIMEOUT;
                player.world_stale = true;
                // The spawn pose carries the server's facing (the logout orientation): adopt it,
                // camera behind, as the reference does.
                cam.yaw = yaw;
                cam.pitch = player.login_pitch.unwrap_or(LOGIN_PITCH);
            }
            // A mover change retargets the camera, whose yaw is relative to its target's facing
            // (`0x6066e0` takes the new target's): it keeps its side of the new mover, so boarding
            // a vehicle from behind puts the camera behind the vehicle.
            if !first {
                cam.yaw = wrap_pi(cam.yaw + wrap_pi(yaw - player.face_yaw));
            }
            player.face_yaw = yaw;
            player.model_yaw = yaw;
            // `MovementState` comes with the `SelfPlayer` tag, not here: a worldport re-streams
            // the entity while `player.active` stays true.
            info!(
                "took control of {} @ {:?} facing {:.3}{}",
                match player.foreign_mover {
                    Some(guid) => format!("possessed unit {guid:#x}"),
                    None => "player".to_string(),
                },
                player.pos,
                yaw.rem_euclid(std::f32::consts::TAU),
                crate::run_mode::free_fly_hint()
            );
        }
    }

    // The events held across the hand-over, released once the driven body is their mover.
    let mut owed = release_held(
        player,
        commands,
        self_guid,
        driven.map(|(g, ..)| g),
        own_body.is_some(),
    );
    // Our body's acks go out from its own status, in wire order among its own changes, as its
    // block drains its own queue (`0x6ed5bd`, `0x6ed605`); unstreamed, they drop (`0x732482`).
    let mut body_owed = std::mem::take(&mut player.body_owed);
    if let (Some(b), false) = (own_body, body_owed.is_empty()) {
        body_owed.sort_by_key(movement_net::OwedAck::arrival);
        let own = player.own_modes.unwrap_or_default();
        movement_net::ack_body(
            &net_cmds.0,
            &mut player.transport_clock,
            &body_owed,
            own.wire_flags(),
            own.flags2,
            b.pos,
            b.yaw,
            b.tail,
        );
    }
    let mut undriven = std::mem::take(&mut player.undriven_owed);
    if !player.active || player.detached {
        undriven.append(&mut owed);
        undriven.sort_by_key(movement_net::OwedAck::arrival);
        movement_net::ack_undriven(&net_cmds.0, player, &undriven);
        return Vec::new();
    }
    // Held with no mover driven, they run on the one now taken.
    owed.append(&mut undriven);
    owed.sort_by_key(movement_net::OwedAck::arrival);
    owed
}

/// The held server events released to their units: those naming the mover once the driven body is
/// it (our own before login, when nothing is driven yet), into our state now, returned in wire
/// order for the driven mover's queue; our own body's while another unit is the mover, kept for
/// its acks at the movement idle ([`Player::body_owed`]); every teleport; and the knockbacks
/// past the settle hold. With no mover driven they are kept for the movement idle's parked acks
/// ([`Player::undriven_owed`]). One naming any other unit waits on that unit (`0x6eeff0`) for its
/// own update ([`other_units_update`]), or for the hand-over that makes it the mover.
fn release_held(
    player: &mut Player,
    commands: &mut Commands,
    self_guid: Option<u64>,
    driven: Option<u64>,
    own_body: bool,
) -> Vec<movement_net::OwedAck> {
    // The held grants are released once the driven body is the mover (our own before login, when
    // nothing is driven yet).
    let mover = player.foreign_mover.or(self_guid);
    let seated = !player.reseat && (!player.active || driven == mover);
    let (modes, speeds, heights) = if seated {
        (
            std::mem::take(&mut player.held_modes),
            std::mem::take(&mut player.held_speeds),
            std::mem::take(&mut player.held_heights),
        )
    } else {
        Default::default()
    };
    let ours = |guid: u64| mover.is_none() || Some(guid) == mover;
    let others = |guid: u64| !ours(guid) && Some(guid) != self_guid;
    // Our own body while another unit is the mover: its changes land in its own state and are
    // acked under its guid with its own status (`0x732450` takes any known unit, `0x6eeff0` queues
    // on that unit's block, `0x71eff7` writes its own status); unstreamed, they drop (`0x732482`).
    let body = player.foreign_mover.and(self_guid).filter(|_| own_body);
    let mut body_owed: Vec<movement_net::OwedAck> = Vec::new();

    // The acked modes: into our state now; the driven block takes each as the executor runs its
    // event and acks it from the status it left (`0x6ef860` -> `0x7413f0`). vmangos kicks a root
    // apply-ack without `MOVEFLAG_ROOT`, or defers the root to landing when the ack carries
    // `FALLING` or `FALLING_FAR` (`MovementHandler.cpp:715-729`).
    //
    // The block's root clears the direction bits (`0x98c4f0`), and the stream sends one stop for a
    // cleared direction behind the ack (`0x6eb0b0`), with the rooted status. Turn bits are not
    // moving bits.
    let mut owed: Vec<movement_net::OwedAck> = Vec::with_capacity(modes.len() + speeds.len());
    for m in modes {
        if Some(m.guid) == body {
            // A root applies (`0x6ed5a0`) and an unroot clears (`0x6ed5e8`) on the body's own
            // state; a seated body is not falling, so no root waits for a landing.
            let own = player.own_modes.get_or_insert_with(Default::default);
            let before = own.wire_flags();
            let before2 = own.flags2;
            own.set(m.mode, m.apply);
            let after = own.wire_flags();
            info!(
                "body mode {:?} {} on {:#x} (acked)",
                m.mode,
                if m.apply { "granted" } else { "revoked" },
                m.guid
            );
            body_owed.push(movement_net::OwedAck::Mode {
                msg: m,
                flipped: before ^ after,
                before,
                before2,
            });
            continue;
        }
        if others(m.guid) {
            player.held_modes.push(m);
        }
        if !ours(m.guid) {
            continue;
        }
        let before = player.modes.wire_flags();
        let before2 = player.modes.flags2;
        // A root taken while falling off a spline is held off to the landing (`0x98c4f0`: FALLING
        // and no spline set only the pending bit); an already rooted body takes nothing.
        let held_off = m.mode == MoveMode::Root
            && m.apply
            && !player.modes.rooted
            && player.airborne_since.is_some()
            && !player.server_riding;
        if held_off {
            player.modes.pending_root = true;
        } else {
            player.modes.set(m.mode, m.apply);
        }
        // An acked hover grant only sets the bit (`0x6f0311`); the jump is the relay's (`0x6eefa0`).
        if m.mode == MoveMode::Root && m.apply && !held_off {
            player.airborne_since = None;
            player.vel_y = 0.0;
        }
        // A revoke ends a flight in progress before its ack (`0x6ef860` event 48, the flight stop
        // `0x98c240`), with no `CMSG_MOVE_SET_FLY` of its own.
        else if m.mode == MoveMode::CanFly && !m.apply && player.flying {
            super::flight::land(player);
        }
        // Gravity off (`0x98b310` sets the bit) stops a fall where it is (`0x6eba60`: the fall
        // stop, then the landing); on again, an unsupported body falls by itself.
        else if m.mode == MoveMode::DisableGravity && m.apply {
            player.vel_y = 0.0;
        }
        info!(
            "mover mode {:?} {} on {:#x} (acked)",
            m.mode,
            if m.apply { "granted" } else { "revoked" },
            m.guid
        );
        let after = player.modes.wire_flags();
        owed.push(movement_net::OwedAck::Mode {
            msg: m,
            flipped: before ^ after,
            before,
            before2,
        });
    }

    // Forced speed changes: the bridge applied the speed; the ack carries our wire state, which the
    // server relocates us to. Controlled, the executor applies and acks it; otherwise our state is
    // the parked pose, so ack here. Either way the acks go out in wire order.
    for s in speeds {
        if Some(s.guid) == body {
            body_owed.push(movement_net::OwedAck::Speed(s));
        } else if ours(s.guid) {
            owed.push(movement_net::OwedAck::Speed(s));
        } else if others(s.guid) {
            player.held_speeds.push(s);
        }
    }
    // A collision height is set on its unit as the executor runs its event (`0x6f075f` ->
    // `0x6e9600`, the body's `0x6ed6e0`), then acked in wire order with the others.
    for h in heights {
        if others(h.guid) {
            player.held_heights.push(h);
        }
        if !(Some(h.guid) == body || ours(h.guid)) {
            continue;
        }
        info!("collision height {:.3} on {:#x} (acked)", h.height, h.guid);
        let (guid, height) = (h.guid, h.height);
        commands.queue(move |world: &mut World| set_collision_height(world, guid, height));
        if Some(h.guid) == body {
            body_owed.push(movement_net::OwedAck::Height(h));
        } else {
            player.collision_height = crate::units::entities::CollisionHeight(h.height);
            owed.push(movement_net::OwedAck::Height(h));
        }
    }
    owed.extend(
        std::mem::take(&mut player.held_teleports)
            .into_iter()
            .map(movement_net::OwedAck::Teleport),
    );
    owed.sort_by_key(movement_net::OwedAck::arrival);
    player.body_owed.append(&mut body_owed);
    if !player.active || player.detached {
        player.undriven_owed.append(&mut owed);
    } else {
        // The knockbacks, held through the settle hold ([`Player::take_knockbacks`]).
        owed.extend(
            player
                .take_knockbacks()
                .into_iter()
                .map(movement_net::OwedAck::Knock),
        );
        owed.sort_by_key(movement_net::OwedAck::arrival);
    }
    // Only an event still held or now queued keeps its handler's time.
    let p = &*player;
    let kept: Vec<u64> = p
        .held_modes
        .iter()
        .map(|m| m.arrival)
        .chain(p.held_speeds.iter().map(|s| s.arrival))
        .chain(p.held_heights.iter().map(|h| h.arrival))
        .chain(p.knockback.iter().map(|k| k.arrival))
        .chain(owed.iter().map(movement_net::OwedAck::arrival))
        .collect();
    player.received_at.retain(|(a, _)| kept.contains(a));
    owed
}

/// The server's movement events in their handlers' step, each queued at its handler's time on the
/// unit it names (`0x86ae20` at `0x7307ab`; `0x6edb30`, `0x6eeff0`, `0x6ee760`, `0x6ecc80`,
/// `0x6ec090`): a speed, a mode, a collision height, a knockback, a teleport. One a hand-over
/// names before its unit is driven waits for the take-over at the movement idle.
pub(crate) fn receive_server_moves(world: &mut World) {
    let _ = world.run_system_cached(receive);
}

/// [`receive_server_moves`]'s step.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn receive(
    clock: crate::host::async_clock::AsyncClock,
    mut commands: Commands,
    mut player: ResMut<Player>,
    mut cameras: Query<&mut FlyCam, With<Camera>>,
    (mut teleports, mut speed_msgs, mut mode_msgs, mut knock_msgs): (
        MessageReader<TeleportMessage>,
        MessageReader<SpeedChangeMessage>,
        MessageReader<MoveModeMessage>,
        MessageReader<KnockBackMessage>,
    ),
    transports: super::TransportQuery,
    index: Option<Res<benilla_session::net::GuidIndex>>,
    self_guid: Res<benilla_session::net::SelfGuid>,
    driven: Query<&benilla_session::net::Guid, With<benilla_session::net::Embodied>>,
    own_body: Query<
        (),
        (
            With<benilla_session::net::SelfPlayer>,
            Without<benilla_session::net::Embodied>,
            Without<Camera>,
        ),
    >,
) {
    let Ok(mut cam) = cameras.single_mut() else {
        return;
    };
    receive_messages(
        clock.frame(),
        clock.now(),
        &mut commands,
        &mut player,
        &mut cam,
        (
            &mut teleports,
            &mut speed_msgs,
            &mut mode_msgs,
            &mut knock_msgs,
        ),
        &transports,
        &|g| index.as_ref().is_some_and(|i| i.0.contains_key(&g)),
        self_guid.0,
        driven.single().ok().map(|g| g.0),
        own_body.single().is_ok(),
    );
}

/// The events read, held and released at their handler's time, `now_ms`, the clock the handler
/// reads (`0x86ae20` at `0x7307ab`) ([`receive_server_moves`]).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn receive_messages(
    time: &Time,
    now_ms: u32,
    commands: &mut Commands,
    player: &mut Player,
    cam: &mut FlyCam,
    (teleports, speed_msgs, mode_msgs, knock_msgs): (
        &mut MessageReader<TeleportMessage>,
        &mut MessageReader<SpeedChangeMessage>,
        &mut MessageReader<MoveModeMessage>,
        &mut MessageReader<KnockBackMessage>,
    ),
    transports: &super::TransportQuery,
    present: &dyn Fn(u64) -> bool,
    self_guid: Option<u64>,
    driven: Option<u64>,
    own_body: bool,
) {
    let p = player;
    for t in teleports.read() {
        p.received_at.push((t.arrival, now_ms));
        // One onto a transport not in view waits for it, as its event waits in the executor
        // (`0x71c600` at `0x6ef8cc`).
        if awaits_transport(t, present) {
            p.teleport_wait = Some(*t);
        } else {
            apply_teleport(p, cam, t, transports, time.elapsed_secs());
        }
        p.held_teleports.push(*t);
    }
    for m in mode_msgs.read() {
        p.received_at.push((m.arrival, now_ms));
        p.held_modes.push(*m);
    }
    for s in speed_msgs.read() {
        p.received_at.push((s.arrival, now_ms));
        p.held_speeds.push(*s);
    }
    for k in knock_msgs.read() {
        p.received_at.push((k.arrival, now_ms));
        p.knockback.push(super::state::PendingKnockback {
            guid: k.guid,
            counter: k.counter,
            launch: k.launch,
            arrival: k.arrival,
        });
    }
    let owed = release_held(p, commands, self_guid, driven, own_body);
    for ack in owed {
        let at = p.take_received_at(ack.arrival()).unwrap_or(now_ms);
        p.driven.queue.enqueue(super::move_queue::Queued {
            time: at,
            event: super::move_queue::MoveEvent::Server(ack),
        });
    }
}

/// Whether `t`'s tail names a transport not in view (`0x71c600`: a guid, and no object of any
/// kind for it, `0x4d4db0` with mask 1 at `0x71c61b`); `present` answers that lookup.
fn awaits_transport(t: &TeleportMessage, present: &dyn Fn(u64) -> bool) -> bool {
    t.transport.is_some_and(|(guid, ..)| !present(guid))
}

/// Same-map teleport at its handler's step: the snap, aboard a deck its tail names or onto the
/// one it boards; the echo, without which the server freezes our movement, goes out as the
/// executor runs its event, in wire order with the others.
fn apply_teleport(
    player: &mut Player,
    cam: &mut FlyCam,
    t: &TeleportMessage,
    transports: &super::TransportQuery,
    now: f32,
) {
    player.teleported = true;
    // A transport's own same-map jump keeps its passengers aboard: the packet's tail names the
    // deck we ride, and the apply re-parents to it rather than dropping us mid-air.
    let deck = t
        .transport
        .filter(|&(guid, ..)| player.ride.as_ref().is_some_and(|r| r.guid == guid));
    let boat = player
        .ride
        .as_ref()
        .and_then(|r| transports.get(r.entity).ok())
        .map(|(boat, ..)| *boat);
    // A tail naming a transport we are not on boards it (`0x6ecfba` in `0x6ecf80`), an object
    // not flagged one is refused (`0x6ec447`).
    let board = t
        .transport
        .filter(|_| deck.is_none())
        .and_then(|(guid, local, yaw)| {
            transports
                .iter()
                .find(|(_, g, .., store)| g.0 == guid && super::is_transport(store))
                .map(|(boat, _, _, entity, _)| (*boat, entity, guid, local, yaw))
        });
    match (deck, boat, board) {
        (Some((_, local, local_yaw)), Some(boat), _) => {
            reseat_on_deck(player, &mut cam.yaw, &boat, local, local_yaw);
            info!("teleport: kept aboard at deck-local {local:?}");
        }
        (_, _, Some((boat, entity, guid, local, local_yaw))) => {
            player.ride = Some(super::state::PlayerRide {
                entity,
                guid,
                local_pos: Vec3::ZERO,
                boat_yaw: 0.0,
            });
            reseat_on_deck(player, &mut cam.yaw, &boat, local, local_yaw);
            info!("teleport: boarded {guid:#x} at deck-local {local:?}");
        }
        _ => snap_near_teleport(player, &mut cam.yaw, t, now),
    }
    info!("teleport: snapped to {:?}, ack owed", t.position);
}

/// A unit's collision height becomes the granted one (`0x6e9600` writes the block's `+0xcc`).
fn set_collision_height(world: &mut World, guid: u64, height: f32) {
    let index = world.get_resource::<benilla_session::net::GuidIndex>();
    let Some(e) = index.and_then(|i| i.0.get(&guid).copied()) else {
        return;
    };
    if let Ok(mut unit) = world.get_entity_mut(e) {
        unit.insert(crate::units::entities::CollisionHeight(height));
    }
}

/// Puts us aboard the deck our create named, at its deck-local pose (`0x6f1520` copies the
/// transport guid and the local position into the block); a deck not streamed, or an object not
/// flagged a transport (`0x74b3f0` at `0x9872e3`), leaves us where the world pose put us.
fn seat_on_create_deck(
    player: &mut Player,
    transports: &super::TransportQuery,
    t: benilla_protocol::TransportPose,
) {
    let Some((boat, guid, _, entity, _)) = transports
        .iter()
        .find(|(_, g, .., store)| g.0 == t.guid && super::is_transport(store))
    else {
        return;
    };
    board_at(player, boat, entity, guid.0, t);
    info!("login: aboard {:#x} at deck-local {:?}", guid.0, t.pos);
}

/// Aboard `boat` at the deck-local pose `t`: the ride, and the world position it composes to.
fn board_at(
    player: &mut Player,
    boat: &Transform,
    entity: Entity,
    guid: u64,
    t: benilla_protocol::TransportPose,
) {
    let local_pos = wow_to_bevy([t.pos.x, t.pos.y, t.pos.z]);
    player.ride = Some(super::state::PlayerRide {
        entity,
        guid,
        local_pos,
        boat_yaw: boat.rotation.to_euler(EulerRot::YXZ).0,
    });
    player.pos = boat.translation + boat.rotation * local_pos;
}

/// A same-map teleport that keeps us aboard: the pose is deck-local, composed through the deck as
/// the riding worldport does, with no settle hold, which would drop `ON_TRANSPORT` from the next
/// move and read as a deboard.
fn reseat_on_deck(
    player: &mut Player,
    cam_yaw: &mut f32,
    boat: &Transform,
    local: [f32; 3],
    local_yaw: f32,
) {
    let Some(ride) = player.ride.as_mut() else {
        return;
    };
    let boat_yaw = boat.rotation.to_euler(EulerRot::YXZ).0;
    ride.local_pos = wow_to_bevy(local);
    ride.boat_yaw = boat_yaw;
    player.pos = boat.translation + boat.rotation * ride.local_pos;
    let dyaw = wrap_pi(local_yaw + boat_yaw - player.face_yaw);
    player.face_yaw = wrap_pi(player.face_yaw + dyaw);
    player.model_yaw = wrap_pi(player.model_yaw + dyaw);
    *cam_yaw = wrap_pi(*cam_yaw + dyaw);
    player.move_flags = MoveFlags::empty();
    player.airborne_since = None; // a snap ends any jump arc (no phantom FALL_LAND)
}

/// Apply one same-map teleport's snap (`MSG_MOVE_TELEPORT_ACK` inbound); the caller echoes it.
fn snap_near_teleport(player: &mut Player, cam_yaw: &mut f32, t: &TeleportMessage, now: f32) {
    // A teleport with no tail for our deck arrives detached (a hearth off a zeppelin): the
    // reference's apply re-parents to the packet's transport guid, none here. A kept ride would
    // carry us back onto the deck.
    player.ride = None;
    player.pos = wow_to_bevy(t.position);
    player.face_yaw = t.orientation;
    *cam_yaw = t.orientation;
    player.move_flags = MoveFlags::empty();
    player.airborne_since = None; // a snap ends any jump arc (no phantom FALL_LAND)
    player.settling = true; // hold (gravity off) until the destination loads
    player.tells_fall = true;
    player.settle_since = now;
    player.settle_deadline = now + SETTLE_TIMEOUT;
    // The destination's ground may not have streamed yet.
    player.world_stale = true;
    // Voids any self ride: `drive_self_ride` drops it rather than mirror the stale pose over this.
    player.ride_abort = true;
}

/// The create's flags the forced apply takes over the zeroed word (`0x6eb8f3`): `ON_TRANSPORT`
/// rides the create's transport tail.
const CREATE_FLAG_MASK: u32 = 0x77ff_fdff;

/// Our body's create-block mover state, forced over a zeroed word (the create block's movement
/// apply, `0x6f1520`, `0x77fffdff` with force set): the modes, root included, swimming, flight, the
/// gait and the pitch, so a login mid-flight is flying from its first frame.
fn apply_self_create(player: &mut Player, c: &SelfCreateMover, now_ms: u32) {
    player.modes.merge_from_wire(c.flags);
    player.modes.flags2 = c.flags2;
    player.modes.rooted = c.flags.intersects(move_flags::ROOT);
    player.swimming = c.flags.intersects(move_flags::SWIMMING);
    player.flying = c.flags.intersects(move_flags::FLYING);
    player.walking = c.flags.intersects(move_flags::WALKING);
    // The block's word zeroed (`0x6f1584`), then the create's forced in (`0x6eb730` at `0x6f161c`):
    // a key held into a far worldport leaves no move behind it.
    player.driven.block.flags = c.flags.bits() & CREATE_FLAG_MASK;
    // A block left still by the apply is decided there (`0x6eb9a6`), in the constructor, over no
    // liquid: dry, it runs the splash line with no sound yet ([`super::swim::DryDecision`]);
    // swimming, it stops the swim. Our first decision makes it, ahead of the init's.
    let still = player.driven.block.flags & benilla_movement::flags::KEEPS_LISTED == 0;
    player.created_still = still;
    // The pitch goes into the block as it is, a write from outside the move.
    player.mover_pitch = c.pitch;
    player.driven.block.pitch = c.pitch;
    player.driven.block.update_anchors(false);
    // The create decides the body at once (`0x6e8397`) and lists it (`0x7b5020` at `0x6f1658`,
    // `0x6f16cd`), still or not.
    player.driven.unlisted = false;
    player.driven.passed_over = false;
    player.create_deck = c.transport;
    // Our own create counts as a fall told (`0x73c2d6`), so the first landing is reported at any
    // drop (`0x73d4b8`).
    player.told_falling = true;
    // The fall of a body the server put down at rest. The create queues one (`0x6f16a7`), which the
    // executor drops under the hold our own init sets (`0x6e7f5f`); the server's time sync behind
    // the create ends the hold, starts it (`0x6f05d2`-`0x6f05e6`) and sets the heartbeat's deadline
    // whether it fell or not (`0x6f0629`). We keep no hold, so both are done here. Under the settle
    // hold they wait for the release.
    player.driven.block.flags2 = c.flags2;
    if player.active && !player.settling {
        player.driven.block.start_falling_unless_free();
        player.driven.deadline = now_ms.wrapping_add(super::driven::HEARTBEAT_MS);
    }
}

/// The reference's masked merge of a server-authored `MOVEMENTFLAGS` (`old ^ ((old ^ wire) &
/// 0x77e03dff)`). `ON_TRANSPORT` is outside the mask, so a server pose never boards or deboards us.
pub(super) fn merge_server_flags(local: MoveFlags, wire: MoveFlags) -> MoveFlags {
    move_flags::merge_server_authored(local, wire)
}

/// Apply one bare self-addressed `MSG_MOVE_*`, a pose the server wrote for our mover (`.go`,
/// `.cheat fly`, an anticheat snap-back): a hard snap with no ack. The reference writes the pose
/// into its live cell and its integrator base, one cell for us ([`Player::pos`]), and our next
/// heartbeat carries it home.
///
/// Deviation: applied at arrival, because our own avatar has no motion to de-jitter; the reference
/// routes it through the replay chain remotes use, which paces to the sender's cadence and can hold
/// an early packet (up to 1000 ms in `net::motion`). A self-addressed stream, such as bursting
/// anticheat snap-backs, would need that pacing.
// `control`'s own transports query, passed through.
#[allow(clippy::type_complexity)]
fn apply_self_move(
    m: &SelfMoveMessage,
    player: &mut Player,
    cam: &mut FlyCam,
    time: &Time,
    transports: &super::TransportQuery,
) {
    let was_falling = player.move_flags.intersects(move_flags::FALLING);
    player.move_flags = merge_server_flags(player.move_flags, m.flags);
    let now_falling = player.move_flags.intersects(move_flags::FALLING);

    // Lift the merged modes into typed state, as `move_flags` is rebuilt every frame; the
    // reference's merge applies swimming too. `.cheat fly` sends SWIMMING with DISABLE_GRAVITY.
    player.swimming = player.move_flags.intersects(move_flags::SWIMMING);
    // 3.3.5a's own-mover mask holds FLYING too (`0x6eb730`, `0x77e00dff`).
    player.flying = player.move_flags.intersects(move_flags::FLYING);
    // The walk bit is lifted too, normally our own echoed back; else a server move would clear it
    // under a set latch, and the next frame would re-announce the gait.
    player.walking = player.move_flags.intersects(move_flags::WALKING);
    player.modes.merge_from_wire(player.move_flags);
    // The status apply puts the server's second word on our mover whole (`0x6eb904`).
    player.modes.flags2 = m.flags2;
    // Neither mode touches `settling`: the terrain streamer releases it in every mode alike.

    player.pos = wow_to_bevy(m.position);
    // Aim, body and camera turn by the same delta; the reference writes only the mover's facing,
    // and a hard camera set would yank the view on every `.cheat fly` toggle.
    let dyaw = wrap_pi(m.orientation - player.face_yaw);
    player.face_yaw = wrap_pi(player.face_yaw + dyaw);
    player.model_yaw = wrap_pi(player.model_yaw + dyaw);
    cam.yaw = wrap_pi(cam.yaw + dyaw);
    // The pitch goes into the block as it is, a write from outside the move.
    player.mover_pitch = m.pitch;
    player.driven.block.pitch = m.pitch;
    player.driven.block.update_anchors(false);

    // On a deck the packet moved us within the platform frame (`ON_TRANSPORT` is outside the mask):
    // re-anchor the local pose, or the next carry undoes the snap. Prefer the wire's deck-local
    // pose: at a cross-map seam our boat is still frozen on the source continent while `position`
    // is on the destination, so the subtraction would fling us thousands of yards.
    if let Some(ride) = player.ride.as_mut() {
        if let Ok((boat, ..)) = transports.get(ride.entity) {
            match m.transport.filter(|t| t.guid == ride.guid) {
                Some(t) => {
                    ride.local_pos = wow_to_bevy([t.pos.x, t.pos.y, t.pos.z]);
                    ride.boat_yaw = boat.rotation.to_euler(EulerRot::YXZ).0;
                    player.pos = boat.translation + boat.rotation * ride.local_pos;
                }
                None => {
                    ride.local_pos = boat.rotation.inverse() * (player.pos - boat.translation);
                    ride.boat_yaw = boat.rotation.to_euler(EulerRot::YXZ).0;
                }
            }
        }
    }

    // The arc follows the merged `FALLING` bit: seeded from the wire when set, ended when it just
    // cleared.
    match (was_falling, now_falling) {
        (_, true) => {
            let (vel_y, xy) = crate::net::jump_seed(m.jump, m.fall_time, player.modes.feather_fall);
            let t = m.fall_time as f32 / 1000.0;
            player.airborne_since = Some(time.elapsed_secs() - t);
            player.vel_y = vel_y;
            player.horiz_vel = wow_to_bevy([xy[0], xy[1], 0.0]);
        }
        (true, false) => {
            // Ended by the server (`Unit.cpp:10073` strips `FALLING|FALLING_FAR`), silently: the
            // packet moved us, so there is no fall height to report.
            player.airborne_since = None;
            player.vel_y = 0.0;
        }
        (false, false) => {}
    }
}

/// The worldport's teardown of every object (`0x4d6750` at `0x403ba7`) and of the movement
/// (`0x6f0c30` at `0x403b87`): each unit's queued events, the server's held for it and its
/// paths die with its block, so nothing received before the worldport runs or is acked after it.
pub(crate) fn movement_destroyed(world: &mut World) {
    let Some(mut p) = world.get_resource_mut::<Player>() else {
        return;
    };
    let p = &mut *p;
    p.driven.queue = Default::default();
    // The mover's path goes with its block: nothing walks it or owes its done on the new map.
    if p.driven.path.take().is_some() {
        p.driven.block.release_path();
    }
    p.server_riding = false;
    // The unit we drove dies with its block (its disable zeroes the mover, `0x7351c8`), and our
    // body's own state with ours: our create forces its state again (`0x6f1520`) as the mover.
    p.foreign_mover = None;
    p.own_modes = None;
    p.own_flying = None;
    p.own_sent = None;
    p.swap_sent(Default::default());
    p.body_queue = Default::default();
    p.body_path = None;
    p.body_ended = None;
    p.body_owed.clear();
    p.undriven_owed.clear();
    p.held_modes.clear();
    p.held_speeds.clear();
    p.held_heights.clear();
    p.held_teleports.clear();
    p.held_rides.clear();
    p.knockback.clear();
    p.received_at.clear();
    p.teleport_wait = None;
}

/// On a `/logout` or a lost session, reset the whole resource to its boot state, so the next login
/// owes nothing to the ended one. Whole, not by field: `/logout` roots us for the countdown
/// (`MiscHandler.cpp:329`) and the next session never unroots, so any kept mover state persists.
/// The reference also keeps no mover state, shutting the game down on logout.
pub(super) fn release_on_session_end(
    mut logouts: MessageReader<benilla_session::net::LoggedOutMessage>,
    mut lost: MessageReader<crate::net::DisconnectedMessage>,
    mut player: ResMut<Player>,
) {
    // `|`, not `||`: both readers must drain, or the unread one carries into the next frame.
    if logouts.read().next().is_some() | lost.read().any(|m| m.session_over) {
        // vmangos re-sends the modes the new session holds (`Player.cpp:19297-19311`).
        *player = Player::default();
    }
}

#[cfg(test)]
mod worldport_teardown_tests {
    use super::*;
    use crate::player::move_queue::{MoveEvent, Queued};

    /// Every unit's queue, path and held server events die at the worldport (`0x6f0c30` at
    /// `0x403b87`, `0x4d6750` at `0x403ba7`): our body's under a possession as well as the mover's.
    #[test]
    fn the_worldport_destroys_every_queue_and_held_event() {
        let mut world = World::new();
        let mut p = Player::default();
        let start = Queued {
            time: 5,
            event: MoveEvent::Start { forward: true },
        };
        let t = TeleportMessage {
            guid: 7,
            counter: 1,
            position: [0.0; 3],
            orientation: 0.0,
            transport: None,
            arrival: 2,
        };
        p.driven.queue.enqueue(start);
        p.driven.path = Some(Default::default());
        p.server_riding = true;
        p.body_queue.enqueue(start);
        p.body_ended = Some(Default::default());
        p.body_owed.push(movement_net::OwedAck::Teleport(t));
        p.undriven_owed.push(movement_net::OwedAck::Teleport(t));
        p.held_teleports.push(t);
        p.teleport_wait = Some(t);
        p.received_at.push((2, 5));
        world.insert_resource(p);
        movement_destroyed(&mut world);
        let p = world.resource::<Player>();
        assert!(p.driven.queue.is_empty() && p.body_queue.is_empty());
        assert!(p.driven.path.is_none() && !p.server_riding && !p.path_holds());
        assert!(p.body_ended.is_none() && p.teleport_wait.is_none());
        assert!(p.body_owed.is_empty() && p.undriven_owed.is_empty());
        assert!(p.held_teleports.is_empty() && p.received_at.is_empty());
    }
}

#[cfg(test)]
mod session_end_tests {
    use super::*;
    use crate::net::DisconnectedMessage;
    use benilla_protocol::SessionEnd;
    use benilla_session::net::LoggedOutMessage;

    fn harness() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<Player>()
            .add_message::<LoggedOutMessage>()
            .add_message::<DisconnectedMessage>()
            .add_systems(Update, release_on_session_end);
        app
    }

    /// A session that ran: in world, moving, every mode granted, the reins in other hands.
    fn a_session_that_ran(app: &mut App) {
        let mut p = app.world_mut().resource_mut::<Player>();
        p.active = true;
        p.modes = super::super::state::MoveModes {
            rooted: true,
            pending_root: true,
            water_walking: true,
            feather_fall: true,
            hover: true,
            levitating: true,
            can_fly: true,
            flags2: 0x4000 | 0x20,
        };
        p.autorun = true;
        p.control_lost = true;
        p.foreign_mover = Some(0xBB);
        p.server_riding = true;
        p.swimming = true;
        p.move_flags = crate::units::creature_anim::move_flags::FORWARD;
        p.pos = Vec3::new(10.0, 20.0, 30.0);
        p.owes_worldport_ack = true;
        p.airborne_since = Some(4.0);
    }

    /// `/logout` roots us (`MiscHandler.cpp:329`) and the next login is never unrooted:
    /// `SendInitialPacketsAfterAddToMap` re-roots only for a stun (`Player.cpp:19297-19311`).
    /// Checked against `Player::default()` whole, so a new field is covered.
    #[test]
    fn a_logout_takes_every_grant_the_ended_session_made() {
        let mut app = harness();
        a_session_that_ran(&mut app);
        app.world_mut().write_message(LoggedOutMessage);
        app.update();

        let p = app.world().resource::<Player>();
        assert!(
            p.modes == Default::default(),
            "the granted modes belonged to the mover that just ended — a root that survives \
             `/logout` means the character re-enters the world and WASD is dead"
        );
        assert!(
            *p == Player::default(),
            "and nothing else survives either: the session boundary returns the resource to the \
             state `player::setup` inserts at boot"
        );
    }

    /// A lost session is a different message on a different reader; the `|` draining both matters.
    #[test]
    fn a_lost_session_takes_them_too() {
        let mut app = harness();
        a_session_that_ran(&mut app);
        app.world_mut().write_message(DisconnectedMessage {
            reason: "world stream closed".into(),
            end: SessionEnd::Lost,
            session_over: true,
            kick_reason: 0,
        });
        app.update();

        assert!(*app.world().resource::<Player>() == Player::default());
    }

    /// `session_over: false` (the logout's own teardown, a seamless reconnect) keeps the body ours.
    #[test]
    fn a_teardown_that_is_not_the_end_keeps_the_avatar() {
        let mut app = harness();
        a_session_that_ran(&mut app);
        app.world_mut().write_message(DisconnectedMessage {
            reason: "logged out".into(),
            end: SessionEnd::LoggedOut,
            session_over: false,
            kick_reason: 0,
        });
        app.update();

        let p = app.world().resource::<Player>();
        assert!(
            p.active,
            "the session is not over — the avatar is still ours"
        );
        assert!(p.modes.rooted, "and so is everything granted to its mover");
    }
}

#[cfg(test)]
mod self_move_tests {
    use super::merge_server_flags;
    use crate::units::creature_anim::move_flags as f;
    use crate::units::creature_anim::move_flags::MoveFlags;

    /// `ON_TRANSPORT` is outside the merge mask `0x77e03dff`; `FALLING` is inside, which is
    /// how `.go forward` ends an arc.
    #[test]
    fn a_server_move_owns_the_wire_bits_and_leaves_the_transport_bit_alone() {
        // Riding a boat, running forward. The server says: standing still, falling, not on a boat.
        let local = f::ON_TRANSPORT | f::FORWARD;
        let wire = f::FALLING;
        let merged = merge_server_flags(local, wire);
        assert_eq!(
            merged & f::ON_TRANSPORT,
            f::ON_TRANSPORT,
            "the packet must not deboard a rider — bit 25 is the client's"
        );
        assert_eq!(merged & f::FALLING, f::FALLING, "the wire owns FALLING");
        assert!(
            !merged.intersects(f::FORWARD),
            "and it owns the direction bits too"
        );

        assert!(merge_server_flags(MoveFlags::empty(), f::ON_TRANSPORT).is_empty());
    }

    /// A GM fly toggle sends `DISABLE_GRAVITY | SWIMMING | DESCENDING | FLYING`.
    #[test]
    fn the_fly_toggle_arrives_whole() {
        const SET_FLY: MoveFlags = f::DISABLE_GRAVITY
            .union(f::SWIMMING)
            .union(f::DESCENDING)
            .union(f::FLYING);
        let merged = merge_server_flags(f::FORWARD, SET_FLY);
        assert_eq!(merged & f::DISABLE_GRAVITY, f::DISABLE_GRAVITY);
        assert_eq!(merged & f::SWIMMING, f::SWIMMING);
        // `.cheat fly off` sends flags 0.
        assert_eq!(
            merge_server_flags(merged, MoveFlags::empty()) & (f::DISABLE_GRAVITY | f::SWIMMING),
            MoveFlags::empty()
        );
    }

    #[test]
    fn every_modelled_flag_but_the_transport_bit_is_server_authored() {
        for (name, bit) in [
            ("DISABLE_GRAVITY", f::DISABLE_GRAVITY),
            ("FORWARD", f::FORWARD),
            ("BACKWARD", f::BACKWARD),
            ("STRAFE_LEFT", f::STRAFE_LEFT),
            ("STRAFE_RIGHT", f::STRAFE_RIGHT),
            ("LEFT", f::LEFT),
            ("RIGHT", f::RIGHT),
            ("WALKING", f::WALKING),
            ("ROOT", f::ROOT),
            ("FALLING", f::FALLING),
            ("FALLING_FAR", f::FALLING_FAR),
            ("SWIMMING", f::SWIMMING),
            ("WATERWALKING", f::WATERWALKING),
            ("ASCENDING", f::ASCENDING),
            ("DESCENDING", f::DESCENDING),
            ("CAN_FLY", f::CAN_FLY),
            ("FLYING", f::FLYING),
        ] {
            assert_eq!(
                bit & f::SERVER_AUTHORED,
                bit,
                "{name} must be inside the mask"
            );
        }
        assert!(!f::ON_TRANSPORT.intersects(f::SERVER_AUTHORED));
    }

    /// A login mid-flight: the create forces CAN_FLY, FLYING and the pitch in (`0x6f1520`), and a
    /// later create on the ground takes them away again.
    #[test]
    fn our_create_block_seeds_flight_and_the_modes() {
        let mut p = super::Player::default();
        super::apply_self_create(
            &mut p,
            &benilla_session::net::SelfCreateMover {
                transport: None,
                flags: f::CAN_FLY | f::FLYING | f::HOVER | f::ROOT,
                flags2: 0x2,
                pitch: 0.4,
            },
            0,
        );
        assert!(p.modes.can_fly && p.flying && p.modes.hover && p.modes.rooted);
        assert!(!p.swimming);
        assert_eq!(p.mover_pitch, 0.4);
        super::apply_self_create(
            &mut p,
            &benilla_session::net::SelfCreateMover {
                transport: None,
                flags: MoveFlags::empty(),
                flags2: 0,
                pitch: 0.0,
            },
            0,
        );
        assert!(!p.modes.can_fly && !p.flying && !p.modes.hover && !p.modes.rooted);
    }

    /// A create block left still is swim-decided in the constructor (`0x6eb98f` -> `0x6eb9a6`),
    /// swimming or not; a moving one (`0xc010ff`) is not.
    #[test]
    fn our_still_create_owes_its_constructor_decision() {
        for (flags, want) in [
            (MoveFlags::empty(), true),
            (f::ROOT, true),
            (f::FORWARD, false),
            (f::FALLING, false),
            (f::SWIMMING, true),
            (f::SWIMMING | f::FORWARD, false),
        ] {
            let mut p = super::Player::default();
            super::apply_self_create(
                &mut p,
                &benilla_session::net::SelfCreateMover {
                    transport: None,
                    flags,
                    flags2: 0,
                    pitch: 0.0,
                },
                0,
            );
            assert_eq!(p.created_still, want, "{flags:?}");
        }
    }

    /// The create zeroes the block's word (`0x6f1584`) and forces its own in (`0x6eb8f3`): a move
    /// held into a far worldport is gone from the block, and `ON_TRANSPORT` stays the tail's.
    #[test]
    fn our_create_block_replaces_the_blocks_word() {
        let mut p = super::Player::default();
        p.driven.block.flags = (f::FORWARD | f::LEFT).bits();
        super::apply_self_create(
            &mut p,
            &benilla_session::net::SelfCreateMover {
                transport: None,
                flags: f::SWIMMING | f::ON_TRANSPORT,
                flags2: 0,
                pitch: 0.0,
            },
            0,
        );
        assert_eq!(p.driven.block.flags, f::SWIMMING.bits());
    }

    /// A create for a body we drive in a loaded world starts its fall (`0x98b710` at `0x6f05e6`),
    /// unless it swims, flies, floats or has gravity off (`0x6eaba0`) or is rooted (`0x98837b`). A
    /// hover or a move in the create stops none. Before the seat and under the settle hold it
    /// starts none.
    #[test]
    fn our_create_starts_the_fall_of_a_body_at_rest() {
        let falls = |active, settling, flags: MoveFlags, flags2| {
            let mut p = super::Player {
                active,
                settling,
                ..Default::default()
            };
            super::apply_self_create(
                &mut p,
                &benilla_session::net::SelfCreateMover {
                    transport: None,
                    flags,
                    flags2,
                    pitch: 0.0,
                },
                0,
            );
            p.driven.block.flags & f::FALLING.bits() != 0
        };
        for (flags, flags2, want) in [
            (MoveFlags::empty(), 0, true),
            (f::HOVER, 0, true),
            (f::FORWARD, 0, true),
            (f::SWIMMING, 0, false),
            (f::CAN_FLY | f::FLYING, 0, false),
            (f::DISABLE_GRAVITY, 0, false),
            (MoveFlags::empty(), 0x4, false),
            (f::ROOT, 0, false),
        ] {
            assert_eq!(
                falls(true, false, flags, flags2),
                want,
                "{flags:?} {flags2:#x}"
            );
        }
        assert!(!falls(true, true, MoveFlags::empty(), 0), "settling");
        assert!(!falls(false, false, MoveFlags::empty(), 0), "not seated");
    }

    /// Our create puts the first heartbeat 500 ms off, whether the body falls or not (`0x6f0629`
    /// -> `0x6e9b70`). Under the settle hold the deadline is the release's to set.
    #[test]
    fn our_create_sets_the_heartbeat_s_deadline() {
        let created = |settling, flags| {
            let mut p = super::Player {
                active: true,
                settling,
                ..Default::default()
            };
            p.driven.deadline = 7;
            super::apply_self_create(
                &mut p,
                &benilla_session::net::SelfCreateMover {
                    transport: None,
                    flags,
                    flags2: 0,
                    pitch: 0.0,
                },
                9000,
            );
            p.driven.deadline
        };
        assert_eq!(created(false, MoveFlags::empty()), 9500);
        assert_eq!(created(false, f::SWIMMING), 9500);
        assert_eq!(created(true, MoveFlags::empty()), 7, "settling");
    }

    /// Our create counts as a fall told (`0x73c2d6`), so the landing after a map change is reported
    /// at any drop (`0x73d4b8`).
    #[test]
    fn our_create_counts_as_a_fall_told() {
        let mut p = super::Player {
            active: true,
            ..Default::default()
        };
        super::apply_self_create(
            &mut p,
            &benilla_session::net::SelfCreateMover {
                transport: None,
                flags: MoveFlags::empty(),
                flags2: 0,
                pitch: 0.0,
            },
            0,
        );
        assert!(p.told_falling);
    }
}

#[cfg(test)]
mod control_tests {
    use super::*;
    use crate::player::far_sight::FarSightCamera;
    use crate::units::vehicle::MoverGlobal;
    use benilla_protocol::field::FIELD_OBJECT_TYPE;
    use benilla_session::net::{GuidIndex, ObjectStore, SelfGuid};

    const ME: u64 = 0x0000_0000_0000_0045;
    const VEHICLE: u64 = 0xF150_0000_0000_0106;
    const CREATURE: u64 = 0xF130_000C_1A00_A2B4;

    /// A battleground's end revokes control and never restores it; the world entry after the
    /// teleport out hands it back (`0x6e80b6`). A possession keeps its own state.
    #[test]
    fn a_world_entry_hands_back_a_revoked_control() {
        let mut p = Player {
            control_lost: true,
            ..Player::default()
        };
        hand_back_control(&mut p);
        assert!(!p.control_lost, "the frozen body moves again");

        let mut possessing = Player {
            control_lost: true,
            foreign_mover: Some(CREATURE),
            ..Player::default()
        };
        hand_back_control(&mut possessing);
        assert!(possessing.control_lost);
    }

    /// A world with our player held, in control and the mover, and the commands it sends.
    fn fixture() -> (World, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(SelfGuid(Some(ME)));
        world.init_resource::<GuidIndex>();
        world.init_resource::<Player>();
        world.init_resource::<benilla_session::net::ControlFlag>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        hold(&mut world, ME, 0x19);
        hand_back_control_at_create(&mut world);
        world.insert_resource(MoverGlobal(ME));
        (world, rx)
    }

    /// `guid` held as an object of type mask `mask`.
    fn hold(world: &mut World, guid: u64, mask: u32) {
        let fields = benilla_protocol::ObjectFields::from_pairs(&[(FIELD_OBJECT_TYPE, mask)]);
        let e = world.spawn(ObjectStore(fields)).id();
        world.resource_mut::<GuidIndex>().0.insert(guid, e);
    }

    fn global(world: &World) -> u64 {
        world.resource::<MoverGlobal>().0
    }

    /// The mover claims sent, in order.
    fn claims(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<String> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::SetActiveMover { guid } => Some(format!("set {guid:#x}")),
                ClientCommand::NotActiveMover { guid, .. } => Some(format!("not {guid:#x}")),
                _ => None,
            })
            .collect()
    }

    /// With the camera on the unit named (`0x72ccc9`, `0x72ccd0`): in control it is stored
    /// (`0x72cce4`); out of control and the mover, none is (`0x72ccf3`, `0x72cd0f`); out of control
    /// and not the mover, nothing runs.
    #[test]
    fn the_camera_on_the_unit_stores_it_in_control_and_none_out_of_it() {
        let (mut world, rx) = fixture();
        control_update(&mut world, ME, false);
        assert_eq!(global(&world), 0);
        assert!(!in_local_control(&world, ME));
        control_update(&mut world, ME, false);
        assert_eq!(global(&world), 0);
        control_update(&mut world, ME, true);
        assert_eq!(global(&world), ME);
        assert!(in_local_control(&world, ME));
        assert_eq!(
            claims(&rx),
            [format!("not {ME:#x}"), format!("set {ME:#x}")]
        );
    }

    /// A grant for a unit the camera is not on stores nothing (`0x72cd1e`-`0x72cd34`): the mover
    /// moves to it at the far-sight toggle that puts the camera on it (`0x6e29f0`).
    #[test]
    fn a_grant_with_the_camera_on_us_waits_for_the_far_sight_toggle() {
        let (mut world, rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        control_update(&mut world, VEHICLE, true);
        assert_eq!(global(&world), ME, "the camera is still on us");
        assert!(in_local_control(&world, VEHICLE));
        assert!(claims(&rx).is_empty());
        world.insert_resource(FarSightCamera(Some(VEHICLE)));
        control_update(&mut world, VEHICLE, true);
        assert_eq!(global(&world), VEHICLE, "the camera on it, in control");
        assert_eq!(
            claims(&rx),
            [format!("not {ME:#x}"), format!("set {VEHICLE:#x}")],
            "our player's hand-over goes out ahead of the claim (`0x7290fd`, `0x729157`)"
        );
        assert_eq!(world.resource::<Player>().foreign_mover, Some(VEHICLE));
    }

    /// With the camera elsewhere, only the mover losing control runs the setter: the camera's unit
    /// when it is in control (`0x72cd7c`), else none (`0x72cd0f`); a restore of ours stores nothing.
    #[test]
    fn the_mover_out_of_control_hands_over_to_the_cameras_unit() {
        let (mut world, rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        control_update(&mut world, VEHICLE, true);
        world.insert_resource(FarSightCamera(Some(VEHICLE)));
        control_update(&mut world, ME, false);
        assert_eq!(
            global(&world),
            VEHICLE,
            "our player the mover, the vehicle in control"
        );
        let _ = claims(&rx);
        control_update(&mut world, ME, true);
        assert_eq!(
            global(&world),
            VEHICLE,
            "a restore off camera stores nothing"
        );
        control_update(&mut world, VEHICLE, false);
        assert_eq!(global(&world), 0, "the camera's unit, out of control");
        assert!(world.resource::<Player>().control_lost);
        assert!(claims(&rx).is_empty(), "none is claimed (`0x729117`)");

        let (mut world, _rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        world.insert_resource(FarSightCamera(Some(VEHICLE)));
        control_update(&mut world, ME, false);
        assert_eq!(global(&world), 0, "the camera's unit not in control");
    }

    /// Every command sent, by kind.
    fn sends(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<String> {
        rx.try_iter()
            .map(|c| match c {
                ClientCommand::Move { kind, .. } => format!("move {kind:?}"),
                ClientCommand::SetActiveMover { guid } => format!("set {guid:#x}"),
                ClientCommand::NotActiveMover { guid, .. } => format!("not {guid:#x}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    /// A vehicle we drive, handed off with events queued, is flushed at the setter (`0x7290dc` ->
    /// `0x6ee920`): an input's event runs no case and sends nothing, the walk toggle sets its run
    /// mode (`0x6ed0f0`), then it halts with no send (`0x6e9980`); only our player sends the
    /// hand-over (`0x7290ee`-`0x7290fd`).
    #[test]
    fn a_vehicle_handed_off_mid_move_is_flushed_at_the_setter() {
        use super::super::move_queue::{MoveEvent, Queued};
        use benilla_movement::flags as mf;
        let (mut world, rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        world.insert_resource(MoverGlobal(VEHICLE));
        {
            let mut p = world.resource_mut::<Player>();
            p.foreign_mover = Some(VEHICLE);
            p.driven.block.flags = mf::FORWARD | mf::LEFT;
            p.move_flags = move_flags::FORWARD | move_flags::LEFT;
            for (time, event) in [
                (10, MoveEvent::StartStrafe { left: true }),
                (10, MoveEvent::Jump),
                (11, MoveEvent::RunMode { run: false }),
            ] {
                p.driven.queue.enqueue(Queued { time, event });
            }
        }
        crate::units::vehicle::set_active_mover(&mut world, ME);
        let p = world.resource::<Player>();
        assert_eq!(
            p.driven.queue.events().collect::<Vec<_>>(),
            [MoveEvent::FallTry],
            "the queue is flushed, and the activation's fall queued (`0x6ee910`)"
        );
        assert!(p.walking, "the walk toggle set its run mode");
        assert_eq!(
            p.driven.block.flags & (mf::FORWARD | mf::STRAFE_LEFT | mf::LEFT | mf::FALLING),
            0,
            "the halt lets every channel go and the jump ran no case"
        );
        assert_eq!(
            sends(&rx),
            [format!("set {ME:#x}")],
            "a vehicle's halt and flush send nothing, nor a hand-over"
        );
    }

    /// A teleport still waiting on its transport when our player is handed off is snapped as the
    /// flush runs its event and acks it (`0x6ed0f0` at `0x6ed84e`): the flush has no transport wait,
    /// which is the executor's alone (`0x71c600` at `0x6ef8cc`).
    #[test]
    fn a_flushed_teleport_that_waited_on_its_transport_snaps_before_its_ack() {
        use super::super::move_queue::{MoveEvent, Queued};
        let (mut world, rx) = fixture();
        world.init_resource::<Time>();
        world.spawn((
            Camera::default(),
            FlyCam {
                yaw: 0.0,
                pitch: 0.0,
                speed: 0.0,
            },
        ));
        hold(&mut world, VEHICLE, 0x9);
        let t = TeleportMessage {
            guid: ME,
            counter: 6,
            position: [50.0, 60.0, 70.0],
            orientation: 0.0,
            transport: Some((0x1FC0_0000_0000_0009, [1.0, 2.0, 3.0], 0.0)),
            arrival: 0,
        };
        {
            let mut p = world.resource_mut::<Player>();
            p.teleport_wait = Some(t);
            p.driven.queue.enqueue(Queued {
                time: 10,
                event: MoveEvent::Server(movement_net::OwedAck::Teleport(t)),
            });
        }
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        let p = world.resource::<Player>();
        assert_eq!(p.teleport_wait, None, "snapped at the flush");
        assert!(p.teleported);
        assert_eq!(p.pos, wow_to_bevy([50.0, 60.0, 70.0]));
        let sent = sends(&rx);
        assert!(
            sent.iter().any(|s| s.starts_with("TeleportAck")),
            "{sent:?}"
        );
    }

    /// Our player handed off while moving sends its hand-over and nothing ahead of it: the halt's
    /// stops go out with `send` 0 (`0x6e99bc`, `0x6e99f0`, `0x6e9a32`).
    #[test]
    fn our_player_handed_off_mid_move_sends_no_stop() {
        let (mut world, rx) = fixture();
        {
            let mut p = world.resource_mut::<Player>();
            p.driven.block.flags = benilla_movement::flags::FORWARD;
            p.move_flags = move_flags::FORWARD;
        }
        crate::units::vehicle::set_active_mover(&mut world, 0);
        assert_eq!(sends(&rx), [format!("not {ME:#x}")]);
        assert!(world.resource::<Player>().move_flags.is_empty());
    }

    /// The second words and counters of what was sent: the acks, and our hand-over as counter 0.
    fn words(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<(u32, u16)> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::MoveModeAck {
                    counter, flags2, ..
                } => Some((counter, flags2)),
                ClientCommand::NotActiveMover { flags2, .. } => Some((0, flags2)),
                _ => None,
            })
            .collect()
    }

    fn queued_mode(counter: u32, mode: MoveMode, before2: u16) -> super::super::move_queue::Queued {
        super::super::move_queue::Queued {
            time: 10,
            event: super::super::move_queue::MoveEvent::Server(movement_net::OwedAck::Mode {
                msg: benilla_session::net::MoveModeMessage {
                    guid: ME,
                    counter,
                    mode,
                    apply: true,
                    arrival: u64::from(counter),
                },
                flipped: MoveFlags::empty(),
                before: MoveFlags::empty(),
                before2,
            }),
        }
    }

    const STALE: u16 = benilla_movement::blend::BLENDS | 0x20;

    /// The outgoing mover's flush clears the blend bits ahead of its events (`0x6ed7f3`), so the
    /// ack it runs and the hand-over behind it carry them cleared; the mover a path keeps from the
    /// flush (`0x7290c7`-`0x7290d8`) keeps them.
    #[test]
    fn the_outgoing_flush_clears_the_blend_bits_before_its_events() {
        for holds in [false, true] {
            let (mut world, rx) = fixture();
            {
                let mut p = world.resource_mut::<Player>();
                p.modes.flags2 = STALE;
                p.driven.block.flags2 = STALE;
                p.server_riding = holds;
                p.driven
                    .queue
                    .enqueue(queued_mode(3, MoveMode::FeatherFall, STALE));
            }
            mover_outgoing(&mut world, ME);
            let p = world.resource::<Player>();
            let seen = (words(&rx), p.modes.flags2, p.driven.block.flags2);
            if holds {
                assert_eq!(seen, (vec![], STALE, STALE), "no flush");
            } else {
                assert_eq!(seen, (vec![(3, 0x20), (0, 0x20)], 0x20, 0x20));
            }
        }
    }

    /// A monster move's flush of the mover clears the bits, also under a path that keeps the block
    /// from the halt (`0x6ed7f3` is ahead of `0x6ed85c`); one for another unit leaves ours.
    #[test]
    fn a_monster_moves_flush_clears_the_movers_blend_bits() {
        for (unit, left) in [(ME, 0x20), (CREATURE, STALE)] {
            let (mut world, _rx) = fixture();
            {
                let mut p = world.resource_mut::<Player>();
                p.active = true;
                p.server_riding = true;
                p.modes.flags2 = STALE;
                p.driven.block.flags2 = STALE;
            }
            flush_for_move(&mut world, unit);
            let p = world.resource::<Player>();
            assert_eq!((p.modes.flags2, p.driven.block.flags2), (left, left));
        }
    }

    /// A unit taken brings its own second word, whose blend bits its activation's flush clears
    /// (`0x6ee878` -> `0x6ed7f3`).
    #[test]
    fn the_activation_clears_the_taken_units_blend_bits() {
        let (mut world, _rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        let e = world.resource::<GuidIndex>().0[&VEHICLE];
        world
            .entity_mut(e)
            .insert(crate::units::vehicle::MoveFlags2(STALE));
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        assert_eq!(world.resource::<Player>().move_flags2(), 0x20);
    }

    /// A monster move on our body off the mover flushes it (`0x73c90b`): its own second word loses
    /// the blend bits before its queued events are acked, each ack carrying them cleared.
    #[test]
    fn a_move_on_our_body_off_the_mover_clears_its_blend_bits() {
        let (mut world, rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        let me = world.resource::<GuidIndex>().0[&ME];
        world
            .entity_mut(me)
            .insert((Transform::default(), benilla_session::net::SelfPlayer));
        world.resource_mut::<Player>().modes.flags2 = STALE;
        // Not off the mover: nothing of this runs.
        {
            let mut p = world.resource_mut::<Player>();
            our_body_moved(&mut p, Default::default(), 1000, None::<fn(&mut _)>);
            assert_eq!(p.modes.flags2, STALE);
        }
        world.resource_mut::<Player>().server_riding = true;
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        rx.try_iter().count();
        {
            let mut p = world.resource_mut::<Player>();
            for counter in [3, 4] {
                p.body_queue
                    .enqueue(queued_mode(counter, MoveMode::FeatherFall, STALE));
            }
            let seed = benilla_movement::block::MoveBlock {
                flags2: STALE,
                ..Default::default()
            };
            let end = our_body_moved(&mut p, seed, 1000, None::<fn(&mut _)>);
            assert_eq!(end, None);
            assert_eq!(p.body_block.map(|b| b.flags2), Some(0x20));
            assert_eq!(p.own_modes.map(|m| m.flags2), Some(0x20));
        }
        body_acks_before_the_return(&mut world, ME);
        assert_eq!(words(&rx), [(3, 0x20), (4, 0x20)]);
    }

    /// A server's event queued on the outgoing mover runs in the flush: applied to the block and
    /// acked through the move sender (`0x6ed0f0` -> `0x6ed70a`), ahead of the hand-over
    /// (`0x7290fd`); the input's event beside it sends nothing.
    #[test]
    fn a_queued_root_is_applied_and_acked_ahead_of_the_hand_over() {
        use super::super::move_queue::{MoveEvent, Queued};
        use super::super::movement_net::OwedAck;
        let (mut world, rx) = fixture();
        {
            let mut p = world.resource_mut::<Player>();
            p.driven.block.flags = benilla_movement::flags::FORWARD;
            p.driven.last_ms = Some(20);
            let root = benilla_session::net::MoveModeMessage {
                guid: ME,
                counter: 3,
                mode: MoveMode::Root,
                apply: true,
                arrival: 0,
            };
            for event in [
                MoveEvent::StartStrafe { left: true },
                MoveEvent::Server(OwedAck::Mode {
                    msg: root,
                    flipped: move_flags::ROOT,
                    before: MoveFlags::empty(),
                    before2: 0,
                }),
            ] {
                p.driven.queue.enqueue(Queued { time: 10, event });
            }
        }
        crate::units::vehicle::set_active_mover(&mut world, 0);
        let sent: Vec<String> = rx
            .try_iter()
            .map(|c| match c {
                ClientCommand::MoveModeAck { counter, .. } => format!("ack {counter}"),
                ClientCommand::NotActiveMover { guid, .. } => format!("not {guid:#x}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(sent, ["ack 3".to_string(), format!("not {ME:#x}")]);
        let p = world.resource::<Player>();
        assert!(p.driven.queue.is_empty());
        assert_ne!(
            p.driven.block.flags & benilla_movement::flags::ROOT,
            0,
            "the root applied to the block"
        );
    }

    /// A server path on the outgoing mover skips the flush and the hand-over unless its flags hold
    /// `0x400` (`0x7290c7`-`0x7290d8` jump to `0x729104` on a path without it): the queue waits on
    /// our body, its own (`0x6f09f0` at `0x6f147f`), not on the unit taken, and only the claim goes;
    /// a `0x400` path still flushes (`0x7290dc`) and sends `CMSG_MOVE_NOT_ACTIVE_MOVER`
    /// (`0x7290fd`).
    #[test]
    fn a_server_path_skips_the_flush_and_the_hand_over_unless_it_holds_0x400() {
        use super::super::move_queue::{MoveEvent, Queued};
        let mut seen = Vec::new();
        for flags in [0, super::super::controller::SPLINE_TIME_SKIP] {
            let (mut world, rx) = fixture();
            {
                let mut p = world.resource_mut::<Player>();
                p.server_riding = true;
                p.driven.path = Some(benilla_movement::spline::Path {
                    flags,
                    ..Default::default()
                });
                p.driven.queue.enqueue(Queued {
                    time: 10,
                    event: MoveEvent::Stop,
                });
            }
            hold(&mut world, VEHICLE, 0x9);
            crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
            let p = world.resource::<Player>();
            seen.push((
                sends(&rx),
                p.driven.queue.events().eq([MoveEvent::FallTry]),
                p.body_queue.is_empty(),
            ));
        }
        assert_eq!(
            seen,
            [
                (vec![format!("set {VEHICLE:#x}")], true, false),
                (
                    vec![format!("not {ME:#x}"), format!("set {VEHICLE:#x}")],
                    true,
                    true
                ),
            ]
        );
    }

    /// A move start queued under a server path without `0x400` stays on our body's queue when a
    /// vehicle takes the mover (`0x7290c7`-`0x7290d8`), and runs when our body's update runs it
    /// once the path is done (`0x6f1421`, the movers walk's call at `0x6f147f`): its case runs on
    /// our body's own block (`0x988a20` at `0x6efa80`) and its send is refused, our body not the
    /// mover (`0x71ef20` at `0x71efd9`, `0x71ef28`), so nothing goes out under the vehicle's guid
    /// or ours. The executor stops at the first event not yet due (`0x6ef894`-`0x6ef89a`): a walk
    /// toggle queued later waits for the update that reaches its time, then sets the block's
    /// walk mode (`0x98b0e0` at `0x6efe0b`). The block comes back with the reins as the update
    /// left it, and the activation's flush halts it (`0x6ee878` -> `0x6ed871`): the walk mode
    /// stays, the move is let go.
    #[test]
    fn our_bodys_start_left_at_a_skipped_flush_runs_off_its_own_queue_and_sends_nothing() {
        use super::super::move_queue::{MoveEvent, Queued};
        use benilla_movement::flags::{FORWARD, WALKING};
        let (mut world, rx) = fixture();
        {
            let mut p = world.resource_mut::<Player>();
            p.server_riding = true;
            p.driven.last_ms = Some(1000);
            p.driven.path = Some(benilla_movement::spline::Path {
                duration_ms: 1500,
                duration_mod: 1.0,
                id: 7,
                ..Default::default()
            });
            p.driven.queue.enqueue(Queued {
                time: 1010,
                event: MoveEvent::Start { forward: true },
            });
            p.driven.queue.enqueue(Queued {
                time: 1700,
                event: MoveEvent::RunMode { run: false },
            });
        }
        hold(&mut world, VEHICLE, 0x9);
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        let start = MoveEvent::Start { forward: true };
        let walk = MoveEvent::RunMode { run: false };
        let body = |world: &World| {
            let p = world.resource::<Player>();
            (
                p.body_queue.events().collect::<Vec<_>>(),
                p.body_block.map_or(0, |b| b.flags & (FORWARD | WALKING)),
            )
        };
        let update = |world: &mut World, at: u32, waiting: bool| {
            run_body_queue(&mut world.resource_mut::<Player>(), at, waiting, &|_| false);
        };
        let stored = (sends(&rx), body(&world));
        // The path still runs at the first update, which leaves the queue alone; past it, an
        // update while our body waits on its vehicle's transition anim leaves it whole too
        // (`0x6ef8a0`-`0x6ef8bc` -> `0x6f081c`); the next runs what is due; the last reaches the
        // walk toggle's time.
        update(&mut world, 1200, false);
        let held = body(&world);
        update(&mut world, 1600, true);
        let waited = (sends(&rx), body(&world));
        update(&mut world, 1600, false);
        let ran = (sends(&rx), body(&world));
        update(&mut world, 1800, false);
        let walked = (sends(&rx), body(&world));
        crate::units::vehicle::set_active_mover(&mut world, ME);
        let back = world.resource::<Player>().driven.block.flags & (FORWARD | WALKING);
        assert_eq!(
            stored,
            (vec![format!("set {VEHICLE:#x}")], (vec![start, walk], 0))
        );
        assert_eq!(held, (vec![start, walk], 0));
        assert_eq!(
            waited,
            (vec![], (vec![start, walk], 0)),
            "the wait holds the queue"
        );
        assert_eq!(ran, (vec![], (vec![walk], FORWARD)));
        assert_eq!(walked, (vec![], (vec![], FORWARD | WALKING)));
        assert_eq!(
            back, WALKING,
            "the block comes back with the reins, halted by the activation's flush"
        );
    }

    /// A seat's path on our body, on the legacy walk, holds the flush like any path without
    /// `0x400` (`0x7290c7`-`0x7290d8`), and it is our body's own (`[movement+0xbc]`): after the
    /// store (`0x72910a`) the vehicle taken rides none of it nor moves with our moves or our root,
    /// which the setter's sync gates on (`0x729205`), and our queue and modes wait on our body.
    #[test]
    fn a_seat_ride_on_our_body_stays_ours_across_the_store() {
        use super::super::move_queue::{MoveEvent, Queued};
        let (mut world, rx) = fixture();
        {
            let mut p = world.resource_mut::<Player>();
            p.server_riding = true;
            p.modes.rooted = true;
            p.driven.block.flags = benilla_movement::flags::FORWARD;
            p.move_flags = move_flags::FORWARD;
            p.driven.queue.enqueue(Queued {
                time: 10,
                event: MoveEvent::Stop,
            });
        }
        hold(&mut world, VEHICLE, 0x9);
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        let p = world.resource::<Player>();
        assert_eq!(
            (
                sends(&rx),
                p.server_riding,
                p.driven.block.flags & benilla_movement::flags::FORWARD,
                p.move_flags.is_empty(),
                p.driven.queue.events().eq([MoveEvent::FallTry]),
                p.body_queue.is_empty(),
                p.modes.rooted,
                p.own_modes.map(|m| m.rooted)
            ),
            (
                vec![format!("set {VEHICLE:#x}")],
                false,
                0,
                true,
                true,
                false,
                false,
                Some(true)
            )
        );
    }

    /// Our body's acks still owed when the reins come back go out ahead of the store's claim, from
    /// its own status in wire order, as its own queue acked each event it ran (`0x6ef860` ->
    /// `0x7413f0`): never run again on the driven block, nor dropped with the body's status.
    #[test]
    fn our_bodys_owed_acks_go_out_before_the_reins_come_back() {
        use super::super::movement_net::OwedAck;
        let (mut world, rx) = fixture();
        world.spawn((benilla_session::net::SelfPlayer, Transform::default()));
        hold(&mut world, VEHICLE, 0x9);
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        let root = |counter, arrival| OwedAck::Mode {
            msg: benilla_session::net::MoveModeMessage {
                guid: ME,
                counter,
                mode: MoveMode::Root,
                apply: counter == 6,
                arrival,
            },
            flipped: move_flags::ROOT,
            before: MoveFlags::empty(),
            before2: 0,
        };
        {
            let mut p = world.resource_mut::<Player>();
            p.body_owed.push(root(6, 2));
            p.body_owed.push(root(5, 1));
        }
        let _ = sends(&rx);
        crate::units::vehicle::set_active_mover(&mut world, ME);
        let sent: Vec<String> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::MoveModeAck { counter, .. } => Some(format!("ack {counter}")),
                ClientCommand::SetActiveMover { guid } => Some(format!("set {guid:#x}")),
                _ => None,
            })
            .collect();
        let p = world.resource::<Player>();
        assert_eq!(
            (sent, p.body_owed.len(), p.driven.queue.server().count()),
            (
                vec![
                    "ack 5".to_string(),
                    "ack 6".to_string(),
                    format!("set {ME:#x}")
                ],
                0,
                0
            )
        );
    }

    /// Our body's path is its own (`[movement+0xbc]`) across the setter's store (`0x72910a`) and
    /// back: when the reins come back before it runs out, it moves our block again, unhalted by
    /// the activation's flush, which still empties the queue (`0x6ed832`-`0x6ed86d`); one its last
    /// update ran out (`0x98cab6`) is stopped and gone, the block halted and a fall queued
    /// (`0x6ee8e8`, `0x6ee910`).
    #[test]
    fn our_bodys_path_comes_back_with_the_reins_while_it_runs() {
        use super::super::move_queue::{MoveEvent, Queued};
        let mut seen = Vec::new();
        for duration_ms in [10_000, 500] {
            let (mut world, _rx) = fixture();
            {
                let mut p = world.resource_mut::<Player>();
                p.server_riding = true;
                p.driven.last_ms = Some(1000);
                p.driven.block.flags = benilla_movement::flags::FORWARD;
                p.driven.path = Some(benilla_movement::spline::Path {
                    duration_ms,
                    duration_mod: 1.0,
                    id: 7,
                    ..Default::default()
                });
                p.driven.queue.enqueue(Queued {
                    time: 10,
                    event: MoveEvent::Stop,
                });
            }
            hold(&mut world, VEHICLE, 0x9);
            crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
            crate::units::vehicle::set_active_mover(&mut world, ME);
            let p = world.resource::<Player>();
            seen.push((
                p.driven.path.as_ref().map(|p| p.id),
                p.server_riding,
                p.driven.block.flags & benilla_movement::flags::FORWARD,
                p.driven.queue.events().collect::<Vec<_>>(),
                p.body_path.is_none() && p.body_queue.is_empty(),
            ));
        }
        assert_eq!(
            seen,
            [
                (
                    Some(7),
                    true,
                    benilla_movement::flags::FORWARD,
                    vec![],
                    true
                ),
                (None, false, 0, vec![MoveEvent::FallTry], true),
            ]
        );
    }

    /// A still body off the movers list is listed again as the reins come home: the activation
    /// of the unit taken (`0x7291f3` -> `0x6ee870`), with no live path on it, queues the event
    /// `0x6eccf0`, which lists it (`0x6ecd3f`), so its next update runs and ends in the swim
    /// decision (`0x6f147f` -> `0x6f0bba`). The flush runs first (`0x6ee878`), so the queue holds
    /// that fall alone (`0x6ee910`), and the hand-over's own mark lists it.
    #[test]
    fn the_reins_coming_home_list_a_still_body_again() {
        use super::super::move_queue::MoveEvent;
        let (mut world, _rx) = fixture();
        {
            let mut p = world.resource_mut::<Player>();
            p.driven.last_ms = Some(1000);
            p.driven.unlisted = true;
            p.driven.passed_over = true;
        }
        hold(&mut world, VEHICLE, 0x9);
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        crate::units::vehicle::set_active_mover(&mut world, ME);
        let p = world.resource::<Player>();
        assert!(p.foreign_mover.is_none(), "our body is the mover again");
        assert_eq!(
            p.driven.queue.timed(),
            [(1000, MoveEvent::FallTry)],
            "the activation's fall, queued last on no path"
        );
        assert!(p.driven.path.is_none(), "no path on it");
        assert!(
            !p.driven.unlisted && !p.driven.passed_over,
            "listed: its next update ends in a decision"
        );
    }

    /// The incoming mover's activation flushes its queue with (0, 0) (`0x6ee878` -> `0x6ed7e0`):
    /// our body's queued root, held while a vehicle moved, is applied and acked with our body the
    /// mover, after the store's claim (`0x729157`), and its move start is let go unsent
    /// (`0x6ed0f0`'s default); the flush halts the block, no path holding it (`0x6ed871`).
    #[test]
    fn the_activation_flushes_our_bodys_queue_as_the_mover() {
        use super::super::move_queue::{MoveEvent, Queued};
        use super::super::movement_net::OwedAck;
        let (mut world, rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        let _ = sends(&rx);
        {
            let mut p = world.resource_mut::<Player>();
            p.driven.last_ms = Some(500);
            let root = benilla_session::net::MoveModeMessage {
                guid: ME,
                counter: 4,
                mode: MoveMode::Root,
                apply: true,
                arrival: 0,
            };
            for event in [
                MoveEvent::Start { forward: true },
                MoveEvent::Server(OwedAck::Mode {
                    msg: root,
                    flipped: move_flags::ROOT,
                    before: MoveFlags::empty(),
                    before2: 0,
                }),
            ] {
                p.body_queue.enqueue(Queued { time: 400, event });
            }
        }
        crate::units::vehicle::set_active_mover(&mut world, ME);
        let sent: Vec<String> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::MoveModeAck { counter, .. } => Some(format!("ack {counter}")),
                ClientCommand::SetActiveMover { guid } => Some(format!("set {guid:#x}")),
                ClientCommand::Move { kind, .. } => Some(format!("move {kind:?}")),
                _ => None,
            })
            .collect();
        let p = world.resource::<Player>();
        assert_eq!(sent, [format!("set {ME:#x}"), "ack 4".to_string()]);
        assert_eq!(
            p.driven.block.flags
                & (benilla_movement::flags::ROOT | benilla_movement::flags::FORWARD),
            benilla_movement::flags::ROOT,
            "the root applied, the start let go"
        );
        assert_eq!(
            p.driven.queue.timed(),
            [(500, MoveEvent::FallTry)],
            "the flushed queue holds only the activation's fall"
        );
    }

    /// A path of our body's that ended while a vehicle moved stays on it marked `0x400`
    /// (`0x6eae7c`, the return at `0x6eaecb`), and the activation stops it as the active mover's:
    /// removed and its done sent with the reins (`0x6ee8e8` -> `0x6eaf36`); a path still running
    /// comes back and owes nothing.
    #[test]
    fn our_bodys_path_ended_off_the_mover_owes_its_done_at_the_activation() {
        let mut seen = Vec::new();
        for duration_ms in [10_000, 500] {
            let (mut world, rx) = fixture();
            {
                let mut p = world.resource_mut::<Player>();
                p.server_riding = true;
                p.driven.last_ms = Some(1000);
                p.driven.path = Some(benilla_movement::spline::Path {
                    duration_ms,
                    duration_mod: 1.0,
                    id: 7,
                    start_ms: 1000,
                    ..Default::default()
                });
            }
            hold(&mut world, VEHICLE, 0x9);
            crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
            world.resource_mut::<Player>().driven.last_ms = Some(1600);
            let _ = sends(&rx);
            crate::units::vehicle::set_active_mover(&mut world, ME);
            let dones: Vec<u32> = rx
                .try_iter()
                .filter_map(|c| match c {
                    ClientCommand::MoveSplineDone { spline_id, .. } => Some(spline_id),
                    _ => None,
                })
                .collect();
            let p = world.resource::<Player>();
            seen.push((dones, p.driven.path.as_ref().map(|p| p.id)));
        }
        assert_eq!(seen, [(vec![], Some(7)), (vec![7], None)]);
    }

    /// A vehicle's path that ended while we watched it stays on its body marked `0x400`
    /// (`0x6eae70` for a unit we do not move), and taking it as the mover stops it there: removed
    /// from its body and its done sent (`0x6ee8e8` -> `0x6eaf36`).
    #[test]
    fn a_unit_taken_with_an_ended_path_owes_its_done_at_the_activation() {
        let (mut world, rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        let e = world.resource::<benilla_session::net::GuidIndex>().0[&VEHICLE];
        let mut ended = benilla_movement::spline::Path {
            id: 9,
            ..Default::default()
        };
        let mut block = benilla_movement::block::MoveBlock::default();
        ended.stop(&mut block);
        world.entity_mut(e).insert(crate::net::UnitBody {
            block,
            path: Some(ended),
            ..Default::default()
        });
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        let dones: Vec<u32> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::MoveSplineDone { spline_id, .. } => Some(spline_id),
                _ => None,
            })
            .collect();
        assert_eq!(dones, [9]);
        assert!(world.get::<crate::net::UnitBody>(e).unwrap().path.is_none());
    }

    /// What a unit's sends left on it is its own (`0x73f8bc`, `0x73fb3a`): a loss of control leaves
    /// ours, a vehicle starts fresh, and ours comes back with the reins.
    #[test]
    fn a_told_fall_is_its_own_units() {
        let (mut world, _rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        world.resource_mut::<Player>().told_falling = true;
        let mut told = Vec::new();
        for mover in [0, ME, VEHICLE, ME] {
            crate::units::vehicle::set_active_mover(&mut world, mover);
            told.push(world.resource::<Player>().told_falling);
        }
        assert_eq!(told, [true, true, false, true]);
    }

    /// A path that ended with no mover stays on its unit marked `0x400` (`0x6eaecb`) and is stopped
    /// and acked as that unit is the mover again (`0x6ee8e8`): ours as its control returns, a
    /// vehicle's as it is next taken, not under ours in between.
    #[test]
    fn a_path_ended_out_of_control_is_acked_as_its_unit_moves_again() {
        let dones = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
            rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::MoveSplineDone { spline_id, .. } => Some(spline_id),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let end = |world: &mut World, id: u32| {
            let mut p = world.resource_mut::<Player>();
            let p = &mut *p;
            let mut path = benilla_movement::spline::Path {
                id,
                flags: benilla_movement::spline::PARABOLIC,
                ..Default::default()
            };
            path.stop(&mut p.driven.block);
            p.driven.path = Some(path);
        };
        // A parabolic one's stop lands it again (`0x6eae9c`).
        let landed = |world: &World| {
            let &e = world
                .resource::<benilla_session::net::GuidIndex>()
                .0
                .get(&VEHICLE)?;
            world.get::<crate::net::MoveEventCue>(e)?.1.landed
        };
        let (mut world, rx) = fixture();
        control_update(&mut world, ME, false);
        end(&mut world, 7);
        assert!(dones(&rx).is_empty());
        control_update(&mut world, ME, true);
        assert_eq!(dones(&rx), [7]);

        hold(&mut world, VEHICLE, 0x9);
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        crate::units::vehicle::set_active_mover(&mut world, 0);
        end(&mut world, 9);
        crate::units::vehicle::set_active_mover(&mut world, ME);
        assert!(dones(&rx).is_empty());
        assert_eq!(landed(&world), None);
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        assert_eq!(dones(&rx), [9]);
        assert!(landed(&world).is_some_and(|l| l.loud));
    }

    /// The activation queues a fall at the last update's time when no path runs on the incoming
    /// mover (`0x6ee8fa`-`0x6ee910` -> `0x6eccf0`), and none under a live one (`0x6ee905`).
    #[test]
    fn the_activation_queues_a_fall_unless_a_path_runs() {
        use super::super::move_queue::MoveEvent;
        let mut seen = Vec::new();
        for live in [false, true] {
            let (mut world, _rx) = fixture();
            hold(&mut world, VEHICLE, 0x9);
            let e = world.resource::<benilla_session::net::GuidIndex>().0[&VEHICLE];
            world.entity_mut(e).insert(crate::net::UnitBody {
                path: live.then(|| benilla_movement::spline::Path {
                    id: 3,
                    ..Default::default()
                }),
                ..Default::default()
            });
            world.resource_mut::<Player>().driven.last_ms = Some(250);
            crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
            seen.push(world.resource::<Player>().driven.queue.timed());
        }
        assert_eq!(seen, [vec![(250, MoveEvent::FallTry)], vec![]]);
    }

    /// Bit 31 of the flag word, the relayed moves' chain seed, is cleared on the unit the setter
    /// hands over (`0x729092`) and on the one it activates (`0x6ee8f3`).
    #[test]
    fn the_setter_unseeds_both_movers_relay_chains() {
        let (mut world, _rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        let e = world.resource::<benilla_session::net::GuidIndex>().0[&VEHICLE];
        let seeded = || {
            let mut m = crate::net::RemoteMotion::for_test(0.0, 0.0);
            m.relay.schedule(0, 0.0, MoveFlags::empty(), true);
            m
        };
        world.entity_mut(e).insert(seeded());
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        let taken = world
            .get::<crate::net::RemoteMotion>(e)
            .unwrap()
            .relay
            .is_seeded();
        world.entity_mut(e).insert(seeded());
        crate::units::vehicle::set_active_mover(&mut world, ME);
        let left = world
            .get::<crate::net::RemoteMotion>(e)
            .unwrap()
            .relay
            .is_seeded();
        assert_eq!((taken, left), (false, false));
    }

    /// A unit other than our player takes our body's hold bit when it becomes the mover
    /// (`0x7291d4`-`0x7291e7`), and loses it when it hands over (`0x7290ba`): a second vehicle taken
    /// after the first let its hold go holds again while our body still does.
    #[test]
    fn a_unit_taken_holds_while_our_body_holds() {
        const OTHER: u64 = 0xF150_0000_0000_0107;
        let (mut world, _rx) = fixture();
        hold(&mut world, VEHICLE, 0x9);
        hold(&mut world, OTHER, 0x9);
        world.resource_mut::<Player>().driven.block.flags |= 0x200;
        crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
        let first = world.resource::<Player>().driven.block.flags & 0x200;
        world.resource_mut::<Player>().driven.block.flags &= !0x200;
        crate::units::vehicle::set_active_mover(&mut world, OTHER);
        let second = world.resource::<Player>().driven.block.flags & 0x200;
        assert_eq!((first, second), (0x200, 0x200));
    }

    /// Our body's own root refuses a monster move's path on it while a vehicle is the mover, as
    /// the path wrapper refuses one on any rooted unit (`0x6eb6a1`): nothing comes back with the
    /// reins, and the move's no-path leg faces the body as it says and puts it at the path's end
    /// (`0x73d199`: `0x6ee510` at `0x73d218`, `0x6f11b0` at `0x73d233`).
    #[test]
    fn our_bodys_root_refuses_a_path_off_the_mover() {
        fn bare(
            _: &benilla_movement::math::Bounds,
            _: &benilla_movement::math::Bounds,
            _: u32,
            _: &mut Vec<benilla_movement::math::Facet>,
            _: &mut Vec<u64>,
        ) -> bool {
            false
        }
        let mut seen = Vec::new();
        for rooted in [false, true] {
            let (mut world, _rx) = fixture();
            world.resource_mut::<Player>().modes.rooted = rooted;
            hold(&mut world, VEHICLE, 0x9);
            crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
            let mut p = world.resource_mut::<Player>();
            let build = |body: &mut crate::net::UnitBody| {
                crate::net::body_monster_move(
                    body,
                    [0.0; 3],
                    8,
                    false,
                    0,
                    10_000,
                    &[[10.0, 0.0, 0.0]],
                    benilla_protocol::MonsterMoveFacing::Angle(1.0),
                    None,
                    None,
                    1000,
                    |_| None,
                    &mut bare,
                );
            };
            let end = our_body_moved(&mut p, Default::default(), 1000, Some(build));
            seen.push((
                p.body_path.as_ref().map(|(p, _)| p.id),
                end.map(|b| (b.position.x, b.position.y, b.facing)),
            ));
        }
        assert_eq!(seen, [(Some(8), None), (None, Some((10.0, 0.0, 1.0)))]);
    }

    /// A monster move on our body while a vehicle is the mover is its own unit's (`0x73c8e0`): it
    /// flushes our body's queue at its head (`0x73c90b` -> `0x6ed7e0`), the server events owed
    /// from its own status, and replaces or ends our body's own path (`[movement+0xbc]`), so the
    /// reins bring back the newer path or none, never the one it replaced.
    #[test]
    fn a_move_on_our_body_off_the_mover_replaces_its_path_and_flushes_its_queue() {
        use super::super::move_queue::{MoveEvent, Queued};
        use super::super::movement_net::OwedAck;
        fn bare(
            _: &benilla_movement::math::Bounds,
            _: &benilla_movement::math::Bounds,
            _: u32,
            _: &mut Vec<benilla_movement::math::Facet>,
            _: &mut Vec<u64>,
        ) -> bool {
            false
        }
        let mut seen = Vec::new();
        for stop in [false, true] {
            let (mut world, _rx) = fixture();
            {
                let mut p = world.resource_mut::<Player>();
                p.server_riding = true;
                p.driven.last_ms = Some(1000);
                p.driven.path = Some(benilla_movement::spline::Path {
                    duration_ms: 10_000,
                    duration_mod: 1.0,
                    id: 7,
                    ..Default::default()
                });
                p.driven.queue.enqueue(Queued {
                    time: 10,
                    event: MoveEvent::Server(OwedAck::Mode {
                        msg: benilla_session::net::MoveModeMessage {
                            guid: ME,
                            counter: 5,
                            mode: MoveMode::Root,
                            apply: true,
                            arrival: 0,
                        },
                        flipped: move_flags::ROOT,
                        before: MoveFlags::empty(),
                        before2: 0,
                    }),
                });
            }
            hold(&mut world, VEHICLE, 0x9);
            crate::units::vehicle::set_active_mover(&mut world, VEHICLE);
            {
                let mut p = world.resource_mut::<Player>();
                let build = |body: &mut crate::net::UnitBody| {
                    crate::net::body_monster_move(
                        body,
                        [0.0; 3],
                        8,
                        stop,
                        0,
                        10_000,
                        &[[10.0, 0.0, 0.0]],
                        benilla_protocol::MonsterMoveFacing::None,
                        None,
                        None,
                        1000,
                        |_| None,
                        &mut bare,
                    );
                };
                our_body_moved(&mut p, Default::default(), 1000, Some(build));
            }
            let flushed = {
                let p = world.resource::<Player>();
                (p.body_owed.len(), p.body_queue.is_empty())
            };
            crate::units::vehicle::set_active_mover(&mut world, ME);
            let p = world.resource::<Player>();
            seen.push((
                flushed,
                p.driven.path.as_ref().map(|p| p.id),
                p.server_riding,
            ));
        }
        assert_eq!(seen, [((1, true), Some(8), true), ((1, true), None, false)]);
    }

    /// A unit not in view has its update deferred (`0x72d11b`), one slot whose grant for another
    /// unit a revoke does not displace (`0x716087`-`0x716092`), and its create replays it
    /// (`0x7401e6`).
    #[test]
    fn an_update_for_a_unit_not_in_view_waits_for_its_create() {
        let (mut world, _rx) = fixture();
        control_update(&mut world, VEHICLE, true);
        control_update(&mut world, CREATURE, false);
        assert_eq!(world.resource::<DeferredControl>().0, Some((VEHICLE, true)));
        control_update(&mut world, CREATURE, true);
        assert_eq!(
            world.resource::<DeferredControl>().0,
            Some((CREATURE, true))
        );
        control_update(&mut world, VEHICLE, true);
        hold(&mut world, CREATURE, 0x9);
        replay_deferred_control(&mut world, CREATURE);
        assert!(!in_local_control(&world, CREATURE), "not its slot");
        hold(&mut world, VEHICLE, 0x9);
        replay_deferred_control(&mut world, VEHICLE);
        assert!(in_local_control(&world, VEHICLE));
        assert_eq!(world.resource::<DeferredControl>().0, None);
        assert_eq!(global(&world), ME);
    }

    /// A session's start empties the slot with the mover (`0x742b85`, `0x742b1e`): a grant held
    /// for a vehicle out of view in the last session is not replayed at its create in the next.
    #[test]
    fn a_session_start_drops_an_update_held_for_a_unit_not_in_view() {
        let (mut world, _rx) = fixture();
        control_update(&mut world, VEHICLE, true);
        assert_eq!(world.resource::<DeferredControl>().0, Some((VEHICLE, true)));
        crate::units::vehicle::init_unit_system(&mut world);
        assert_eq!(world.resource::<DeferredControl>().0, None);
        assert_eq!(global(&world), 0);
        hold(&mut world, VEHICLE, 0x9);
        replay_deferred_control(&mut world, VEHICLE);
        assert!(!in_local_control(&world, VEHICLE), "no stale grant");
    }
}

#[cfg(test)]
mod teleport_tests {
    use super::*;

    /// Hearthing off a zeppelin or a lift is a same-map teleport.
    #[test]
    fn a_near_teleport_leaves_the_transport() {
        let mut player = Player {
            active: true,
            ride: Some(super::super::state::PlayerRide {
                entity: Entity::PLACEHOLDER,
                guid: 0x1F,
                local_pos: Vec3::new(1.0, 0.0, 2.0),
                boat_yaw: 0.5,
            }),
            ..Default::default()
        };
        let mut cam_yaw = 0.0;
        let t = TeleportMessage {
            guid: 0x45,
            counter: 1,
            position: [-8_913.0, -136.0, 81.0],
            orientation: 1.25,
            transport: None,
            arrival: 0,
        };
        snap_near_teleport(&mut player, &mut cam_yaw, &t, 10.0);
        assert!(player.ride.is_none(), "the snap deboards");
        assert_eq!(player.pos, wow_to_bevy(t.position));
        assert_eq!((player.face_yaw, cam_yaw), (1.25, 1.25));
        assert!(player.settling && player.ride_abort && player.world_stale);
    }

    /// A transport's same-map jump keeps its rider: the deck-local pose composes through the deck,
    /// with no settle hold and the ride kept.
    /// A login aboard starts on the create's deck at its deck-local pose (`0x6f1520`), composed
    /// through the deck's pose, not in the world waiting for its floor.
    #[test]
    fn a_create_on_a_deck_seats_us_aboard() {
        let mut player = Player::default();
        let boat = Transform::from_translation(Vec3::new(10.0, 5.0, -3.0))
            .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        let deck = Entity::from_raw_u32(7).expect("a valid index");
        let t = benilla_protocol::TransportPose {
            guid: 0xf120_0000_0000_0007,
            pos: benilla_protocol::wire::Vector3d {
                x: 2.0,
                y: 0.0,
                z: 1.5,
            },
            orientation: 0.0,
            seat: -1,
            time: Default::default(),
        };
        board_at(&mut player, &boat, deck, t.guid, t);
        let ride = player.ride.as_ref().expect("aboard");
        assert_eq!((ride.entity, ride.guid), (deck, t.guid));
        assert_eq!(ride.local_pos, wow_to_bevy([2.0, 0.0, 1.5]));
        let want = boat.translation + boat.rotation * wow_to_bevy([2.0, 0.0, 1.5]);
        assert!(player.pos.distance(want) < 1e-5, "{:?}", player.pos);
        assert!((ride.boat_yaw - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }

    /// The create's deck seats us only on an object flagged a transport (`0x74b3f0` at
    /// `0x9872e3`, the flag read `0x712f20`); an unflagged one leaves the world pose.
    #[test]
    fn a_create_seats_us_only_on_a_flagged_transport() {
        use bevy::ecs::system::RunSystemOnce;
        const DECK: u64 = 0x1fc0_0000_0000_0007;
        for (flags, aboard) in [(0x8, true), (0x0, false)] {
            let mut world = World::new();
            world.spawn((
                benilla_session::net::Guid(DECK),
                Transform::from_xyz(10.0, 5.0, -3.0),
                super::super::go_store(flags),
            ));
            world.insert_resource(Player::default());
            let t = benilla_protocol::TransportPose {
                guid: DECK,
                pos: benilla_protocol::wire::Vector3d {
                    x: 2.0,
                    y: 0.0,
                    z: 1.5,
                },
                orientation: 0.0,
                seat: -1,
                time: Default::default(),
            };
            world
                .run_system_once(
                    move |mut p: ResMut<Player>, q: super::super::TransportQuery| {
                        seat_on_create_deck(&mut p, &q, t);
                    },
                )
                .unwrap();
            assert_eq!(
                world.resource::<Player>().ride.is_some(),
                aboard,
                "flags {flags:#x}"
            );
        }
    }

    #[test]
    fn a_teleport_naming_our_deck_keeps_us_aboard() {
        let mut player = Player {
            active: true,
            ride: Some(super::super::state::PlayerRide {
                entity: Entity::PLACEHOLDER,
                guid: 0x1F,
                local_pos: Vec3::ZERO,
                boat_yaw: 0.0,
            }),
            ..Default::default()
        };
        let mut cam_yaw = 0.0;
        let boat = Transform::from_translation(Vec3::new(100.0, 50.0, -20.0))
            .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        let local = [3.0, -2.0, -16.5];
        reseat_on_deck(&mut player, &mut cam_yaw, &boat, local, 0.25);
        let ride = player.ride.as_ref().expect("still aboard");
        assert_eq!(ride.local_pos, wow_to_bevy(local));
        let want = boat.translation + boat.rotation * wow_to_bevy(local);
        assert!(
            player.pos.distance(want) < 1.0e-4,
            "{:?} vs {want:?}",
            player.pos
        );
        assert!((player.face_yaw - (0.25 + std::f32::consts::FRAC_PI_2)).abs() < 1.0e-5);
        assert!(
            !player.settling && !player.ride_abort,
            "no settle hold, no ride abort"
        );
    }
}

/// The hand-over to a possessed unit: its acked modes and forced speeds wait until we drive it,
/// then apply and ack under its guid with its pose, over the root it took while observed.
#[cfg(test)]
mod handover_tests {
    use super::*;
    use crate::net::UnitMoveModes;
    use crate::units::creature_anim::move_flags;
    use benilla_protocol::SpeedKind;
    use benilla_session::net::{Embodied, Guid};
    use benilla_session::net::{GuidIndex, MoveKind};
    use crossbeam_channel::Receiver;

    const ME: u64 = 0x45;
    const EYE: u64 = 0xF130_006F_5F29_221A;

    #[derive(Resource, Default)]
    struct Returned(Vec<movement_net::OwedAck>);

    /// The camera the steps share, so a yaw carried on one frame is seen on the next.
    #[derive(Resource)]
    struct TestCam(FlyCam);

    impl Default for TestCam {
        fn default() -> Self {
            Self(FlyCam {
                yaw: 0.0,
                pitch: 0.0,
                speed: 0.0,
            })
        }
    }

    #[allow(clippy::type_complexity)]
    fn step(
        time: Res<Time>,
        mut commands: Commands,
        mut player: ResMut<Player>,
        net: Res<NetCommands>,
        mut r: (
            MessageReader<TeleportMessage>,
            MessageReader<WorldportMessage>,
            MessageReader<SpeedChangeMessage>,
            MessageReader<MoveModeMessage>,
            MessageReader<KnockBackMessage>,
            MessageReader<SelfMoveMessage>,
            MessageReader<SelfCreateMover>,
        ),
        transports: crate::player::TransportQuery,
        index: Res<GuidIndex>,
        body: Query<
            (
                &Transform,
                &Guid,
                Option<&UnitMoveModes>,
                Option<&crate::units::vehicle::MoveFlags2>,
            ),
            With<Embodied>,
        >,
        own: Query<
            (
                &Transform,
                &Guid,
                Option<&crate::game_world::transport::TransportRider>,
                Option<&crate::units::vehicle::Passenger>,
            ),
            Without<Embodied>,
        >,
        mut out: ResMut<Returned>,
        mut cam: ResMut<TestCam>,
    ) {
        let cam = &mut cam.0;
        let driven = body.single().ok();
        let own_body = own
            .iter()
            .find(|(_, g, ..)| g.0 == ME)
            .map(|(t, _, rider, seat)| OwnBody::of(t, rider, seat));
        // The frame's packets in their handlers' step, then the movement idle's take-over.
        receive_messages(
            &time,
            time.elapsed().as_millis() as u32,
            &mut commands,
            &mut player,
            cam,
            (&mut r.0, &mut r.2, &mut r.3, &mut r.4),
            &transports,
            &|g| index.0.contains_key(&g),
            Some(ME),
            driven.map(|(_, g, ..)| g.0),
            own_body.is_some(),
        );
        let mut acks = apply_server_moves(
            &time,
            time.elapsed().as_millis() as u32,
            &mut commands,
            &mut player,
            cam,
            &net,
            &mut r.1,
            &mut r.5,
            &mut r.6,
            Some(ME),
            &transports,
            &|g| index.0.contains_key(&g),
            driven.map(|(t, ..)| (t.translation, t.rotation.to_euler(EulerRot::YXZ).0)),
            driven.map(|(_, g, m, m2)| {
                (
                    g.0,
                    m.map_or(MoveFlags::empty(), |m| m.0),
                    m2.map_or(0, |m| m.0),
                )
            }),
            own_body,
        );
        // What the driven mover's queue holds of the server's, with what the take-over released.
        acks.extend(player.driven.queue.take_server(|_| true));
        acks.sort_by_key(movement_net::OwedAck::arrival);
        // The mode acks as the stream sends them, from this frame's status: here the parked one.
        let modes: Vec<_> = acks
            .iter()
            .filter(|a| matches!(a, movement_net::OwedAck::Mode { .. }))
            .copied()
            .collect();
        movement_net::ack_undriven(&net.0, &mut *player, &modes);
        out.0 = acks;
    }

    /// A teleport ends the auto-move, the near and the far alike (`0x72d2d0`, `0x72aec0(1, 0)`).
    #[test]
    fn a_teleport_owes_the_auto_move_its_end() {
        let (mut app, ..) = harness();
        assert!(!app.world().resource::<Player>().teleported);
        app.world_mut().write_message(TeleportMessage {
            guid: ME,
            counter: 1,
            position: [1.0, 2.0, 3.0],
            orientation: 0.0,
            transport: None,
            arrival: 0,
        });
        app.update();
        assert!(app.world().resource::<Player>().teleported);
    }

    /// A teleport onto a transport not in view lands when the transport comes into view, as its
    /// event waits in the executor until then (`0x71c600` at `0x6ef8cc`); its ack waits with it.
    #[test]
    fn a_teleport_onto_a_transport_not_in_view_lands_once_it_is() {
        const BOAT: u64 = 0x1FC0_0000_0000_0009;
        let (mut app, ..) = harness();
        app.world_mut().resource_mut::<Player>().active = true;
        let before = app.world().resource::<Player>().pos;
        let t = TeleportMessage {
            guid: ME,
            counter: 4,
            position: [50.0, 60.0, 70.0],
            orientation: 0.0,
            transport: Some((BOAT, [1.0, 2.0, 3.0], 0.5)),
            arrival: 0,
        };
        app.world_mut().write_message(t);
        app.update();
        {
            let p = app.world().resource::<Player>();
            assert_eq!(p.teleport_wait, Some(t), "it waits");
            assert_eq!(p.pos, before, "no snap");
            assert!(p.ride.is_none());
        }
        let boat = app
            .world_mut()
            .spawn((
                Guid(BOAT),
                Transform::from_xyz(100.0, 0.0, 100.0),
                crate::game_world::transport::Transport::parked(),
                super::super::go_store(0x8),
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(BOAT, boat);
        app.update();
        let p = app.world().resource::<Player>();
        assert_eq!(p.teleport_wait, None);
        let ride = p.ride.as_ref().expect("boarded");
        assert_eq!((ride.guid, ride.entity), (BOAT, boat));
        assert_eq!(ride.local_pos, wow_to_bevy([1.0, 2.0, 3.0]));
    }

    /// A teleport whose tail names a game object, in view with no arm, clock or template: the
    /// board takes it when its `GAMEOBJECT_FLAGS` carries `0x8` (`0x74b3f0` at `0x6ec43d`, the
    /// flag read `0x712f20`), and refuses it at `0x6ec447` when not, so the snap is the world pose.
    #[test]
    fn a_teleport_boards_the_object_its_flags_name_a_transport() {
        const BOAT: u64 = 0x1FC0_0000_0000_000A;
        for (flags, boards) in [(0x8 | 0x20, true), (0x20, false)] {
            let (mut app, ..) = harness();
            app.world_mut().resource_mut::<Player>().active = true;
            let boat = app
                .world_mut()
                .spawn((
                    Guid(BOAT),
                    Transform::from_xyz(100.0, 0.0, 100.0),
                    super::super::go_store(flags),
                ))
                .id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(BOAT, boat);
            let t = TeleportMessage {
                guid: ME,
                counter: 6,
                position: [50.0, 60.0, 70.0],
                orientation: 0.0,
                transport: Some((BOAT, [1.0, 2.0, 3.0], 0.5)),
                arrival: 0,
            };
            app.world_mut().write_message(t);
            app.update();
            app.update();
            let p = app.world().resource::<Player>();
            assert_eq!(p.teleport_wait, None, "in view: no wait");
            if boards {
                let ride = p.ride.as_ref().expect("boarded, and kept by the carry");
                assert_eq!((ride.guid, ride.entity), (BOAT, boat));
                assert_eq!(
                    p.pos,
                    Vec3::new(100.0, 0.0, 100.0) + wow_to_bevy([1.0, 2.0, 3.0]),
                    "aboard at the deck-local pose, not the world one"
                );
            } else {
                assert!(p.ride.is_none(), "an unflagged object is refused");
                assert_eq!(p.pos, wow_to_bevy([50.0, 60.0, 70.0]), "the world pose");
            }
        }
    }

    /// An armed type-15 boat the server does not flag a transport is refused by the board
    /// (`0x6ec447`): the arm is benilla's tick, not the flag `0x712f20` reads.
    #[test]
    fn a_teleport_refuses_an_armed_boat_without_the_flag() {
        const BOAT: u64 = 0x1FC0_0000_0000_000B;
        let (mut app, ..) = harness();
        app.world_mut().resource_mut::<Player>().active = true;
        let boat = app
            .world_mut()
            .spawn((
                Guid(BOAT),
                Transform::from_xyz(100.0, 0.0, 100.0),
                crate::game_world::transport::Transport::parked(),
                super::super::go_store(0),
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(BOAT, boat);
        app.world_mut().write_message(TeleportMessage {
            guid: ME,
            counter: 7,
            position: [50.0, 60.0, 70.0],
            orientation: 0.0,
            transport: Some((BOAT, [1.0, 2.0, 3.0], 0.5)),
            arrival: 0,
        });
        app.update();
        let p = app.world().resource::<Player>();
        assert!(p.ride.is_none());
        assert_eq!(p.pos, wow_to_bevy([50.0, 60.0, 70.0]));
    }

    /// A seated passenger's near teleport names its vehicle in the tail: any object in view ends
    /// the wait (`0x4d4db0` with mask 1, `0x71c61b`), so it snaps at its handler with no transport
    /// of ours for the guid.
    #[test]
    fn a_teleport_naming_a_unit_in_view_snaps_at_once() {
        const VEHICLE: u64 = 0xF150_0081_2609_08CA;
        let (mut app, ..) = harness();
        app.world_mut().resource_mut::<Player>().active = true;
        let e = app.world_mut().spawn(Guid(VEHICLE)).id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(VEHICLE, e);
        let t = TeleportMessage {
            guid: ME,
            counter: 5,
            position: [50.0, 60.0, 70.0],
            orientation: 0.0,
            transport: Some((VEHICLE, [0.0, 0.0, 1.0], 0.0)),
            arrival: 0,
        };
        app.world_mut().write_message(t);
        app.update();
        let p = app.world().resource::<Player>();
        assert_eq!(p.teleport_wait, None, "no wait");
        assert!(p.teleported);
        assert_eq!(p.pos, wow_to_bevy([50.0, 60.0, 70.0]));
    }

    /// A grant the mover setter takes (`0x729010`), ahead of the frame: our player handed over
    /// when it was the mover (`0x7290fd`), then the store and its claim (`0x72910a`, `0x729157`).
    fn control(world: &mut World, mover: u64, allow_move: bool) {
        assert!(allow_move, "the setter stores a unit in control");
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        if mover != ME && world.resource::<Player>().foreign_mover.is_none() {
            mover_outgoing(world, ME);
        }
        mover_stored(world, mover);
    }

    fn harness() -> (App, Entity, Entity, Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(NetCommands(tx))
            .init_resource::<Player>()
            .init_resource::<Returned>()
            .init_resource::<TestCam>()
            .init_resource::<GuidIndex>()
            .add_message::<TeleportMessage>()
            .add_message::<WorldportMessage>()
            .add_message::<SpeedChangeMessage>()
            .add_message::<MoveModeMessage>()
            .add_message::<KnockBackMessage>()
            .add_message::<SelfMoveMessage>()
            .add_message::<SelfCreateMover>()
            .add_systems(Update, step);
        let me = app
            .world_mut()
            .spawn((Guid(ME), Transform::from_xyz(1.0, 2.0, 3.0), Embodied))
            .id();
        // Rooted by `SMSG_SPLINE_MOVE_ROOT` while we only watched it.
        let eye = app
            .world_mut()
            .spawn((
                Guid(EYE),
                Transform::from_xyz(10.0, 503.8, 20.0),
                UnitMoveModes(move_flags::ROOT),
            ))
            .id();
        app.update(); // our own body taken at login
        rx.try_iter().count();
        (app, me, eye, rx)
    }

    fn root(apply: bool) -> MoveModeMessage {
        MoveModeMessage {
            guid: EYE,
            counter: 7,
            mode: MoveMode::Root,
            apply,
            arrival: 0,
        }
    }

    fn mode_acks(rx: &Receiver<ClientCommand>) -> Vec<(u64, MoveMode, bool, MoveFlags, [f32; 3])> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::MoveModeAck {
                    guid,
                    mode,
                    apply,
                    flags,
                    pos,
                    ..
                } => Some((guid, mode, apply, flags, pos)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_possessed_unit_s_grants_wait_for_its_body_then_ack_under_its_guid_and_pose() {
        let (mut app, me, eye, rx) = harness();
        let w = app.world_mut();
        control(w, EYE, true);
        w.write_message(root(false));
        w.write_message(SpeedChangeMessage {
            guid: EYE,
            kind: SpeedKind::Flight,
            counter: 3,
            speed: 7.5,
            arrival: 0,
        });
        app.update();
        assert!(
            mode_acks(&rx).is_empty(),
            "the grant frame still drives our own body: an ack now would put our pose on the eye"
        );
        assert!(app.world().resource::<Returned>().0.is_empty());

        // `maintain_embodiment` moves the body over and asks for a re-seat.
        app.world_mut().entity_mut(me).remove::<Embodied>();
        app.world_mut().entity_mut(eye).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();

        let acks = mode_acks(&rx);
        let eye_pos = bevy_to_wow(Vec3::new(10.0, 503.8, 20.0));
        assert_eq!(acks.len(), 1);
        let (guid, mode, apply, flags, pos) = acks[0];
        assert_eq!((guid, mode, apply), (EYE, MoveMode::Root, false));
        assert_eq!(pos, eye_pos, "the eye's own pose");
        assert!(
            !flags.intersects(move_flags::ROOT),
            "the unroot rebuilds the word"
        );
        let speeds: Vec<_> = app
            .world()
            .resource::<Returned>()
            .0
            .iter()
            .filter_map(|a| match a {
                movement_net::OwedAck::Speed(s) => Some(s.guid),
                _ => None,
            })
            .collect();
        assert_eq!(
            speeds,
            [EYE],
            "the eye's forced speed goes to the stream's ack"
        );
    }

    /// The update runs every unit's own queue (`0x6f13e0`): a change on a unit nobody here moves is
    /// acked under its guid from its own status, each from the state it left, and one on a path
    /// keeps it (`0x6f1421`).
    #[test]
    fn a_unit_not_the_mover_acks_its_own_changes_off_a_path() {
        let (mut app, _, eye, rx) = harness();
        let w = app.world_mut();
        w.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        w.resource_mut::<GuidIndex>().0.insert(EYE, eye);
        w.entity_mut(eye).insert(crate::net::Spline {
            points: vec![[0.0; 3], [1.0, 0.0, 0.0]],
            start: std::time::Instant::now(),
            duration: std::time::Duration::from_secs(1),
            id: 1,
            grounded: true,
            deck: None,
            arc: None,
            facing_fixed: false,
            fall_from: None,
            catmull_rom: false,
            end_facing: benilla_protocol::MonsterMoveFacing::None,
            cycle: None,
            backward: false,
        });
        // The handler's own write to the word, then the two events it queued.
        w.entity_mut(eye).insert(UnitMoveModes(MoveFlags::empty()));
        w.write_message(MoveModeMessage {
            counter: 7,
            arrival: 1,
            ..root(true)
        });
        w.write_message(MoveModeMessage {
            counter: 8,
            arrival: 2,
            ..root(false)
        });
        app.update();
        other_units_update(app.world_mut());
        assert!(mode_acks(&rx).is_empty(), "its path keeps its queue whole");

        app.world_mut()
            .entity_mut(eye)
            .remove::<crate::net::Spline>();
        app.update();
        other_units_update(app.world_mut());
        let at = bevy_to_wow(Vec3::new(10.0, 503.8, 20.0));
        let acks = mode_acks(&rx);
        assert_eq!(
            acks,
            [
                (EYE, MoveMode::Root, true, move_flags::ROOT, at),
                (EYE, MoveMode::Root, false, MoveFlags::empty(), at),
            ]
        );
        let cue = app.world().get::<crate::net::MoveEventCue>(eye);
        assert!(cue.is_some_and(|c| c.0 != 0), "the root re-picks its base");
        app.update();
        other_units_update(app.world_mut());
        assert!(mode_acks(&rx).is_empty(), "each once");
    }

    /// A worldport while we drive another unit gives our next create back the mover: the unit we
    /// drove dies with its block (`0x6f0c30` at `0x403b87`, its disable zeroing the mover at
    /// `0x7351c8`), so a change naming our body after the port is ours, acked from our own state
    /// (`0x732450` finds our unit, `0x717c50` stored it the mover).
    #[test]
    fn a_worldport_off_a_driven_unit_makes_our_body_the_mover_again() {
        let (mut app, me, eye, rx) = harness();
        control(app.world_mut(), EYE, true);
        app.world_mut().entity_mut(me).remove::<Embodied>();
        app.world_mut().entity_mut(eye).insert(Embodied);
        app.update();
        assert_eq!(app.world().resource::<Player>().foreign_mover, Some(EYE));
        movement_destroyed(app.world_mut());
        app.world_mut().despawn(eye);
        app.world_mut().entity_mut(me).insert(Embodied);
        {
            let p = app.world().resource::<Player>();
            assert_eq!(p.foreign_mover, None);
            assert!(p.own_modes.is_none() && p.own_flying.is_none());
        }
        rx.try_iter().count();
        app.world_mut().write_message(MoveModeMessage {
            guid: ME,
            counter: 6,
            mode: MoveMode::CanFly,
            apply: false,
            arrival: 0,
        });
        app.update();
        let acks: Vec<_> = mode_acks(&rx).iter().map(|a| (a.0, a.1, a.2)).collect();
        assert_eq!(acks, [(ME, MoveMode::CanFly, false)]);
    }

    /// The mover's flush halts the unit it leaves: a turn's or a strafe's stop re-picks its base
    /// (`0x6e99c4`, `0x6e9a3a`), a forward run's none (`0x6e9a43`), and never the unit taken. The
    /// pick finds the run still set, and a pending root none of them (`0x9884b8`).
    #[test]
    fn a_hand_over_re_picks_the_unit_left_for_its_turn_or_strafe_alone() {
        use benilla_movement::flags as mf;
        let run = Some((move_flags::FORWARD, 7.0));
        for (flags, want, walk) in [
            (0, false, None),
            (mf::FORWARD, false, None),
            (mf::FORWARD | mf::LEFT, true, run),
            (mf::FORWARD | mf::STRAFE_LEFT, true, run),
            (mf::STRAFE_RIGHT, true, None),
            (mf::LEFT, true, None),
            (0x10_0000 | mf::LEFT, false, None),
        ] {
            let (mut app, me, eye, _rx) = harness();
            let world = app.world_mut();
            {
                let b = &mut world.resource_mut::<Player>().driven.block;
                (b.flags, b.run_speed) = (flags, 7.0);
            }
            control(world, EYE, true);
            let found = world.get::<crate::net::MoveEventCue>(me);
            assert_eq!(found.and_then(|c| c.1.walk), walk, "{flags:#x}");
            let cue = |e| {
                world
                    .get::<crate::net::MoveEventCue>(e)
                    .is_some_and(|c| c.0 != 0)
            };
            assert_eq!(cue(me), want, "{flags:#x}");
            assert!(!cue(eye), "{flags:#x}: the unit taken");
            assert!(!world.resource::<Player>().driven.repick.due(), "spent");
        }
    }

    /// A unit we watched is taken with the word its relays left (`0x729010` leaves it): what it may
    /// do and its flight stay, its direction does not.
    #[test]
    fn a_watched_unit_taken_over_keeps_the_modes_its_relays_left() {
        let (mut app, me, eye, _rx) = harness();
        let world = app.world_mut();
        world.resource_mut::<GuidIndex>().0.insert(EYE, eye);
        let mut m = crate::net::RemoteMotion::for_test(0.0, 0.0);
        m.flags = move_flags::WATERWALKING
            | move_flags::HOVER
            | move_flags::CAN_FLY
            | move_flags::FLYING
            | move_flags::FORWARD;
        world
            .entity_mut(eye)
            .insert((m, UnitMoveModes(MoveFlags::empty())));
        control(world, EYE, true);
        app.update();
        // The hand-over drops the relay state, and the re-seat reads the modes again.
        app.world_mut().entity_mut(me).remove::<Embodied>();
        app.world_mut()
            .entity_mut(eye)
            .insert(Embodied)
            .remove::<crate::net::RemoteMotion>();
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        let player = app.world().resource::<Player>();
        assert!(player.foreign_mover.is_some());
        let m = player.modes;
        assert!(m.water_walking && m.hover && m.can_fly && player.flying);
        assert!(!m.rooted && !m.levitating && !m.feather_fall);
        assert!(!player.move_flags.intersects(move_flags::FORWARD));
    }

    /// The unit taken is halted too (`0x6ed871`): its relayed turn's stop re-picks it.
    #[test]
    fn an_activation_re_picks_the_unit_taken_for_its_own_turn() {
        let (fwd, left) = (move_flags::FORWARD, move_flags::LEFT);
        for (flags, want, walk) in [
            (fwd, false, None),
            (left, true, None),
            (fwd | left, true, Some((fwd, 7.0))),
        ] {
            let (mut app, _, eye, _rx) = harness();
            let world = app.world_mut();
            world.resource_mut::<GuidIndex>().0.insert(EYE, eye);
            let mut m = crate::net::RemoteMotion::for_test(0.0, 0.0);
            (m.flags, m.base_speed) = (flags, Some(7.0));
            world.entity_mut(eye).insert(m);
            control(world, EYE, true);
            mover_activated(world, EYE);
            let cue = world.get::<crate::net::MoveEventCue>(eye).unwrap();
            assert_eq!((cue.0 != 0, cue.1.walk), (want, walk), "{flags:?}");
        }
    }

    /// Our own body's queue while another unit is the mover re-picks our body as its events do
    /// (`0x6ef860` -> `0x73ed10`).
    #[test]
    fn our_undriven_bodys_queue_re_picks_as_its_events_do() {
        use super::super::move_queue::{MoveEvent as E, Queued};
        for (event, want) in [
            (E::Stop, true),
            (E::RunMode { run: false }, false),
            (E::Facing(1.0), false),
        ] {
            let mut p = Player {
                foreign_mover: Some(EYE),
                ..Default::default()
            };
            p.body_queue.enqueue(Queued { time: 100, event });
            run_body_queue(&mut p, 100, false, &|_| false);
            assert_eq!(p.body_repick.due(), want, "{event:?}");
        }
    }

    /// Our own body's path run out off the mover has told its landing or event at its walk's end, so
    /// its queue tells its own events alone, once each.
    #[test]
    fn our_undriven_bodys_queue_tells_no_path_end_again() {
        use super::super::move_queue::{MoveEvent, Queued};
        use benilla_movement::spline::{FALLS, PARABOLIC};
        for flags in [0, FALLS, PARABOLIC] {
            let block = benilla_movement::block::MoveBlock {
                flags: benilla_movement::flags::FORWARD,
                ..Default::default()
            };
            let path = benilla_movement::spline::Path {
                flags,
                duration_ms: 500,
                duration_mod: 1.0,
                ..Default::default()
            };
            let mut p = Player {
                foreign_mover: Some(EYE),
                body_path: Some((path, block)),
                ..Default::default()
            };
            let event_of = MoveEvent::Facing(1.0);
            p.body_queue.enqueue(Queued {
                time: 1000,
                event: event_of,
            });
            run_body_queue(&mut p, 1000, false, &|_| false);
            assert!(p.body_ended.is_some(), "{flags:#x}: stopped");
            assert_eq!(p.body_repick.take(), None, "{flags:#x}");
        }
    }

    /// A worldport's fall waits for our create, which the server sends once it has our ack: until
    /// then 12340 has no body to drop (`0x4d6750` at `0x403ba7`, the ack at `0x403cd0`). A login's
    /// create comes under the hold, whose release starts the fall.
    #[test]
    fn the_fall_after_a_map_change_outlives_our_create() {
        let falling = |app: &App| {
            let p = app.world().resource::<Player>();
            p.driven.block.flags & benilla_movement::flags::FALLING != 0
        };
        let port = |needs_ack| WorldportMessage {
            map_id: 571,
            position: [10.0, 20.0, 30.0],
            orientation: 0.0,
            needs_ack,
            transport_entry: None,
        };
        let create = SelfCreateMover {
            transport: None,
            flags: MoveFlags::empty(),
            flags2: 0,
            pitch: 0.0,
        };

        let (mut app, ..) = harness();
        app.world_mut().resource_mut::<Player>().active = true;
        app.world_mut().write_message(port(true));
        app.update();
        {
            let mut p = app.world_mut().resource_mut::<Player>();
            assert!(p.settling && p.owes_worldport_ack);
            // The release, then the ack it sends.
            p.end_settle(true, 1.0);
            p.owes_worldport_ack = false;
        }
        assert!(!falling(&app), "no fall ahead of our create");
        app.world_mut().write_message(create);
        app.update();
        assert!(falling(&app), "our create starts it");

        let (mut app, ..) = harness();
        app.world_mut().resource_mut::<Player>().active = true;
        app.world_mut().write_message(port(false));
        app.world_mut().write_message(create);
        app.update();
        assert!(!falling(&app), "held while the world loads");
        app.world_mut()
            .resource_mut::<Player>()
            .end_settle(true, 1.0);
        assert!(falling(&app), "the release starts it");
    }

    /// A map change aboard a transport acks at once and has no hold, but its fall and the first
    /// heartbeat's 500 ms wait for our create all the same (`0x403ba7`, `0x6f05e6`, `0x6f0629`).
    #[test]
    fn a_map_change_aboard_falls_at_our_create() {
        const SHIP: u64 = 0x1FC0_0000_0000_0006;
        let (mut app, _, _, rx) = harness();
        let entity = app
            .world_mut()
            .spawn((
                Guid(SHIP),
                Transform::from_xyz(5.0, 6.0, 7.0),
                crate::player::go_store(0x8),
            ))
            .id();
        {
            let mut p = app.world_mut().resource_mut::<Player>();
            p.settling = false;
            p.driven.deadline = 7;
            p.ride = Some(crate::player::state::PlayerRide {
                entity,
                guid: SHIP,
                local_pos: Vec3::ZERO,
                boat_yaw: 0.0,
            });
        }
        let state = |app: &App| {
            let p = app.world().resource::<Player>();
            let falls = p.driven.block.flags & benilla_movement::flags::FALLING != 0;
            (falls, p.driven.deadline)
        };
        app.world_mut().write_message(WorldportMessage {
            map_id: 1,
            position: [0.0, 0.0, -16.5],
            orientation: 0.0,
            needs_ack: true,
            transport_entry: Some(164_871),
        });
        app.update();
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::WorldportAck)));
        // The controller's step for the pose the worldport wrote.
        let mut p = app.world_mut().resource_mut::<Player>();
        assert!(p.ride.is_some() && !p.settling);
        p.teleport_fall(9000);
        assert_eq!(state(&app), (false, 7), "no fall ahead of our create");

        app.world_mut().write_message(SelfCreateMover {
            transport: None,
            flags: MoveFlags::empty(),
            flags2: 0,
            pitch: 0.0,
        });
        app.update();
        let now = app.world().resource::<Time>().elapsed().as_millis() as u32;
        assert_eq!(state(&app), (true, now + 500), "our create starts it");

        // From the create on a teleport has a body to drop.
        let mut p = app.world_mut().resource_mut::<Player>();
        p.driven.block.stop_falling();
        p.teleport_fall(9000);
        assert_eq!(state(&app), (true, 9500), "a later teleport falls at once");
    }

    /// Our create ends the wait of a map change whichever unit is the mover by then: a control
    /// update behind it in the poll takes another at once (`dispatch_queued`), while the create is
    /// read in the frame. Only its mover state is not forced on that unit.
    #[test]
    fn our_create_ends_the_wait_under_another_mover() {
        let (mut app, ..) = harness();
        app.world_mut().write_message(WorldportMessage {
            map_id: 571,
            position: [10.0, 20.0, 30.0],
            orientation: 0.0,
            needs_ack: true,
            transport_entry: None,
        });
        app.update();
        assert!(app.world().resource::<Player>().awaits_create);
        app.world_mut().write_message(SelfCreateMover {
            transport: None,
            flags: move_flags::SWIMMING,
            flags2: 0,
            pitch: 0.0,
        });
        control(app.world_mut(), EYE, true);
        app.update();
        let p = app.world().resource::<Player>();
        assert_eq!(p.foreign_mover, Some(EYE));
        assert!(!p.awaits_create, "our body is there again");
        assert!(!p.swimming, "the unit we drive takes none of its state");
    }

    /// The poll runs a map change behind its batch (`0x6334f0`), so our create in the same frame is
    /// the old world's, destroyed by the change (`0x403ba7`): it ends no wait. A login's worldport
    /// destroys no body of ours, and its create in the same frame is the one to take.
    #[test]
    fn a_create_beside_a_map_change_is_the_old_world_s() {
        let port = |needs_ack| WorldportMessage {
            map_id: 571,
            position: [10.0, 20.0, 30.0],
            orientation: 0.0,
            needs_ack,
            transport_entry: None,
        };
        let create = SelfCreateMover {
            transport: None,
            flags: move_flags::SWIMMING,
            flags2: 0,
            pitch: 0.0,
        };
        for needs_ack in [true, false] {
            let (mut app, ..) = harness();
            app.world_mut().write_message(create);
            app.world_mut().write_message(port(needs_ack));
            app.update();
            let p = app.world().resource::<Player>();
            assert_eq!(p.awaits_create, needs_ack, "needs_ack {needs_ack}");
            assert_eq!(p.swimming, !needs_ack, "needs_ack {needs_ack}");
            app.world_mut().write_message(create);
            app.update();
            let p = app.world().resource::<Player>();
            assert!(!p.awaits_create && p.swimming, "needs_ack {needs_ack}");
        }
    }

    /// The settle hold's release over resident ground: whether the body falls, and as one told.
    fn released(app: &mut App) -> (bool, bool) {
        use benilla_world::terrain_stream::WorldLoadProgress;
        use bevy::ecs::system::RunSystemOnce;
        let at = bevy_to_wow(app.world().resource::<Player>().pos);
        let (tx, ty) = benilla_formats::world_to_tile(at[0], at[1]);
        app.insert_resource(WorldLoadProgress {
            focus_tile: Some((tx as i32, ty as i32)),
            total: 1,
            focus_resident: true,
            scene_ready: true,
            ..Default::default()
        });
        app.world_mut()
            .run_system_once(crate::player::world_focus::release_post_snap_hold)
            .unwrap();
        let p = app.world().resource::<Player>();
        assert!(!p.settling);
        let falling = p.driven.block.flags & benilla_movement::flags::FALLING != 0;
        (falling, p.told_falling)
    }

    /// A login's landing is told at any drop, though an ack under the hold said no fall: the server
    /// revokes flight behind our create, and 12340 keeps the create's bit under its own hold
    /// (`0x71f015`-`0x71f01f`).
    #[test]
    fn a_login_s_fall_is_told_over_an_ack_under_the_hold() {
        let (mut app, _, _, rx) = harness();
        app.world_mut().write_message(SelfCreateMover {
            transport: None,
            flags: MoveFlags::empty(),
            flags2: 0,
            pitch: 0.0,
        });
        app.update();
        assert!(app.world().resource::<Player>().told_falling, "the create");
        app.world_mut().write_message(MoveModeMessage {
            guid: ME,
            counter: 1,
            mode: MoveMode::CanFly,
            apply: false,
            arrival: 0,
        });
        app.update();
        assert_eq!(mode_acks(&rx).len(), 1, "acked under the hold");
        let p = app.world().resource::<Player>();
        assert!(p.settling && !p.told_falling, "the ack said no fall");
        assert_eq!(released(&mut app), (true, true));
    }

    /// A same-map teleport's landing is told at any drop: 12340 starts the fall (`0x6ed06c`) ahead
    /// of the ack, which records it (`0x71f030`).
    #[test]
    fn a_same_map_teleport_s_fall_is_told() {
        let (mut app, ..) = harness();
        // The login's hold is over.
        released(&mut app);
        {
            let mut p = app.world_mut().resource_mut::<Player>();
            p.told_falling = false;
            p.driven.block.stop_falling();
        }
        app.world_mut().write_message(TeleportMessage {
            guid: ME,
            counter: 1,
            position: [1.0, 2.0, 3.0],
            orientation: 0.0,
            transport: None,
            arrival: 0,
        });
        app.update();
        let p = app.world().resource::<Player>();
        assert!(p.settling && !p.told_falling, "held");
        assert_eq!(released(&mut app), (true, true));
    }

    /// The heartbeats on the wire as `(flags, pos)`.
    fn heartbeats(rx: &Receiver<ClientCommand>) -> Vec<(MoveFlags, [f32; 3])> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::Move {
                    kind: benilla_session::net::MoveKind::Heartbeat,
                    flags,
                    pos,
                    ..
                } => Some((flags, pos)),
                _ => None,
            })
            .collect()
    }

    /// The area trigger's off-schedule heartbeat for the mover as it stands.
    fn heartbeat(app: &mut App) {
        let tx = app.world().resource::<NetCommands>().0.clone();
        let mut player = app.world_mut().resource_mut::<Player>();
        movement_net::heartbeat_now(&tx, &mut player, 0.0);
    }

    /// The second word and pitch of every move (by kind) and mode ack (`None`) on the wire.
    fn second_words(rx: &Receiver<ClientCommand>) -> Vec<(Option<MoveKind>, u16, f32)> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::Move {
                    kind,
                    flags2,
                    pitch,
                    ..
                } => Some((Some(kind), flags2, pitch)),
                ClientCommand::MoveModeAck { flags2, pitch, .. } => Some((None, flags2, pitch)),
                _ => None,
            })
            .collect()
    }

    const HEARTBEAT: Option<MoveKind> = Some(MoveKind::Heartbeat);

    fn swim_fly(apply: bool, counter: u32) -> MoveModeMessage {
        MoveModeMessage {
            guid: ME,
            counter,
            mode: MoveMode::SwimFlyTransition,
            apply,
            arrival: u64::from(counter),
        }
    }

    /// The swim-to-fly grant sets `0x4000` on our mover's second word before its ack
    /// (`0x6ed68d`) and the revoke clears it (`0x6ed6b2`); every later status carries the word
    /// (`0x987153`).
    #[test]
    fn the_swim_to_fly_grant_rides_every_later_packet_until_its_revoke() {
        let (mut app, _, _, rx) = harness();
        app.world_mut().write_message(swim_fly(true, 1));
        app.update();
        heartbeat(&mut app);
        assert_eq!(
            second_words(&rx),
            [(None, 0x4000, 0.0), (HEARTBEAT, 0x4000, 0.0)]
        );
        app.world_mut().write_message(swim_fly(false, 2));
        app.update();
        heartbeat(&mut app);
        assert_eq!(second_words(&rx), [(None, 0, 0.0), (HEARTBEAT, 0, 0.0)]);
    }

    /// Two swim-to-fly events in one frame: each ack carries the word its own event left, as the
    /// executor applies one event and acks it before it takes the next (`0x6ef870`).
    #[test]
    fn each_swim_to_fly_ack_carries_the_word_its_own_event_left() {
        let (mut app, _, _, rx) = harness();
        app.world_mut().write_message(swim_fly(true, 1));
        app.world_mut().write_message(swim_fly(false, 2));
        app.update();
        assert_eq!(second_words(&rx), [(None, 0x4000, 0.0), (None, 0, 0.0)]);
    }

    /// Our create block's second word replaces our mover's (`0x6eb904`), and our next packet
    /// carries it; `NO_JUMPING` writes no pitch.
    #[test]
    fn our_create_block_s_second_word_round_trips_into_our_next_packet() {
        let (mut app, _, _, rx) = harness();
        app.world_mut().write_message(SelfCreateMover {
            transport: None,
            flags: MoveFlags::empty(),
            flags2: 0x2,
            pitch: 0.3,
        });
        app.update();
        heartbeat(&mut app);
        assert_eq!(second_words(&rx), [(HEARTBEAT, 0x2, 0.0)]);
    }

    /// A vehicle we are handed drives on its own create block's word (`0x729010` gives the new
    /// mover its own state): `ALWAYS_ALLOW_PITCHING` puts its aim pitch on every packet, and our
    /// body takes its own word back with the reins.
    #[test]
    fn a_driven_vehicle_s_word_and_aim_pitch_ride_its_packets() {
        const VEHICLE: u64 = 0xF150_7B26_0000_0C11;
        let (mut app, me, _, rx) = harness();
        let vehicle = app
            .world_mut()
            .spawn((
                Guid(VEHICLE),
                Transform::from_xyz(4.0, 5.0, 6.0),
                crate::units::vehicle::MoveFlags2(0x20 | 0x1),
            ))
            .id();
        control(app.world_mut(), VEHICLE, true);
        app.update();
        app.world_mut().entity_mut(me).remove::<Embodied>();
        app.world_mut().entity_mut(vehicle).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        rx.try_iter().count();
        // The vehicle's forward start and its heartbeat, streamed as the controller does.
        {
            let tx = app.world().resource::<NetCommands>().0.clone();
            let mut p = app.world_mut().resource_mut::<Player>();
            p.mover_pitch = 0.35;
            let pitch = p.wire_pitch();
            let flags2 = p.move_flags2();
            movement_net::stream_self_movement(
                &tx,
                &mut p,
                move_flags::FORWARD,
                pitch,
                movement_net::ArcEdges {
                    ran: [
                        benilla_session::net::MoveKind::Heartbeat,
                        benilla_session::net::MoveKind::StartForward,
                    ]
                    .into_iter()
                    .map(|kind| movement_net::Outgoing {
                        kind: movement_net::Sent::Move(kind),
                        flags2,
                        status: movement_net::WireStatus {
                            flags: move_flags::FORWARD,
                            pos: [4.0, 5.0, 6.0],
                            facing: 0.0,
                            pitch,
                            fall_time: 0,
                            jump: None,
                            transport: None,
                            time: None,
                        },
                    })
                    .collect(),
                    ..Default::default()
                },
                0.0,
                &[],
                None,
                movement_net::SkipClock {
                    dt: 0.0,
                    skipped: 0.0,
                    held: false,
                    mover: Some(VEHICLE),
                    refused: false,
                },
            );
        }
        assert_eq!(
            second_words(&rx),
            [
                (HEARTBEAT, 0x21, 0.35),
                (Some(MoveKind::StartForward), 0x21, 0.35)
            ]
        );

        control(app.world_mut(), ME, true);
        app.update();
        app.world_mut().entity_mut(vehicle).remove::<Embodied>();
        app.world_mut().entity_mut(me).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        rx.try_iter().count();
        heartbeat(&mut app);
        assert_eq!(second_words(&rx), [(HEARTBEAT, 0, 0.0)]);
    }

    /// The mover setter gives the new mover its own unit's state (`0x729010`): a restore whose
    /// body is still the eye's for a frame sends nothing in the gap, and the first packet after
    /// it carries our body's own pose and modes, not the eye's can-fly bit.
    #[test]
    fn a_restore_streams_nothing_until_our_body_is_re_seated() {
        let (mut app, me, eye, rx) = harness();
        control(app.world_mut(), EYE, true);
        app.update();
        app.world_mut().entity_mut(me).remove::<Embodied>();
        app.world_mut().entity_mut(eye).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        {
            // The eye flies under its own grant.
            let mut p = app.world_mut().resource_mut::<Player>();
            p.modes.can_fly = true;
            p.set_move_flags(move_flags::CAN_FLY | move_flags::FALLING_FAR);
        }
        rx.try_iter().count();

        // The control update lands while the eye is still the driven body.
        control(app.world_mut(), ME, true);
        app.update();
        heartbeat(&mut app);
        assert!(
            app.world().resource::<Player>().reseat,
            "the eye's pose is not ours to re-seat onto"
        );
        assert!(
            heartbeats(&rx).is_empty(),
            "no heartbeat in the gap: it would carry the eye's pose under our guid"
        );

        // `maintain_embodiment` moves the body back and asks for the re-seat.
        app.world_mut().entity_mut(eye).remove::<Embodied>();
        app.world_mut().entity_mut(me).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        heartbeat(&mut app);
        assert_eq!(
            heartbeats(&rx),
            [(MoveFlags::empty(), bevy_to_wow(Vec3::new(1.0, 2.0, 3.0)))],
            "the first packet carries our body's own pose and modes"
        );
        assert!(!app.world().resource::<Player>().modes.can_fly);
    }

    /// The camera's yaw is relative to its target's facing (`0x6066e0`): on the hand-over it keeps
    /// its side of the new mover, and of our body on the way back.
    #[test]
    fn a_mover_change_carries_the_camera_to_the_same_side_of_the_new_mover() {
        let (mut app, me, eye, _rx) = harness();
        let face = |app: &mut App, e: Entity, yaw: f32| {
            app.world_mut().get_mut::<Transform>(e).unwrap().rotation = Quat::from_rotation_y(yaw);
        };
        let cam_yaw = |app: &App| app.world().resource::<TestCam>().0.yaw;
        let off = |a: f32, b: f32| wrap_pi(a - b);
        // Our body faces 0.3 and the camera sits 0.5 to its left.
        face(&mut app, me, 0.3);
        app.world_mut().resource_mut::<Player>().face_yaw = 0.3;
        app.world_mut().resource_mut::<TestCam>().0.yaw = 0.8;
        face(&mut app, eye, 2.0);
        control(app.world_mut(), EYE, true);
        app.update();
        app.world_mut().entity_mut(me).remove::<Embodied>();
        app.world_mut().entity_mut(eye).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        assert!(
            (off(cam_yaw(&app), 2.0) - 0.5).abs() < 1e-5,
            "{}",
            cam_yaw(&app)
        );
        assert!((off(app.world().resource::<Player>().face_yaw, 2.0)).abs() < 1e-5);

        // Back home, 0.5 to the left of our body again.
        control(app.world_mut(), ME, true);
        app.update();
        app.world_mut().entity_mut(eye).remove::<Embodied>();
        app.world_mut().entity_mut(me).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        assert!(
            (off(cam_yaw(&app), 0.3) - 0.5).abs() < 1e-5,
            "{}",
            cam_yaw(&app)
        );
    }

    #[test]
    fn a_unit_taken_over_keeps_the_root_it_took_while_watched() {
        let (mut app, me, eye, rx) = harness();
        control(app.world_mut(), EYE, true);
        app.update();
        app.world_mut().entity_mut(me).remove::<Embodied>();
        app.world_mut().entity_mut(eye).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        assert!(
            app.world().resource::<Player>().modes.rooted,
            "the Eye of Acherus is rooted before the hand-over and must hang where it is"
        );

        // A change for our own body while we drive the eye is our body's, not the eye's.
        app.world_mut().write_message(MoveModeMessage {
            guid: ME,
            ..root(false)
        });
        app.update();
        let acks = mode_acks(&rx);
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0].0, ME, "acked under our own guid");
        assert!(app.world().resource::<Player>().modes.rooted);

        app.world_mut().write_message(root(false));
        app.update();
        assert_eq!(mode_acks(&rx).len(), 1);
        assert!(!app.world().resource::<Player>().modes.rooted);
    }

    /// `0x732450` hands a mode change to whichever known unit it names, and `0x6eeff0` queues it on
    /// that unit's own block: a root for our body while a vehicle is the mover lands in our body's
    /// modes and is acked under our guid and counter from our body's own status (`0x6ed5bd`,
    /// `0x71eff7`); the unroot clears it (`0x6ed605`); the mover's own modes stay as they were, and
    /// our body comes back rooted while the root stands.
    #[test]
    fn a_root_for_our_body_while_another_unit_moves_is_our_body_s() {
        let (mut app, me, eye, rx) = harness();
        control(app.world_mut(), EYE, true);
        // The boarding batch roots the passenger beside the hand-over.
        app.world_mut().write_message(MoveModeMessage {
            guid: ME,
            counter: 2,
            ..root(true)
        });
        app.update();
        assert!(
            mode_acks(&rx).is_empty(),
            "held until the mover is re-seated"
        );
        app.world_mut().entity_mut(me).remove::<Embodied>();
        app.world_mut().entity_mut(eye).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();

        let acks = mode_acks(&rx);
        assert_eq!(acks.len(), 1);
        let (guid, mode, apply, flags, pos) = acks[0];
        assert_eq!((guid, mode, apply), (ME, MoveMode::Root, true));
        assert_eq!(
            pos,
            bevy_to_wow(Vec3::new(1.0, 2.0, 3.0)),
            "our body's own pose"
        );
        assert_eq!(flags, move_flags::ROOT, "our body's own word, rooted");
        let player = app.world().resource::<Player>();
        assert!(player.own_modes.is_some_and(|m| m.rooted));
        assert_eq!(
            player.modes,
            super::super::state::MoveModes::of_unit(move_flags::ROOT, 0),
            "the mover keeps its own modes"
        );

        let counter = |rx: &Receiver<ClientCommand>| {
            rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::MoveModeAck { guid, counter, .. } => Some((guid, counter)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // The eye unrooted first, so its modes differ from our body's.
        app.world_mut().write_message(root(false));
        app.update();
        rx.try_iter().count();
        app.world_mut().write_message(MoveModeMessage {
            guid: ME,
            counter: 3,
            ..root(false)
        });
        app.update();
        assert_eq!(counter(&rx), [(ME, 3)], "our guid and the unroot's counter");
        let player = app.world().resource::<Player>();
        assert!(
            player.own_modes.is_some_and(|m| !m.rooted),
            "the unroot clears it"
        );
        assert!(
            !player.modes.rooted,
            "the eye's own unroot, untouched by ours"
        );

        // Rooted again, then home: our body comes back with its own root.
        app.world_mut().write_message(MoveModeMessage {
            guid: ME,
            counter: 4,
            ..root(true)
        });
        app.update();
        app.world_mut().write_message(SpeedChangeMessage {
            guid: ME,
            kind: SpeedKind::Run,
            counter: 5,
            speed: 3.5,
            arrival: 0,
        });
        app.update();
        let speed_acks: Vec<_> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::ForceSpeedAck {
                    guid,
                    counter,
                    flags,
                    pos,
                    ..
                } => Some((guid, counter, flags, pos)),
                _ => None,
            })
            .collect();
        assert_eq!(
            speed_acks,
            [(
                ME,
                5,
                move_flags::ROOT,
                bevy_to_wow(Vec3::new(1.0, 2.0, 3.0))
            )],
            "a forced speed for our body is acked from its own status too"
        );
        assert!(
            !app.world()
                .resource::<Returned>()
                .0
                .iter()
                .any(|a| matches!(a, movement_net::OwedAck::Speed(_))),
            "and is not the mover's to ack"
        );
        control(app.world_mut(), ME, true);
        app.update();
        app.world_mut().entity_mut(eye).remove::<Embodied>();
        app.world_mut().entity_mut(me).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        let player = app.world().resource::<Player>();
        assert!(player.foreign_mover.is_none());
        assert!(player.modes.rooted, "our body takes back its own root");
        assert!(player.own_modes.is_none());
    }

    /// The ack's status is our body's own (`0x71eff7`): seated, the transport flag with the
    /// vehicle's guid, our place on it and the seat (`0x987187`-`0x9871d8`), beside our world pose.
    #[test]
    fn a_root_and_a_speed_for_our_seated_body_are_acked_with_its_seat() {
        let (mut app, me, eye, rx) = harness();
        control(app.world_mut(), EYE, true);
        app.world_mut().write_message(MoveModeMessage {
            guid: ME,
            counter: 2,
            ..root(true)
        });
        app.world_mut().write_message(SpeedChangeMessage {
            guid: ME,
            kind: SpeedKind::Run,
            counter: 3,
            speed: 3.5,
            arrival: 1,
        });
        app.world_mut().entity_mut(me).remove::<Embodied>().insert((
            crate::units::vehicle::Passenger {
                vehicle: EYE,
                seat: 1,
                state: crate::units::vehicle::SEATED,
            },
            crate::game_world::transport::TransportRider {
                transport_guid: EYE,
                local_pos: [0.5, 1.5, 2.5],
                local_orientation: 0.25,
                seat: 1,
            },
        ));
        app.world_mut().entity_mut(eye).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();

        let tail = Some(benilla_protocol::TransportPose {
            guid: EYE,
            pos: benilla_protocol::wire::Vector3d {
                x: 0.5,
                y: 1.5,
                z: 2.5,
            },
            orientation: 0.25,
            seat: 1,
            time: Default::default(),
        });
        let status = (
            move_flags::ROOT | move_flags::ON_TRANSPORT,
            bevy_to_wow(Vec3::new(1.0, 2.0, 3.0)),
            tail,
        );
        let acks: Vec<_> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::MoveModeAck {
                    guid,
                    counter,
                    flags,
                    pos,
                    transport,
                    ..
                }
                | ClientCommand::ForceSpeedAck {
                    guid,
                    counter,
                    flags,
                    pos,
                    transport,
                    ..
                } => Some((guid, counter, (flags, pos, transport))),
                _ => None,
            })
            .collect();
        assert_eq!(acks, [(ME, 2, status), (ME, 3, status)]);
    }

    /// A root taken mid-fall off a spline is held off as a pending root (`0x98c4f0`), and its ack
    /// says so; an unroot clears it; on the ground the root applies at once.
    #[test]
    fn a_root_taken_mid_fall_waits_for_the_landing() {
        let (mut app, _me, _eye, rx) = harness();
        let own = |apply| MoveModeMessage {
            guid: ME,
            ..root(apply)
        };
        app.world_mut().resource_mut::<Player>().airborne_since = Some(0.0);
        app.world_mut().write_message(own(true));
        app.update();
        let player = app.world().resource::<Player>();
        assert!(!player.modes.rooted && player.modes.pending_root);
        assert!(player.airborne_since.is_some(), "the fall goes on");
        let acks = mode_acks(&rx);
        assert_eq!(acks.len(), 1);
        let flags = acks[0].3;
        assert_eq!(
            (flags & move_flags::PENDING_ROOT, flags & move_flags::ROOT),
            (move_flags::PENDING_ROOT, MoveFlags::empty()),
            "the ack carries the pending bit, not ROOT: {flags:#x}"
        );

        app.world_mut().write_message(own(false));
        app.update();
        let modes = app.world().resource::<Player>().modes;
        assert!(
            !modes.rooted && !modes.pending_root,
            "the unroot clears both"
        );

        app.world_mut().resource_mut::<Player>().airborne_since = None;
        app.world_mut().write_message(own(true));
        app.update();
        let modes = app.world().resource::<Player>().modes;
        assert!(
            modes.rooted && !modes.pending_root,
            "on the ground the root applies at once"
        );
    }

    /// The acked hover grant sets the bit and nothing else (`0x6f0311`).
    #[test]
    fn a_hover_grant_only_sets_the_bit() {
        let (mut app, _me, _eye, rx) = harness();
        let hover = |apply| MoveModeMessage {
            guid: ME,
            mode: MoveMode::Hover,
            ..root(apply)
        };
        app.world_mut().write_message(hover(true));
        app.update();
        let player = app.world().resource::<Player>();
        assert!(player.modes.hover && player.airborne_since.is_none());
        let acks = mode_acks(&rx);
        assert_eq!(acks.len(), 1);
        assert!(acks[0].3.contains(move_flags::HOVER) && !acks[0].3.contains(move_flags::FALLING));
    }

    /// The Eye of Acherus launch: a speed change and a can-fly grant in one frame come back in
    /// wire order, each with the mode bits its own packet flipped.
    #[test]
    fn a_frame_s_speed_and_mode_changes_are_owed_in_wire_order() {
        let (mut app, _me, _eye, _rx) = harness();
        let speed = |arrival| SpeedChangeMessage {
            guid: ME,
            kind: SpeedKind::Run,
            counter: 3,
            speed: 14.0,
            arrival,
        };
        let can_fly = |apply, arrival| MoveModeMessage {
            guid: ME,
            counter: 4,
            mode: MoveMode::CanFly,
            apply,
            arrival,
        };
        // Written to their own channels in the opposite order to the wire's.
        app.world_mut().write_message(can_fly(true, 2));
        app.world_mut().write_message(speed(1));
        app.update();
        let owed = app.world().resource::<Returned>().0.clone();
        assert_eq!(
            owed,
            [
                movement_net::OwedAck::Speed(speed(1)),
                movement_net::OwedAck::Mode {
                    msg: can_fly(true, 2),
                    flipped: move_flags::CAN_FLY,
                    before: MoveFlags::empty(),
                    before2: 0,
                },
            ]
        );

        app.world_mut().write_message(speed(3));
        app.world_mut().write_message(can_fly(false, 4));
        app.update();
        let owed = app.world().resource::<Returned>().0.clone();
        assert_eq!(
            owed,
            [
                movement_net::OwedAck::Speed(speed(3)),
                movement_net::OwedAck::Mode {
                    msg: can_fly(false, 4),
                    flipped: move_flags::CAN_FLY,
                    before: move_flags::CAN_FLY,
                    before2: 0,
                },
            ]
        );
    }

    /// Flight is each body's own: cancelling a flying Eye of Acherus lands us back on our feet,
    /// and a body that flew before the possession flies again when it comes back.
    #[test]
    fn each_body_keeps_its_own_flight_across_a_possession() {
        let hand = |app: &mut App, from: Entity, to: Entity, mover: u64| {
            control(app.world_mut(), mover, true);
            app.update();
            app.world_mut().entity_mut(from).remove::<Embodied>();
            app.world_mut().entity_mut(to).insert(Embodied);
            app.world_mut().resource_mut::<Player>().reseat = true;
            app.update();
        };
        for own in [false, true] {
            let (mut app, me, eye, _rx) = harness();
            app.world_mut().resource_mut::<Player>().flying = own;
            hand(&mut app, me, eye, EYE);
            assert!(
                !app.world().resource::<Player>().flying,
                "the taken eye starts from its own state"
            );
            // The eye takes off under its own grant.
            app.world_mut().resource_mut::<Player>().flying = true;
            hand(&mut app, eye, me, ME);
            let player = app.world().resource::<Player>();
            assert!(player.foreign_mover.is_none());
            assert_eq!(
                player.flying, own,
                "our body comes back in its own flight state"
            );
        }
    }

    /// A unit taken over while flying keeps flying: its own block holds `FLYING`, and the take
    /// hands that block the control (`0x729010`).
    #[test]
    fn a_unit_taken_over_in_flight_keeps_flying() {
        let (mut app, me, eye, _rx) = harness();
        app.world_mut()
            .entity_mut(eye)
            .insert(UnitMoveModes(move_flags::FLYING | move_flags::CAN_FLY));
        control(app.world_mut(), EYE, true);
        app.update();
        app.world_mut().entity_mut(me).remove::<Embodied>();
        app.world_mut().entity_mut(eye).insert(Embodied);
        app.world_mut().resource_mut::<Player>().reseat = true;
        app.update();
        let player = app.world().resource::<Player>();
        assert!(player.foreign_mover.is_some());
        assert!(player.flying, "the taken unit flies on");
        assert_ne!(
            player.driven.block.flags & benilla_movement::flags::FLYING,
            0,
            "its block carries FLYING"
        );
    }
}
