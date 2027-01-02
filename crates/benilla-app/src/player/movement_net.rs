//! Our own movement onto the wire: each queued move event's message as the update runs it, the
//! landing, a heartbeat while moving and a `SET_FACING` or `SET_PITCH` once the facing or pitch has
//! moved 0.1 rad from the last packet. The wire must mirror
//! the avatar's actual motion: vmangos relays each packet verbatim and observers extrapolate from
//! its flags, so a flag left set is a phantom walk on every other screen.

use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_assets::coords::bevy_to_wow;
use benilla_protocol::{JumpInfo, TransportPose};

use crate::game_world::transport::TransportClock;
use crossbeam_channel::Sender;

use crate::units::creature_anim::move_flags;
use benilla_session::net::{ClientCommand, MoveKind};

use super::move_queue::MoveEvent;

use super::Player;

/// The flag bits we send: the block's word masked as the status takes it (`0x6e90e9`, `0x77fffdff`,
/// pending, pitch and mode bits included), with `ON_TRANSPORT` added from the transport
/// (`0x9871ce`) in place of the block's own `0x200` hold.
const OUTBOUND_FLAG_MASK: MoveFlags =
    MoveFlags::from_bits(0x77ff_fdff).union(move_flags::ON_TRANSPORT);

/// This frame's input to the `CMSG_MOVE_TIME_SKIPPED` report ([`stream_skipped_time`]).
pub(super) struct SkipClock {
    /// The frame's length in seconds.
    pub(super) dt: f32,
    /// The part of it past the update's 250 ms span, given up (`0x6f0a12`).
    pub(super) skipped: f32,
    /// The mover held instead of stepping ([`super::Player::settling`]): nothing integrated `dt`.
    pub(super) held: bool,
    /// The active mover, a possessed unit or our own body; `None` until the server names one.
    pub(super) mover: Option<u64>,
    /// The send refuses the mover: a spline without flag 0x400 moves it (`0x717da9`), or it rides
    /// a transport (`0x717db6`).
    pub(super) refused: bool,
}

/// This frame's update, as the send rules read it.
#[derive(Default)]
pub(super) struct ArcEdges {
    /// The arc ended this frame with a drop worth reporting: `MSG_MOVE_FALL_LAND`, which carries
    /// the landing's flags (`0x6eb255`).
    pub(super) landed: bool,
    /// The block's fall clock (`+0x80`), which the landing leaves standing; vmangos deals fall
    /// damage only from a landing `fallTime` of 1229 ms (`Player.cpp:20954`).
    pub(super) fall_time: u32,
    /// The block's jump tail (`0x987140`): the fall's start speed `+0xb8`, the ground direction
    /// `+0x70`/`+0x74` and the speed `+0x8c`.
    pub(super) jump: JumpInfo,
    /// A fall's clock restarted on the ground (`0x6e9270`).
    pub(super) fall_reset: bool,
    /// The transport changed under the body with no landing (`0x6eb2a6`).
    pub(super) change_transport: bool,
    /// The update's messages in their order, each sent as the executor ran its event (`0x6ef860`
    /// -> `0x7413f0`) or the heartbeat went (`0x6f0b4d`), with the status it carried.
    pub(super) ran: Vec<Outgoing>,
    /// The update's messages already on the wire ahead of a mover sync ([`send_ran`]), and
    /// whether a jump was among them.
    pub(super) sent_early: bool,
    pub(super) jumped_early: bool,
}

/// One message the update sent, with its status and the second word it carried (`0x71f0c0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Outgoing {
    pub(super) kind: Sent,
    pub(super) status: WireStatus,
    pub(super) flags2: u16,
}

/// What a message of the update is: a movement message, or the ack of a server's event the
/// executor ran (`0x6ef860` -> `0x7413f0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Sent {
    Move(MoveKind),
    Ack(OwedAck),
}

/// One movement packet's status: the flags, the pose, the tails and the time it carries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WireStatus {
    pub(super) flags: MoveFlags,
    pub(super) pos: [f32; 3],
    pub(super) facing: f32,
    pub(super) pitch: f32,
    pub(super) fall_time: u32,
    pub(super) jump: Option<JumpInfo>,
    pub(super) transport: Option<TransportPose>,
    /// Its event's time on the packet clock (`0x71f0c0`); `None` for the time of the write.
    pub(super) time: Option<u32>,
}

/// The second word's `ALWAYS_ALLOW_PITCHING`.
const ALWAYS_PITCHES: u16 = benilla_protocol::messages::FLAG2_ALWAYS_ALLOW_PITCHING;
/// The second word's `FULL_SPEED_PITCHING`, under which a pitch report is deferred (`0x741504`).
const FULL_SPEED_PITCHING: u16 = 0x10;
/// How long a deferred pitch start waits before it goes out by itself, ms (`0x721be7`).
const PITCH_DEFER_MS: u32 = 100;
/// The second word's `FULL_SPEED_TURNING`, under which a turn report is deferred (`0x7414f0`).
const FULL_SPEED_TURNING: u16 = 0x8;
/// The turn bits, whose sent packets announce a turn (`0x71f1a7`).
const TURN: MoveFlags = move_flags::LEFT.union(move_flags::RIGHT);

/// Whether a status with `flags` and `flags2` carries and reports its pitch: swimming, flying or
/// always pitching (`0x71aea5`, `0x7414cb`).
pub(super) fn pitches(flags: MoveFlags, flags2: u16) -> bool {
    flags.intersects(move_flags::SWIMMING | move_flags::FLYING) || flags2 & ALWAYS_PITCHES != 0
}

/// The facing and pitch of the last movement packet the mover sent, which a facing or pitch
/// report must leave by 0.1 rad to go out (`0x71ae80`). A new unit starts at -10 and the float
/// maximum (`0x73f8bc`, `0x73f8d4`), so its first report always goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ReportedAngles {
    facing: f32,
    pitch: f32,
}

impl Default for ReportedAngles {
    fn default() -> Self {
        Self {
            facing: -10.0,
            pitch: f32::MAX,
        }
    }
}

impl ReportedAngles {
    /// The report threshold, `[0xa349f0]`.
    const STEP: f32 = 0.1;

    /// `0x71ae80`: the facing within 0.1 of the last sent, and with `pitched` the pitch too; no
    /// wrap, so crossing 0 counts as a change.
    pub(super) fn within_step(&self, facing: f32, pitch: f32, pitched: bool) -> bool {
        let near = |a: f32, b: f32| (f64::from(a) - f64::from(b)).abs() < f64::from(Self::STEP);
        near(facing, self.facing) && (!pitched || near(pitch, self.pitch))
    }

    /// `0x71f0c0`: every movement send stores its facing, and with `pitched` its pitch.
    pub(super) fn stamp(&mut self, facing: f32, pitch: f32, pitched: bool) {
        self.facing = facing;
        if pitched {
            self.pitch = pitch;
        }
    }
}

/// A full-speed pitcher's or turner's deferred start (`0x721ac0`, `0x7219f0`): a pitch start
/// waits at `+0x954` with its time at `+0x94c`, a turn start at `+0x950` and `+0x948`, and goes
/// out after 100 ms (`0x721b90`) or behind the next reported command (`0x721c20`); its stop then
/// sends `STOP_PITCH` or `STOP_TURN`, or a `SET_PITCH` or `SET_FACING` (or nothing, inside
/// 0.1 rad) in place of a start never sent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DeferredStart {
    pending: Option<(MoveKind, u32)>,
    /// `[+0xa30] & 0x8000000` (pitch) or `0x4000000` (turn): a packet went out with one of the
    /// axis's bits set (`0x71f1b7`, `0x71f1a7`).
    announced: bool,
}

#[cfg(test)]
impl DeferredStart {
    /// A start of `kind` waiting since `time`, none of its axis's bits sent yet.
    pub(super) fn waiting(kind: MoveKind, time: u32) -> Self {
        Self {
            pending: Some((kind, time)),
            announced: false,
        }
    }

    /// The start that waits, if any.
    pub(super) fn waits(&self) -> Option<MoveKind> {
        self.pending.map(|(kind, _)| kind)
    }
}

/// What the move sender keeps between its messages: the angles the last one carried, whether it
/// said the mover falls, and the full-speed mover's two deferred starts.
pub(super) struct SendMemory<'a> {
    pub(super) angles: &'a mut ReportedAngles,
    pub(super) told_falling: &'a mut bool,
    pub(super) turn: &'a mut DeferredStart,
    pub(super) pitch: &'a mut DeferredStart,
}

impl SendMemory<'_> {
    /// What a message records as it goes (`0x71f0c0`): its facing, its pitch where it carries one,
    /// whether it said the mover falls (`0x71f030`, `0x71f048`), and whether a turn or pitch bit
    /// went out (`0x71f1a7`, `0x71f1b7`).
    pub(super) fn record(&mut self, st: &WireStatus, flags2: u16) {
        self.angles
            .stamp(st.facing, st.pitch, pitches(st.flags, flags2));
        *self.told_falling = st.flags.intersects(move_flags::FALLING);
        self.pitch.announced |= st.flags.intersects(move_flags::PITCHES);
        self.turn.announced |= st.flags.intersects(TURN);
    }

    /// One message with status `st`, recorded as it goes.
    fn message(&mut self, out: &mut Vec<Outgoing>, flags2: u16, kind: MoveKind, st: WireStatus) {
        self.record(&st, flags2);
        out.push(Outgoing {
            kind: Sent::Move(kind),
            status: st,
            flags2,
        });
    }

    /// A server's event's ack through the move sender (`0x7413f0`) with status `st`, recorded as
    /// it goes but a teleport's, which carries no status, and the deferred starts sent behind it
    /// (`0x721c20` at `0x741557`).
    pub(super) fn send_ack(
        &mut self,
        out: &mut Vec<Outgoing>,
        flags2: u16,
        ack: OwedAck,
        st: WireStatus,
    ) {
        if ack.carries_status() {
            self.record(&st, flags2);
        }
        out.push(Outgoing {
            kind: Sent::Ack(ack),
            status: st,
            flags2,
        });
        self.flush(out, flags2, st);
    }

    /// The deferred turn start, then the pitch start, behind a message (`0x721c20`), with its
    /// status. Whether one went out.
    fn flush(&mut self, out: &mut Vec<Outgoing>, flags2: u16, st: WireStatus) -> bool {
        let mut sent = false;
        if let Some((kind, _)) = self.turn.pending.take() {
            self.message(out, flags2, kind, st);
            sent = true;
        }
        if let Some((kind, _)) = self.pitch.pending.take() {
            self.message(out, flags2, kind, st);
            sent = true;
        }
        sent
    }

    /// The deferred turn and pitch starts cleared unsent (`0x721c55`, `0x721c8c`), as the gate
    /// of a live path refuses them (`0x71ef4b`); their stops then find no start waiting.
    fn drop_deferred(&mut self) {
        self.turn.pending = None;
        self.pitch.pending = None;
    }

    /// The per-frame tick's wait under a live server path (`0x6f14fd` -> `0x721b90`): a turn,
    /// then a pitch, start waiting past 100 ms (`0x721bac`, `0x721be7`) goes to the send
    /// (`0x71f0c0`), whose path gate refuses it (`0x71ef4b`): unsent, unrecorded, its axis not
    /// announced, and its slot cleared all the same (`0x721bcb`, `0x721c06`). Whether one was.
    fn expire_on_live_path(&mut self, now_ms: u32) -> bool {
        let mut expired = false;
        for slot in [&mut *self.turn, &mut *self.pitch] {
            if slot
                .pending
                .is_some_and(|(_, at)| now_ms.wrapping_sub(at) > PITCH_DEFER_MS)
            {
                slot.pending = None;
                expired = true;
            }
        }
        expired
    }

    /// One event's message through the move sender (`0x7413f0`) at `time`, with status `st`: a
    /// full-speed turner's turn and a full-speed pitcher's pitch wait ([`Self::deferred_axis`],
    /// `0x7414f0`, `0x741504`); a facing or pitch set goes only once it leaves the last sent by
    /// 0.1 rad (`0x71ae80` at `0x741520`), a pitch set only while swimming, flying or always
    /// pitching (`0x7414c5`); every message sent sends the deferred starts behind it (`0x721c20` at
    /// `0x741557`). Whether a message went out.
    pub(super) fn send_queued_event(
        &mut self,
        out: &mut Vec<Outgoing>,
        flags2: u16,
        e: MoveEvent,
        st: WireStatus,
        time: u32,
    ) -> bool {
        let pitched = pitches(st.flags, flags2);
        let Some(kind) = e.kind() else {
            return false;
        };
        match e {
            MoveEvent::StartTurn { .. } | MoveEvent::StopTurn
                if flags2 & FULL_SPEED_TURNING != 0 =>
            {
                return self.deferred_axis(out, flags2, Axis::Turn, kind, st, time);
            }
            MoveEvent::StartPitch { .. } | MoveEvent::StopPitch | MoveEvent::StopPitchAtAngle
                if flags2 & FULL_SPEED_PITCHING != 0 =>
            {
                return self.deferred_axis(out, flags2, Axis::Pitch, kind, st, time);
            }
            MoveEvent::Facing(_) if self.angles.within_step(st.facing, st.pitch, pitched) => {
                return false;
            }
            MoveEvent::Pitch(_)
                if !pitched || self.angles.within_step(st.facing, st.pitch, true) =>
            {
                return false;
            }
            _ => {}
        }
        self.message(out, flags2, kind, st);
        self.flush(out, flags2, st);
        true
    }

    /// A full-speed mover's turn or pitch (`0x7219f0`, `0x721ac0`): a start waits with its time;
    /// its stop sends the stop once the start went out, else drops the start and sends the set it
    /// made in its place, or nothing inside 0.1 rad.
    fn deferred_axis(
        &mut self,
        out: &mut Vec<Outgoing>,
        flags2: u16,
        axis: Axis,
        kind: MoveKind,
        st: WireStatus,
        time: u32,
    ) -> bool {
        let (stop, set) = match axis {
            Axis::Turn => (MoveKind::StopTurn, MoveKind::SetFacing),
            Axis::Pitch => (MoveKind::StopPitch, MoveKind::SetPitch),
        };
        let d = *self.axis(axis);
        if kind != stop {
            self.axis(axis).pending = Some((kind, time));
            return false;
        }
        if d.pending.is_some() && !d.announced {
            self.axis(axis).pending = None;
            if self
                .angles
                .within_step(st.facing, st.pitch, pitches(st.flags, flags2))
            {
                return false;
            }
            self.message(out, flags2, set, st);
            return true;
        }
        self.message(out, flags2, stop, st);
        let d = self.axis(axis);
        d.announced = false;
        d.pending = None;
        true
    }

    fn axis(&mut self, axis: Axis) -> &mut DeferredStart {
        match axis {
            Axis::Turn => self.turn,
            Axis::Pitch => self.pitch,
        }
    }
}

/// What the stream's sends lend the mover sync (`0x5fbbc0`) a send runs as it goes: our
/// [`Player`] between the sends, and the sync itself, with the `World` lent where there is one.
pub(super) trait StreamHost {
    /// Our player, as the last send and its sync left it.
    fn player(&mut self) -> &mut Player;
    /// The mover sync at a send, its raises fired before the next send; with `halt` the input's
    /// halted bits clear first (`0x5f95e0`).
    fn sync(&mut self, halt: bool);
}

/// A bare [`Player`] drives no mover the sync could steer: its head returns at once (`0x5fbbed`).
impl StreamHost for Player {
    fn player(&mut self) -> &mut Player {
        self
    }

    fn sync(&mut self, _: bool) {}
}

/// One frame's stream, as `control` hands it to its sends ([`stream`]).
pub(super) struct StreamJob {
    pub(super) move_flags_now: MoveFlags,
    pub(super) pitch: f32,
    pub(super) arc: ArcEdges,
    /// The clock in seconds, and the movement clock in ms the update's events carry.
    pub(super) now: f32,
    pub(super) now_ms: u32,
    pub(super) transport: Option<TransportPose>,
    pub(super) skip: SkipClock,
}

/// The frame's statuses, taken at the stream's head.
struct Head {
    wire_flags: MoveFlags,
    flags2: u16,
    /// The frame's final status.
    post: WireStatus,
}

impl Head {
    fn of(
        player: &Player,
        move_flags_now: MoveFlags,
        pitch: f32,
        arc: &ArcEdges,
        transport: Option<TransportPose>,
    ) -> Self {
        let wow_pos = bevy_to_wow(player.pos);
        // `face_yaw` is unbounded; the reference sends [0, 2π), and vmangos drops a packet with
        // `|o| > 4π` unrelayed (`VerifyMovementInfo`, `GridDefines.h:203`), a stop included.
        let facing = player.face_yaw.rem_euclid(std::f32::consts::TAU);
        let wire_flags = move_flags_now & OUTBOUND_FLAG_MASK;
        let flags2 = player.move_flags2();
        // The jump tail, on every airborne packet: the take-off vertical speed and the horizontal
        // velocity frozen at take-off, in world XY.
        let wire_jump = wire_flags
            .intersects(move_flags::FALLING)
            .then_some(arc.jump);
        let post = WireStatus {
            flags: wire_flags,
            pos: wow_pos,
            facing,
            pitch,
            fall_time: arc.fall_time,
            jump: wire_jump,
            transport,
            time: None,
        };
        Self {
            wire_flags,
            flags2,
            post,
        }
    }
}

/// The acks `owed` run through the executor at `now` ([`ack_events`]) on a block standing where
/// `player` stands with the word it last sent, then [`stream`] over a bare [`Player`], its inputs
/// one by one.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn stream_self_movement(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    move_flags_now: MoveFlags,
    pitch: f32,
    mut arc: ArcEdges,
    now: f32,
    owed: &[OwedAck],
    transport: Option<TransportPose>,
    skip: SkipClock,
) -> bool {
    let now_ms = (now * 1000.0) as u32;
    if !owed.is_empty() {
        let [x, y, z] = bevy_to_wow(player.pos);
        player.driven.block.position = benilla_movement::math::Vec3::new(x, y, z);
        player.driven.block.flags = player.move_flags.bits();
    }
    let mut ran = ack_events(player, owed, now_ms);
    let sent = !ran.is_empty();
    ran.append(&mut arc.ran);
    arc.ran = ran;
    let streamed = stream(
        sender,
        player,
        StreamJob {
            move_flags_now,
            pitch,
            arc,
            now,
            now_ms,
            transport,
            skip,
        },
    );
    sent | streamed
}

/// `owed` queued on `player`'s mover at `time` in their order and run through the executor
/// (`0x6ef860`), each applied to the block and acked from the status it left: the messages sent.
#[cfg(test)]
pub(super) fn ack_events(player: &mut Player, owed: &[OwedAck], time: u32) -> Vec<Outgoing> {
    for &ack in owed {
        player.driven.queue.enqueue(super::move_queue::Queued {
            time,
            event: super::move_queue::MoveEvent::Server(ack),
        });
    }
    let mut ran = Vec::new();
    loop {
        let (mut out, stopped) = super::driven::run_queue(player, time);
        ran.append(&mut out);
        if !stopped {
            return ran;
        }
    }
}

/// Streams the update's messages in their order, each queued event's through the move sender
/// (`0x6ef860` -> `0x7413f0`) and each heartbeat (`0x6f0b4d`), then the step's landing, transport
/// and medium edges. Sends are fire-and-forget; updates `player`'s last-sent flags, facing and
/// pitch. Whether the stream itself sent a message past the update's, each of which set the
/// heartbeat's deadline as it went (`0x6e9b70` at `0x71f1d7`). Every packet carries the mover's
/// second word (`0x987153`) and `pitch`, which the status write gates (`0x4f4ed0`).
pub(super) fn stream(
    sender: &Sender<ClientCommand>,
    host: &mut impl StreamHost,
    job: StreamJob,
) -> bool {
    let StreamJob {
        move_flags_now,
        pitch,
        arc,
        now,
        now_ms,
        transport,
        skip,
    } = job;
    stream_skipped_time(sender, host.player(), skip);
    let head = Head::of(host.player(), move_flags_now, pitch, &arc, transport);
    finish(sender, host.player(), &head, arc, now, now_ms)
}

/// The move sender's memory on our [`Player`].
pub(super) fn memory(player: &mut Player) -> SendMemory<'_> {
    SendMemory {
        angles: &mut player.reported_angles,
        told_falling: &mut player.told_falling,
        turn: &mut player.deferred_turn,
        pitch: &mut player.deferred_pitch,
    }
}

/// One movement packet on the wire with status `st` (`0x71f0c0`), which vmangos relocates the
/// mover to (`HandleMoverRelocation`).
fn transmit(
    sender: &Sender<ClientCommand>,
    clock: &mut TransportClock,
    flags2: u16,
    kind: MoveKind,
    st: WireStatus,
) {
    let transport = clock.fill_mover(st.transport);
    if *benilla_session::net::CAST_TRACE {
        bevy::log::info!(
            "cast-trace: SEND move {:?} flags={:#x} pos=[{:.3},{:.3},{:.3}] o={:.3}",
            kind,
            st.flags,
            st.pos[0],
            st.pos[1],
            st.pos[2],
            st.facing
        );
    }
    super::move_trace::sent(kind, st.flags, flags2, st.pitch, st.facing, st.pos, st.time);
    let _ = sender.send(ClientCommand::Move {
        kind,
        flags: st.flags,
        flags2,
        pos: st.pos,
        orientation: st.facing,
        pitch: st.pitch,
        fall_time: st.fall_time,
        jump: st.jump,
        // Written only with ON_TRANSPORT: the rider's deck-local pose.
        transport,
        time: st.time,
    });
}

/// One movement packet with status `st`, recorded as it goes (`0x71f0c0`).
fn send_status(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    flags2: u16,
    kind: MoveKind,
    st: WireStatus,
) {
    transmit(sender, &mut player.transport_clock, flags2, kind, st);
    player.last_pos = st.pos;
    memory(player).record(&st, flags2);
}

/// A command the move sender reports sends a deferred turn, then pitch, start behind it
/// (`0x741557` -> `0x721c20`), with status `post`. Whether one went out.
fn flush_deferred(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    flags2: u16,
    post: WireStatus,
) -> bool {
    let mut out = Vec::new();
    let sent = memory(player).flush(&mut out, flags2, post);
    for o in out {
        if let Sent::Move(kind) = o.kind {
            transmit(sender, &mut player.transport_clock, flags2, kind, o.status);
            player.last_pos = o.status.pos;
        }
    }
    sent
}

/// One message the move sender sends by itself under a live server path (`0x7413f0` ->
/// `0x71f0c0`), with status `st`, which the send's path gate lets through (`0x71ef20` at
/// `0x71ef4b`, by `0x9904e0`). The deferred turn and pitch starts behind it (`0x741557` ->
/// `0x721c20`) are not on that list: the gate refuses each, so it goes unsent and unrecorded, with
/// no deadline, and its slot is cleared all the same (`0x721c55`, `0x721c8c`).
pub(super) fn send_on_live_path(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    flags2: u16,
    kind: MoveKind,
    st: WireStatus,
) {
    send_status(sender, player, flags2, kind, st);
    memory(player).drop_deferred();
}

/// The deferred turn and pitch starts past their wait at `now_ms` under a live server path,
/// dropped unsent as 12340's per-frame tick drops them (`0x6f14fd` -> `0x721b90`), the send's path
/// gate refusing each (`0x71ef4b`). The send stamps the facing, and the pitch where the block
/// swims, flies or always pitches, before that gate (`0x71f0ee`, `0x71f115`): `status` gives the
/// block's status then, read only when a start was dropped.
pub(super) fn expire_on_live_path(
    player: &mut Player,
    now_ms: u32,
    status: impl FnOnce(&Player) -> WireStatus,
) {
    if memory(player).expire_on_live_path(now_ms) {
        let st = status(&*player);
        let pitched = pitches(st.flags, player.move_flags2());
        player.reported_angles.stamp(st.facing, st.pitch, pitched);
    }
}

/// The stream past its acks: the update's messages in their order, then the step's own edges.
/// Whether it sent a message past the update's.
fn finish(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    head: &Head,
    arc: ArcEdges,
    now: f32,
    now_ms: u32,
) -> bool {
    let mut sent = false;
    let ArcEdges {
        landed,
        fall_time,
        fall_reset,
        change_transport,
        ran,
        sent_early,
        jumped_early,
        ..
    } = arc;
    let (wire_flags, flags2, post) = (head.wire_flags, head.flags2, head.post);
    let (wire_jump, transport) = (post.jump, post.transport);
    let prev = player.move_flags;
    let added = wire_flags & !prev;
    let removed = prev & !wire_flags;
    macro_rules! send_move {
        ($kind:expr) => {{
            send_status(sender, player, flags2, $kind, post);
            sent = true;
            sent |= flush_deferred(sender, player, flags2, post);
        }};
    }
    let updated = sent_early || !ran.is_empty();
    let jumped = jumped_early | send_ran(sender, player, ran);
    // The step's events (`0x6eb0b0`): the landing, else a transport change, then a fall reset.
    if landed {
        send_move!(MoveKind::FallLand);
    } else if change_transport {
        send_move!(MoveKind::ChangeTransport);
    }
    if fall_reset {
        send_move!(MoveKind::FallReset);
    }
    // `START_SWIM` (0xca) and `STOP_SWIM` (0xcb) go out the frame `SWIMMING` flips, enqueued by the
    // swim decision (`0x6ee940`). A take-off out of the water sends no STOP: the fall start clears
    // SWIMMING itself (`0x988370`), and the decision's stop arm runs only on a swimmer below the
    // leave depth (`0x730e83`).
    if added.intersects(move_flags::SWIMMING) {
        send_move!(MoveKind::StartSwim);
    } else if removed.intersects(move_flags::SWIMMING) && !jumped {
        send_move!(MoveKind::StopSwim);
    }
    // A root clears every direction bit in one event, whose handler sends one stop for the old
    // flags: `STOP` for a cleared forward or back, else `STOP_STRAFE` (`0x6eb0b0`, `0x6e9870`).
    const FB: MoveFlags = move_flags::FORWARD.union(move_flags::BACKWARD);
    const STRAFE: MoveFlags = move_flags::STRAFE_LEFT.union(move_flags::STRAFE_RIGHT);
    if added.intersects(move_flags::ROOT) && !landed {
        if removed.intersects(FB) {
            send_move!(MoveKind::Stop);
        } else if removed.intersects(STRAFE) {
            send_move!(MoveKind::StopStrafe);
        }
    }
    // A deferred start past its wait goes out by itself, the turn's first (`0x721b90`, from
    // `0x6f14fd`), on the movement clock its start was stored at.
    for which in [Axis::Turn, Axis::Pitch] {
        if let Some((kind, at)) = which.of(player).pending {
            if now_ms.wrapping_sub(at) > PITCH_DEFER_MS {
                which.of(player).pending = None;
                send_status(sender, player, flags2, kind, post);
                sent = true;
            }
        }
    }
    if sent || updated {
        player.last_heartbeat = now;
    }
    player.move_flags = wire_flags;
    player.wire_tail = WireTail {
        fall_time,
        jump: wire_jump,
        transport,
    };
    sent
}

/// The update's messages `ran` on the wire in their order, each as its event ran: a mover sync
/// a message runs (`0x74167a`, `0x7415ce`, `0x741659`) sends after it. Whether a jump went.
pub(super) fn send_ran(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    ran: Vec<Outgoing>,
) -> bool {
    let mut jumped = false;
    for o in ran {
        match o.kind {
            Sent::Move(kind) => {
                jumped |= kind == MoveKind::Jump;
                transmit(
                    sender,
                    &mut player.transport_clock,
                    o.flags2,
                    kind,
                    o.status,
                );
                player.last_pos = o.status.pos;
            }
            // An ack relocates us server-side, so it is a position report too; a teleport's
            // carries no status.
            Sent::Ack(ack) => {
                if ack.carries_status() {
                    let on = o.status.transport.map_or(0, |t| t.guid);
                    player.transport_clock.ride(on);
                }
                send_ack(
                    sender,
                    &mut player.transport_clock,
                    &ack,
                    (o.status.flags, o.flags2),
                    &AckPose::of_status(&o.status),
                );
                if ack.carries_status() {
                    player.last_pos = o.status.pos;
                }
            }
        }
    }
    jumped
}

/// The deferred axis of a full-speed turner or pitcher.
#[derive(Clone, Copy)]
enum Axis {
    Turn,
    Pitch,
}

impl Axis {
    fn of(self, player: &mut Player) -> &mut DeferredStart {
        match self {
            Self::Turn => &mut player.deferred_turn,
            Self::Pitch => &mut player.deferred_pitch,
        }
    }
}

/// The parts of a `MSG_MOVE_*` payload the stream derives each frame beyond flags, position and
/// facing: the fall clock, the jump quad and the deck pose.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct WireTail {
    fall_time: u32,
    jump: Option<JumpInfo>,
    transport: Option<TransportPose>,
}

/// One `MSG_MOVE_HEARTBEAT` now, off the stream's schedule, with this frame's live pose: the
/// reference's area-trigger check sends one ahead of `CMSG_AREATRIGGER` (`0x6dbf8e`, `0xee` into
/// `0x724e70`), so the server tests the claim against where we are. A possessed mover owns the
/// wire, and our body then sends nothing; nor does a mover not yet re-seated onto (`0x729010`).
pub(crate) fn heartbeat_now(sender: &Sender<ClientCommand>, player: &mut Player, now: f32) {
    if player.foreign_mover.is_some() || player.reseat {
        return;
    }
    let at = (player.pos, player.face_yaw);
    let (flags, tail) = (player.move_flags, player.wire_tail);
    send_now(sender, player, MoveKind::Heartbeat, flags, at, tail);
    player.last_heartbeat = now;
}

/// `CMSG_MOVE_CHNG_TRANSPORT` now, the mover put on a vehicle or off one by the server
/// (`0x6f0cd7`): `at` its place and facing in the world, `transport` those on the new one, under
/// its own modes. A mover not yet re-seated onto is at rest.
pub(crate) fn transport_changed(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    at: (bevy::math::Vec3, f32),
    transport: Option<TransportPose>,
) {
    let (moving, tail) = if player.reseat {
        (MoveFlags::empty(), WireTail::default())
    } else {
        (player.move_flags, player.wire_tail)
    };
    let mut flags = moving | player.modes.wire_flags();
    flags.set(move_flags::ON_TRANSPORT, transport.is_some());
    let tail = WireTail { transport, ..tail };
    send_now(sender, player, MoveKind::ChangeTransport, flags, at, tail);
}

/// `CMSG_MOVE_CHNG_TRANSPORT` now, a monster move having forced the mover onto a deck or off one
/// (`0x6f0cd7` -> `0x71f0c0`), with its block's status `st`.
pub(super) fn transport_forced(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    st: WireStatus,
) {
    let flags2 = player.move_flags2();
    send_status(sender, player, flags2, MoveKind::ChangeTransport, st);
}

/// What a swim stop on the mover's block (`0x98bff0`) leaves of a status `word` the walk wrote, as
/// 12340's message builds the word from the block after it: SWIMMING and the climb bits gone
/// (`0x98c001`, `0x98c00c`), the pitch bits too unless `ALWAYS_ALLOW_PITCHING` keeps them
/// (`0x98bffb`), and FALLING as the block holds it, a fall the stop started from rest included
/// (`0x98c02a` -> `0x988370`, `0x9883a0`).
pub(crate) fn swim_stopped_word(
    word: MoveFlags,
    b: &benilla_movement::block::MoveBlock,
    flags2: u16,
) -> MoveFlags {
    let mut w = word;
    w.remove(move_flags::SWIMMING | move_flags::ASCENDING | move_flags::DESCENDING);
    if flags2 & benilla_protocol::messages::FLAG2_ALWAYS_ALLOW_PITCHING == 0 {
        w.remove(move_flags::PITCH_UP | move_flags::PITCH_DOWN);
    }
    w.set(
        move_flags::FALLING,
        b.flags & benilla_movement::flags::FALLING != 0,
    );
    w
}

/// The fall's tail a status carries from block `b` while it falls (`0x71f0c0`): its clock and the
/// jump's speeds and direction; none on the ground.
pub(crate) fn fall_tail_of(b: &benilla_movement::block::MoveBlock) -> (u32, Option<JumpInfo>) {
    if b.flags & benilla_movement::flags::FALLING == 0 {
        return (0, None);
    }
    (
        b.fall_time_ms,
        Some(JumpInfo {
            zspeed: b.fall_velocity,
            cos_angle: b.move_dir_2d.x,
            sin_angle: b.move_dir_2d.y,
            xy_speed: b.current_speed,
        }),
    )
}

impl Player {
    /// The mover's last word and tail after a swim stop on its block that sent nothing (the
    /// boarding's, `0x6ec717`), so the next message carries the block's word: [`swim_stopped_word`],
    /// and a fall's tail from the block ([`fall_tail_of`]).
    pub(crate) fn take_swim_stop_word(&mut self) {
        let b = self.driven.block;
        self.move_flags = swim_stopped_word(self.move_flags, &b, self.move_flags2());
        let (fall_time, jump) = fall_tail_of(&b);
        self.wire_tail.fall_time = fall_time;
        self.wire_tail.jump = jump;
    }
}

/// One status of the mover now, off the stream's schedule.
fn send_now(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    kind: MoveKind,
    flags: MoveFlags,
    (pos, facing): (bevy::math::Vec3, f32),
    tail: WireTail,
) {
    let pos = bevy_to_wow(pos);
    let facing = facing.rem_euclid(std::f32::consts::TAU);
    let pitch = player.wire_pitch();
    let flags2 = player.move_flags2();
    super::move_trace::sent(kind, flags, flags2, pitch, facing, pos, None);
    let _ = sender.send(ClientCommand::Move {
        kind,
        flags,
        flags2,
        pos,
        orientation: facing,
        pitch,
        fall_time: tail.fall_time,
        jump: tail.jump,
        transport: player.transport_clock.fill_mover(tail.transport),
        time: None,
    });
    player.last_pos = pos;
    let pitched = pitches(flags, flags2);
    player.reported_angles.stamp(facing, pitch, pitched);
    player.told_falling = flags.intersects(move_flags::FALLING);
}

/// `CMSG_MOVE_TIME_SKIPPED`: the milliseconds the mover advanced through without integrating. The
/// reference's common senders are its no-geometry pair, time with no world to resolve against,
/// which is our settle hold; its long-frame site has no counterpart, as we integrate a long frame
/// whole. Deviation: a hold is summed and sent once on release, without the send's
/// `[mgr+0x130] += lag` heartbeat push, because ours lasts seconds where the reference's lasts a
/// substep.
fn stream_skipped_time(sender: &Sender<ClientCommand>, player: &mut Player, skip: SkipClock) {
    // A refused send drops its time (`0x717da9`, `0x717db6`).
    if skip.refused {
        player.skipped_ms = 0.0;
        return;
    }
    if skip.held {
        player.skipped_ms += skip.dt * 1000.0;
        return;
    }
    // The update gives up a span past 250 ms whatever moves (`0x6f0a12`), and the send goes for
    // a mover off a live spline (`0x717d90`).
    player.skipped_ms += skip.skipped * 1000.0;
    // The release edge sends the whole hold in whole ms; the residue is dropped.
    let lag_ms = player.skipped_ms as u32;
    player.skipped_ms = 0.0;
    if lag_ms == 0 {
        return;
    }
    let Some(guid) = skip.mover else {
        return;
    };
    // The reference's builder sends only for the active mover; we name only the one we drive.
    super::move_trace::skipped_time(guid, lag_ms);
    let _ = sender.send(ClientCommand::MoveTimeSkipped { guid, lag_ms });
}

/// Sends one flag-less `MSG_MOVE_STOP` when the controller stops driving the avatar (free-fly),
/// as nothing else would clear the flags observers extrapolate from; a no-op once stopped.
pub(super) fn park_mover(sender: &Sender<ClientCommand>, player: &mut Player) {
    if player.move_flags.is_empty() {
        return;
    }
    let facing = player.face_yaw.rem_euclid(std::f32::consts::TAU);
    let pos = bevy_to_wow(player.pos);
    player.last_pos = pos; // the park is a position report too
                           // The mover's second word goes out as held (`0x987153`), its pitch only where that word
                           // writes one (`0x4f4ed0`), as the flags are cleared.
    let flags2 = player.move_flags2();
    let pitch = if flags2 & ALWAYS_PITCHES != 0 {
        player.mover_pitch
    } else {
        0.0
    };
    super::move_trace::sent(
        MoveKind::Stop,
        MoveFlags::empty(),
        flags2,
        pitch,
        facing,
        pos,
        None,
    );
    let _ = sender.send(ClientCommand::Move {
        kind: MoveKind::Stop,
        flags: MoveFlags::empty(),
        flags2,
        pos,
        orientation: facing,
        pitch,
        fall_time: 0,
        jump: None,
        transport: None, // flags cleared → no transport tail written
        time: None,
    });
    player.move_flags = MoveFlags::empty();
    player.told_falling = false;
    player
        .reported_angles
        .stamp(facing, pitch, flags2 & ALWAYS_PITCHES != 0);
    player.wire_tail = WireTail::default();
}

/// The rider's deck-local pose for the `ON_TRANSPORT` tail, or `None` off a deck. `bevy_to_wow` is
/// a pure rotation, so it converts the local offset too; the local facing is `face_yaw - boat_yaw`.
pub(super) fn wire_transport(player: &Player) -> Option<TransportPose> {
    if let Some(seat) = &player.seat {
        return Some(seat.tail(player.face_yaw));
    }
    player.ride.as_ref().map(|r| {
        let local = bevy_to_wow(r.local_pos);
        TransportPose {
            guid: r.guid,
            pos: benilla_protocol::wire::Vector3d {
                x: local[0],
                y: local[1],
                z: local[2],
            },
            orientation: (player.face_yaw - r.boat_yaw).rem_euclid(std::f32::consts::TAU),
            seat: -1,
            time: Default::default(),
        }
    })
}

/// A forced speed or mode packet owed an ack, in the order the server sent it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum OwedAck {
    Speed(benilla_session::net::SpeedChangeMessage),
    /// A collision height the executor sets (`0x6f075f`) and acks (`0x6f077d`).
    Height(HeightGrant),
    /// A mode change, with the mode bits it flipped and their state before it, and the mover's
    /// second word before it.
    Mode {
        msg: benilla_session::net::MoveModeMessage,
        flipped: MoveFlags,
        before: MoveFlags,
        before2: u16,
    },
    /// A knockback, launched by the executor and acked from the status the launch left
    /// (`0x6f027e`).
    Knock(super::state::PendingKnockback),
    /// A teleport, applied at its receipt and echoed as the executor runs its event.
    Teleport(benilla_session::net::TeleportMessage),
    /// A time sync request on our player's movement, answered with its counter and its handler's
    /// time on the packet clock (`0x6ef370`; `0x6e9bb0` at `0x6f0638`, `0x6ed62b`).
    TimeSync {
        counter: u32,
        client_ms: u32,
        arrival: u64,
    },
}

impl OwedAck {
    /// A root's or unroot's ack (`0x74167a`) and a teleport's (`0x7415ce`) sync the mover as they
    /// go.
    fn syncs(&self) -> bool {
        matches!(self, Self::Mode { msg, .. } if msg.mode == benilla_protocol::MoveMode::Root)
            || matches!(self, Self::Teleport(_))
    }

    /// Whether its event re-picks the base over the word `flags` (`0x73ed10`): a teleport's, a
    /// root's and both gravity changes do (`0x73ef06`), a speed's while moving (`0x73ee14`), and no
    /// other mode's, the unroot's or the height's (`0x73ef11`); the knockback plays its fall
    /// (`0x73edab`).
    pub(super) fn repicks(&self, flags: u32) -> bool {
        use benilla_protocol::MoveMode as M;
        match self {
            Self::Speed(s) => crate::units::creature_anim::move_event::speed_repicks(s.kind, flags),
            Self::Mode { msg, .. } => match msg.mode {
                M::Root => msg.apply,
                M::DisableGravity => true,
                M::WaterWalk | M::Hover | M::FeatherFall | M::CanFly | M::SwimFlyTransition => {
                    false
                }
            },
            Self::Teleport(_) => true,
            Self::Height(_) | Self::Knock(_) | Self::TimeSync { .. } => false,
        }
    }

    /// Its place in the wire order ([`crate::net::ForcedMoveArrivals`]).
    pub(super) fn arrival(&self) -> u64 {
        match self {
            Self::Speed(s) => s.arrival,
            Self::Height(h) => h.arrival,
            Self::Mode { msg, .. } => msg.arrival,
            Self::Knock(k) => k.arrival,
            Self::Teleport(t) => t.arrival,
            Self::TimeSync { arrival, .. } => *arrival,
        }
    }

    /// Whether its message carries the mover's status: a teleport's echo and a time sync's answer
    /// carry none.
    pub(super) fn carries_status(&self) -> bool {
        !matches!(self, Self::Teleport(_) | Self::TimeSync { .. })
    }
}

/// `SMSG_MOVE_SET_COLLISION_HGT` for a unit, queued as its own move event (`0x730be9` ->
/// `0x6ee760`, event `0x3a`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HeightGrant {
    pub(crate) guid: u64,
    pub(crate) counter: u32,
    pub(crate) height: f32,
    /// Its place among the frame's forced-move packets ([`crate::net::ForcedMoveArrivals`]).
    pub(crate) arrival: u64,
}

/// Each ack's flags: `flags` with the mode changes of every later packet taken back, as each
/// event is applied and acked (`0x7413f0`) before the next runs.
fn ack_flags(owed: &[OwedAck], flags: MoveFlags) -> Vec<MoveFlags> {
    let mut out = vec![MoveFlags::empty(); owed.len()];
    let mut live = flags;
    for (slot, ack) in out.iter_mut().zip(owed).rev() {
        *slot = live;
        if let OwedAck::Mode {
            flipped, before, ..
        } = *ack
        {
            live = live & !flipped | before & flipped;
        }
    }
    out
}

/// Each ack's second word: the frame's final `flags2` with every later event's change taken back,
/// as the swim-to-fly event sets or clears its bit (`0x6ed68d`, `0x6ed6b2`) and acks before the
/// next event runs.
fn ack_flags2(owed: &[OwedAck], flags2: u16) -> Vec<u16> {
    let mut out = vec![0; owed.len()];
    let mut live = flags2;
    for (slot, ack) in out.iter_mut().zip(owed).rev() {
        *slot = live;
        if let OwedAck::Mode { before2, .. } = *ack {
            live = before2;
        }
    }
    out
}

/// The live status every ack of a frame shares but its flags.
pub(super) struct AckPose {
    pub(super) pos: [f32; 3],
    pub(super) orientation: f32,
    pub(super) pitch: f32,
    pub(super) fall_time: u32,
    pub(super) jump: Option<JumpInfo>,
    pub(super) transport: Option<TransportPose>,
}

impl AckPose {
    /// A world pose `pos` (Bevy) and `facing`, normalized as the wire takes them.
    pub(super) fn of(
        pos: bevy::prelude::Vec3,
        facing: f32,
        pitch: f32,
        fall_time: u32,
        jump: Option<JumpInfo>,
        transport: Option<TransportPose>,
    ) -> Self {
        Self {
            pos: bevy_to_wow(pos),
            orientation: facing.rem_euclid(std::f32::consts::TAU),
            pitch,
            fall_time,
            jump,
            transport,
        }
    }

    /// The pose a message's status `st` carries.
    fn of_status(st: &WireStatus) -> Self {
        Self {
            pos: st.pos,
            orientation: st.facing,
            pitch: st.pitch,
            fall_time: st.fall_time,
            jump: st.jump,
            transport: st.transport,
        }
    }
}

/// The outbound flag word of the movement block's `bits`, as the stream sends it.
pub(super) fn outbound_flags(bits: u32, on_transport: bool) -> MoveFlags {
    let mut f = MoveFlags::from_bits(bits & !0x200);
    if on_transport {
        f |= move_flags::ON_TRANSPORT;
    }
    f & OUTBOUND_FLAG_MASK
}

fn send_ack(
    sender: &Sender<ClientCommand>,
    clock: &mut TransportClock,
    ack: &OwedAck,
    (flags, flags2): (MoveFlags, u16),
    pose: &AckPose,
) {
    // A teleport's echo and a time sync carry no status, so fill nothing.
    let transport = if ack.carries_status() {
        clock.fill(pose.transport)
    } else {
        None
    };
    let _ = sender.send(match *ack {
        OwedAck::Speed(s) => ClientCommand::ForceSpeedAck {
            kind: s.kind,
            guid: s.guid,
            counter: s.counter,
            speed: s.speed,
            flags,
            flags2,
            pos: pose.pos,
            orientation: pose.orientation,
            pitch: pose.pitch,
            fall_time: pose.fall_time,
            jump: pose.jump,
            transport,
        },
        OwedAck::Height(h) => ClientCommand::CollisionHeightAck {
            guid: h.guid,
            counter: h.counter,
            height: h.height,
            flags,
            flags2,
            pos: pose.pos,
            orientation: pose.orientation,
            pitch: pose.pitch,
            fall_time: pose.fall_time,
            jump: pose.jump,
            transport,
        },
        OwedAck::Mode { msg, .. } => ClientCommand::MoveModeAck {
            guid: msg.guid,
            counter: msg.counter,
            mode: msg.mode,
            apply: msg.apply,
            flags,
            flags2,
            pos: pose.pos,
            orientation: pose.orientation,
            pitch: pose.pitch,
            fall_time: pose.fall_time,
            jump: pose.jump,
            transport,
        },
        // The echo is the whole handshake: vmangos relocates us only when it lands
        // (`ExecuteTeleportNear`, `MovementHandler.cpp:237`).
        OwedAck::Teleport(t) => ClientCommand::TeleportAck {
            guid: t.guid,
            counter: t.counter,
        },
        OwedAck::TimeSync {
            counter, client_ms, ..
        } => {
            super::move_trace::time_sync(counter, client_ms);
            ClientCommand::TimeSyncResp { counter, client_ms }
        }
        OwedAck::Knock(k) => ClientCommand::KnockBackAck {
            guid: k.guid,
            counter: k.counter,
            launch: k.launch,
            flags,
            flags2,
            pos: pose.pos,
            orientation: pose.orientation,
            pitch: pose.pitch,
            transport,
        },
    });
}

/// Acks changes to a body other than the mover, our own while a vehicle or a possessed unit
/// moves, from that body's own status (`0x71eff7`): its `modes` word and second word, its world
/// pose and facing, and its passenger tail while seated. An ack skips the may-send gate
/// (`0x71efc9`-`0x71efd4`).
pub(super) fn ack_body(
    sender: &Sender<ClientCommand>,
    clock: &mut TransportClock,
    owed: &[OwedAck],
    modes: MoveFlags,
    flags2: u16,
    pos: bevy::prelude::Vec3,
    yaw: f32,
    tail: Option<TransportPose>,
) {
    let flags = if tail.is_some() {
        modes | move_flags::ON_TRANSPORT
    } else {
        modes
    };
    let pose = AckPose::of(pos, yaw, 0.0, 0, None, tail);
    let words = ack_flags(owed, flags)
        .into_iter()
        .zip(ack_flags2(owed, flags2));
    for (ack, words) in owed.iter().zip(words) {
        send_ack(sender, clock, ack, words, &pose);
    }
}

/// Acks forced speed changes and mode grants on a frame the controller does not drive (a server
/// spline, a fear, a mover hand-off), as the reference's per-mover drain acks whoever drives.
/// Unacked, vmangos enforces a speed change after 4 s, counts the miss for anticheat and holds the
/// graveyard repop (`Player.cpp:1332`). The payload is the parked status: our last reported flags
/// with the modes as they now stand, the airborne pair dropped as no arc runs.
/// A root's, an unroot's or a teleport's ack syncs the mover through `host` as it goes, ahead of
/// the next ack.
pub(super) fn ack_undriven(
    sender: &Sender<ClientCommand>,
    host: &mut impl StreamHost,
    owed: &[OwedAck],
) {
    if owed.is_empty() {
        return;
    }
    let player = host.player();
    let transport = wire_transport(player);
    let on = transport.map_or(0, |t| t.guid);
    let flying = if player.flying {
        move_flags::FLYING
    } else {
        MoveFlags::empty()
    };
    let mut flags = player.move_flags
        & OUTBOUND_FLAG_MASK
        & !(move_flags::FALLING | move_flags::FALLING_FAR | super::state::MoveModes::WIRE_BITS)
        | player.modes.wire_flags()
        | flying;
    if transport.is_none() {
        flags &= !move_flags::ON_TRANSPORT; // flag and tail travel together
    }
    let pose = AckPose {
        pos: bevy_to_wow(player.pos),
        orientation: player.face_yaw.rem_euclid(std::f32::consts::TAU),
        pitch: player.wire_pitch(),
        fall_time: 0,
        jump: None,
        transport: transport.filter(|_| flags.intersects(move_flags::ON_TRANSPORT)),
    };
    let words: Vec<_> = ack_flags(owed, flags)
        .into_iter()
        .zip(ack_flags2(owed, player.move_flags2()))
        .collect();
    for (ack, words) in owed.iter().zip(words) {
        let player = host.player();
        if ack.carries_status() {
            player.transport_clock.ride(on);
        }
        send_ack(sender, &mut player.transport_clock, ack, words, &pose);
        if ack.carries_status() {
            host.player().reported_angles.stamp(
                pose.orientation,
                pose.pitch,
                pitches(words.0, words.1),
            );
            host.player().told_falling = words.0.intersects(move_flags::FALLING);
        }
        if ack.syncs() {
            host.sync(matches!(ack, OwedAck::Teleport(_)));
        }
    }
}

#[cfg(test)]
mod tests {
    fn no_skip() -> SkipClock {
        SkipClock {
            dt: 0.0,
            skipped: 0.0,
            held: false,
            mover: None,
            refused: false,
        }
    }

    use super::*;
    use std::f32::consts::TAU;

    /// A heartbeat carries the ridden transport's clock, not its own time (`0x987140`), and the
    /// first report after a change of transport the value before it too.
    #[test]
    fn a_heartbeat_on_a_deck_carries_the_decks_clock() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default();
        player.transport_clock.transport_updated(0x10, 1_000);
        player.transport_clock.transport_updated(0x20, 7_000);
        let beat = |player: &mut Player, guid: u64| {
            player.wire_tail.transport = Some(TransportPose {
                guid,
                pos: benilla_protocol::wire::Vector3d {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                orientation: 0.0,
                seat: -1,
                time: Default::default(),
            });
            heartbeat_now(&tx, player, 0.0);
            let Ok(ClientCommand::Move { transport, .. }) = rx.try_recv() else {
                panic!("no heartbeat");
            };
            let t = transport.expect("the deck's block").time;
            (t.now, t.previous)
        };
        assert_eq!(beat(&mut player, 0x10), (1_000, None));
        player.transport_clock.transport_updated(0x10, 1_500);
        assert_eq!(beat(&mut player, 0x10), (1_500, None));
        assert_eq!(beat(&mut player, 0x20), (7_000, Some(1_500)));
        assert_eq!(beat(&mut player, 0x20), (7_000, None));
    }

    /// `0x6f0a12`: a mover that runs reports what a long frame skipped; a standing one is no mover.
    #[test]
    fn a_long_frame_reports_the_time_the_update_gave_up_moving_or_not() {
        const MOVER: u64 = 0x2a;
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default();
        let long = || SkipClock {
            dt: 4.0,
            skipped: 3.75,
            held: false,
            mover: Some(MOVER),
            refused: false,
        };
        // The update gives up the span past 250 ms whatever moves (`0x6f0a12`).
        stream_skipped_time(&tx, &mut player, long());
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::MoveTimeSkipped {
                guid: MOVER,
                lag_ms: 3750
            })
        ));
    }

    /// `0x717d90` refuses a send while a spline runs without `0x400` (`0x717da9`) or on a
    /// transport (`0x717db6`): the long frame's skipped time goes nowhere.
    #[test]
    fn a_refused_time_skip_sends_nothing() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default();
        stream_skipped_time(
            &tx,
            &mut player,
            SkipClock {
                dt: 4.0,
                skipped: 3.75,
                held: false,
                mover: Some(0x2a),
                refused: true,
            },
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_settle_hold_reports_its_skipped_milliseconds_once_on_release() {
        const MOVER: u64 = 0x0000_0000_0000_002a;
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default();
        let held = |dt: f32| SkipClock {
            dt,
            skipped: 0.0,
            held: true,
            mover: Some(MOVER),
            refused: false,
        };
        let released = || SkipClock {
            dt: 0.016,
            skipped: 0.0,
            held: false,
            mover: Some(MOVER),
            refused: false,
        };
        // Four held frames, 0.5 s in all.
        for _ in 0..3 {
            stream_skipped_time(&tx, &mut player, held(0.1));
        }
        stream_skipped_time(&tx, &mut player, held(0.2));
        assert!(
            rx.try_recv().is_err(),
            "a hold in progress sends nothing — the reference's own captures show one packet per \
             skip, not one per frame"
        );
        stream_skipped_time(&tx, &mut player, released());
        match rx.try_recv().expect("the release edge reports") {
            ClientCommand::MoveTimeSkipped { guid, lag_ms } => {
                assert_eq!(guid, MOVER, "the packet names the mover we were driving");
                assert_eq!(lag_ms, 500, "0.1+0.1+0.1+0.2 s of un-integrated simulation");
            }
            other => panic!("expected MoveTimeSkipped, got {other:?}"),
        }
        stream_skipped_time(&tx, &mut player, released());
        assert!(
            rx.try_recv().is_err(),
            "the report is an edge; a running mover skips nothing and says nothing"
        );
    }

    #[test]
    fn wire_orientation_is_normalized_into_0_2pi() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            face_yaw: 100.0, // ~15.9 turns, far past vmangos's 4π bound
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD,
            0.0,
            ArcEdges {
                landed: true,
                fall_time: 0,
                ..Default::default()
            },
            0.0,
            &[],
            None,
            no_skip(),
        );

        let ClientCommand::Move { orientation, .. } = rx
            .try_recv()
            .expect("the landing carries the frame's status")
        else {
            panic!("expected a Move command");
        };
        assert!(
            (0.0..TAU).contains(&orientation),
            "orientation must be normalized into [0, 2π), got {orientation}"
        );
        assert!(
            (orientation - 100.0_f32.rem_euclid(TAU)).abs() < 1e-4,
            "the wrap preserves the angle (100 mod 2π): got {orientation}"
        );
    }

    #[test]
    fn fall_land_reports_the_accumulated_fall_time() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default(); // airborne_since already cleared, as on a landing frame
        stream_self_movement(
            &tx,
            &mut player,
            MoveFlags::empty(),
            // grounded: no FALLING on the land packet itself
            0.0,
            ArcEdges {
                landed: true,
                fall_time: 1700,
                ..Default::default()
            },
            // 1.7 s of fall, past vmangos's 1229 ms fall-damage gate
            0.0,
            &[],
            None,
            no_skip(),
        );

        let ClientCommand::Move {
            kind, fall_time, ..
        } = rx.try_recv().expect("a FALL_LAND is sent on landing")
        else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::FallLand);
        assert_eq!(
            fall_time, 1700,
            "the FALL_LAND carries the accumulated fall time, not a cleared clock"
        );
    }

    /// One idle frame at `pos`.
    fn idle_frame(tx: &Sender<ClientCommand>, player: &mut Player, pos: bevy::prelude::Vec3) {
        player.pos = pos;
        stream_self_movement(
            tx,
            player,
            player.move_flags,
            0.0,
            ArcEdges {
                landed: false,
                fall_time: 0,
                ..Default::default()
            },
            0.0,
            &[],
            None,
            no_skip(),
        );
    }

    #[test]
    fn the_reconcile_never_fires_while_the_body_is_in_motion() {
        let (tx, rx) = crossbeam_channel::unbounded();
        for flags in [move_flags::FORWARD, move_flags::FALLING] {
            let mut player = Player {
                move_flags: flags, // already streaming this state: no transition this frame
                ..Default::default()
            };
            idle_frame(&tx, &mut player, bevy::prelude::Vec3::new(9.0, 9.0, 9.0));
            assert!(
                rx.try_recv().is_err(),
                "moving ({flags:#x}): the position rides the movement stream, not a reconcile"
            );
        }
    }

    #[test]
    fn park_mover_flushes_a_stop_and_clears_stale_flags() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD,
            face_yaw: -3.0, // negative: must still go out normalized
            ..Default::default()
        };
        park_mover(&tx, &mut player);

        let ClientCommand::Move {
            flags, orientation, ..
        } = rx
            .try_recv()
            .expect("a Stop is flushed when flags were stale")
        else {
            panic!("expected a Move command");
        };
        assert!(flags.is_empty(), "the parked Stop clears the move-flags");
        assert!(
            (0.0..TAU).contains(&orientation),
            "the parked facing is normalized into [0, 2π), got {orientation}"
        );
        assert!(
            player.move_flags.is_empty(),
            "bookkeeping is zeroed after parking"
        );
    }

    #[test]
    fn a_speed_change_is_acked_while_not_driving() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let ack = benilla_session::net::SpeedChangeMessage {
            guid: 7,
            kind: benilla_protocol::SpeedKind::Run,
            counter: 3,
            speed: 3.5,
            arrival: 1,
        };
        let ack = OwedAck::Speed(ack);

        // A spline ride reporting FORWARD, off any deck, with a stale ON_TRANSPORT bit.
        let mut player = Player {
            move_flags: move_flags::FORWARD | move_flags::FALLING | move_flags::ON_TRANSPORT,
            face_yaw: -1.0,
            ..Default::default()
        };
        ack_undriven(&tx, &mut player, &[ack]);
        let Ok(ClientCommand::ForceSpeedAck {
            counter,
            speed,
            flags,
            orientation,
            transport,
            jump,
            ..
        }) = rx.try_recv()
        else {
            panic!("the change is acked");
        };
        assert_eq!((counter, speed), (3, 3.5), "the ack echoes the change");
        assert_eq!(
            flags,
            move_flags::FORWARD,
            "FORWARD kept; FALLING and a tailless ON_TRANSPORT dropped"
        );
        assert!(transport.is_none() && jump.is_none());
        assert!((0.0..TAU).contains(&orientation));
        assert!(rx.try_recv().is_err(), "one ack per change");

        // In a vehicle seat: the tail the server gave us, seat and all.
        let seat_tail = TransportPose {
            guid: 0x20,
            pos: benilla_protocol::wire::Vector3d {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            orientation: 0.0,
            seat: 1,
            time: Default::default(),
        };
        let mut player = Player {
            seat: Some(crate::player::SeatHold {
                pose: seat_tail,
                yaw: 1.0,
                fixed: false,
            }),
            face_yaw: 1.0,
            ..Default::default()
        };
        assert_eq!(wire_transport(&player), Some(seat_tail));
        // Turned on the seat, its place there turns with it.
        player.face_yaw = 1.5;
        let turned = wire_transport(&player).expect("still seated");
        assert!((turned.orientation - 0.5).abs() < 1.0e-6, "{turned:?}");

        // On a deck.
        let mut player = Player {
            move_flags: move_flags::ON_TRANSPORT,
            ride: Some(super::super::state::PlayerRide {
                entity: bevy::ecs::entity::Entity::PLACEHOLDER,
                guid: 0x1F,
                local_pos: bevy::math::Vec3::ZERO,
                boat_yaw: 0.0,
            }),
            ..Default::default()
        };
        ack_undriven(&tx, &mut player, &[ack]);
        let Ok(ClientCommand::ForceSpeedAck {
            flags, transport, ..
        }) = rx.try_recv()
        else {
            panic!("the change is acked");
        };
        assert_eq!(flags, move_flags::ON_TRANSPORT);
        assert_eq!(transport.map(|t| t.guid), Some(0x1F));
    }

    /// The acks a frame owes, as `(is_speed, flags)` in send order.
    fn sent_acks(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<(bool, MoveFlags)> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::ForceSpeedAck { flags, .. } => Some((true, flags)),
                ClientCommand::MoveModeAck { flags, .. } => Some((false, flags)),
                _ => None,
            })
            .collect()
    }

    /// A run-speed change and a can-fly grant or revoke in one frame, in `speed_first` wire order:
    /// the owed acks, and the can-fly bit before the frame and at its end.
    fn speed_and_can_fly(speed_first: bool, grant: bool) -> (Vec<OwedAck>, MoveFlags, MoveFlags) {
        let (speed_at, mode_at) = if speed_first { (1, 2) } else { (2, 1) };
        let speed = OwedAck::Speed(benilla_session::net::SpeedChangeMessage {
            guid: 7,
            kind: benilla_protocol::SpeedKind::Run,
            counter: 1,
            speed: 14.0,
            arrival: speed_at,
        });
        let before = if grant {
            MoveFlags::empty()
        } else {
            move_flags::CAN_FLY
        };
        let mode = OwedAck::Mode {
            msg: benilla_session::net::MoveModeMessage {
                guid: 7,
                counter: 2,
                mode: benilla_protocol::MoveMode::CanFly,
                apply: grant,
                arrival: mode_at,
            },
            flipped: move_flags::CAN_FLY,
            before,
            before2: 0,
        };
        let owed = if speed_first {
            vec![speed, mode]
        } else {
            vec![mode, speed]
        };
        (owed, before, before ^ move_flags::CAN_FLY)
    }

    /// Each event is acked from the status it left before the executor takes the next
    /// (`0x6ef870`), so a speed ack ahead of a can-fly change carries the can-fly bit as it was.
    #[test]
    fn each_ack_carries_the_modes_its_own_packet_left() {
        for (speed_first, grant) in [(true, true), (false, true), (true, false), (false, false)] {
            let (owed, before, after) = speed_and_can_fly(speed_first, grant);
            let expected = if speed_first {
                vec![(true, before), (false, after)]
            } else {
                vec![(false, after), (true, after)]
            };

            let (tx, rx) = crossbeam_channel::unbounded();
            let mut player = Player {
                move_flags: before,
                ..Default::default()
            };
            stream_self_movement(
                &tx,
                &mut player,
                after,
                0.0,
                ArcEdges {
                    landed: false,
                    fall_time: 0,
                    ..Default::default()
                },
                0.0,
                &owed,
                None,
                no_skip(),
            );
            assert_eq!(
                sent_acks(&rx),
                expected,
                "driven, speed first {speed_first}, grant {grant}"
            );

            // Undriven, the parked status holds the modes as they now stand.
            let mut player = Player {
                move_flags: before,
                modes: super::super::state::MoveModes {
                    can_fly: grant,
                    ..Default::default()
                },
                ..Default::default()
            };
            ack_undriven(&tx, &mut player, &owed);
            assert_eq!(
                sent_acks(&rx),
                expected,
                "undriven, speed first {speed_first}, grant {grant}"
            );
        }
    }

    #[test]
    fn a_knockback_acks_and_sends_no_jump() {
        let (tx, rx) = crossbeam_channel::unbounded();
        // Mid-launch, the arc seeded from the quad below: Bevy −Z is WoW +X (north), so a 25 yd/s
        // push north is `horiz_vel.z = −25`.
        let launch = benilla_protocol::JumpInfo {
            zspeed: -12.0,
            cos_angle: 1.0,
            sin_angle: 0.0,
            xy_speed: 25.0,
        };
        let mut player = Player {
            horiz_vel: bevy::prelude::Vec3::new(0.0, 0.0, -25.0),
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FALLING,
            0.0,
            ArcEdges {
                landed: false,
                fall_time: 0,
                ..Default::default()
            },
            0.0,
            &[OwedAck::Knock(super::super::state::PendingKnockback {
                guid: 0x1234,
                counter: 7,
                launch,
                arrival: 1,
            })],
            None,
            no_skip(),
        );

        let ClientCommand::KnockBackAck {
            guid,
            counter,
            launch: acked,
            flags,
            ..
        } = rx.try_recv().expect("the launch owes an ack")
        else {
            panic!("expected the knockback ack first");
        };
        assert_eq!((guid, counter), (0x1234, 7), "the counter must be echoed");
        assert_eq!(
            acked, launch,
            "the four floats go back bit-for-bit — vmangos matches them within 0.01 before it will \
             relay the knockback to anyone"
        );
        assert!(
            flags.intersects(move_flags::FALLING),
            "the ack's MovementInfo must carry FALLING, or the jump tail it needs is never written"
        );

        for extra in rx.try_iter() {
            if let ClientCommand::Move { kind, .. } = extra {
                assert_ne!(
                    kind,
                    MoveKind::Jump,
                    "a knockback must not put MSG_MOVE_JUMP on the wire — instant \
                     CHEAT_TYPE_OVERSPEED_JUMP, and the reference's jump arm is a different drain arm"
                );
            }
        }
    }

    #[test]
    fn two_knockbacks_in_one_frame_ack_both_in_order() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let launch = |cos_angle| benilla_protocol::JumpInfo {
            zspeed: -9.5,
            cos_angle,
            sin_angle: 0.0,
            xy_speed: 2.0,
        };
        let knock = |counter, cos| super::super::state::PendingKnockback {
            guid: 0x405,
            counter,
            launch: launch(cos),
            arrival: counter as u64,
        };
        let mut player = Player::default();
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FALLING,
            0.0,
            ArcEdges {
                landed: false,
                fall_time: 0,
                ..Default::default()
            },
            0.0,
            &[
                OwedAck::Knock(knock(107, 1.0)),
                OwedAck::Knock(knock(108, -1.0)),
            ],
            None,
            no_skip(),
        );
        let acked: Vec<(u32, f32)> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::KnockBackAck {
                    counter, launch, ..
                } => Some((counter, launch.cos_angle)),
                _ => None,
            })
            .collect();
        assert_eq!(
            acked,
            vec![(107, 1.0), (108, -1.0)],
            "each knockback owes its own ack, echoing its own counter and launch, in arrival order"
        );
    }

    /// A frame's acks as `(kind, flags, x position)` in send order: `s` speed, `m` mode, `k`
    /// knockback.
    fn sent_with_pose(
        rx: &crossbeam_channel::Receiver<ClientCommand>,
    ) -> Vec<(char, MoveFlags, f32)> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::ForceSpeedAck { flags, pos, .. } => Some(('s', flags, pos[0])),
                ClientCommand::MoveModeAck { flags, pos, .. } => Some(('m', flags, pos[0])),
                ClientCommand::KnockBackAck { flags, pos, .. } => Some(('k', flags, pos[0])),
                ClientCommand::CollisionHeightAck { flags, pos, .. } => Some(('h', flags, pos[0])),
                _ => None,
            })
            .collect()
    }

    /// One frame's knockback beside a speed change or a can-fly grant, in `knock_first` wire
    /// order, run at one time on a standing body at WoW x 10, which the launch leaves falling.
    fn knock_frame(knock_first: bool, other: OwedAck) -> Vec<(char, MoveFlags, f32)> {
        let (knock_at, other_at) = if knock_first { (1, 2) } else { (2, 1) };
        let other = match other {
            OwedAck::Speed(s) => OwedAck::Speed(benilla_session::net::SpeedChangeMessage {
                arrival: other_at,
                ..s
            }),
            OwedAck::Mode {
                msg,
                flipped,
                before,
                before2,
            } => OwedAck::Mode {
                msg: benilla_session::net::MoveModeMessage {
                    arrival: other_at,
                    ..msg
                },
                flipped,
                before,
                before2,
            },
            OwedAck::Height(h) => OwedAck::Height(HeightGrant {
                arrival: other_at,
                ..h
            }),
            k => k,
        };
        let knock = OwedAck::Knock(super::super::state::PendingKnockback {
            guid: 7,
            counter: 9,
            launch: benilla_protocol::JumpInfo {
                zspeed: -8.0,
                cos_angle: 1.0,
                sin_angle: 0.0,
                xy_speed: 10.0,
            },
            arrival: knock_at,
        });
        let mut owed = vec![other, knock];
        owed.sort_by_key(OwedAck::arrival);
        let mode_bits = match other {
            OwedAck::Mode { flipped, .. } => flipped,
            _ => MoveFlags::empty(),
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            pos: benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]),
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FALLING | move_flags::FORWARD | mode_bits,
            0.0,
            ArcEdges {
                ..Default::default()
            },
            0.0,
            &owed,
            None,
            no_skip(),
        );
        sent_with_pose(&rx)
    }

    /// The executor runs one event at a time, the knockback's launch (`0x6e9ff0` at `0x6f027e`)
    /// among them, and acks each (`0x7413f0`) before it takes the next (`0x6ef870`): a speed
    /// change ahead of the knockback goes out first with the standing status, one after it
    /// follows the knockback's ack with the launch.
    #[test]
    fn a_knockback_acks_in_wire_order_beside_a_speed_change() {
        let speed = OwedAck::Speed(benilla_session::net::SpeedChangeMessage {
            guid: 7,
            kind: benilla_protocol::SpeedKind::Run,
            counter: 1,
            speed: 3.5,
            arrival: 0,
        });
        let launched = move_flags::FALLING | move_flags::FORWARD | move_flags::PENDING_STOP;
        assert_eq!(
            knock_frame(false, speed),
            vec![('s', MoveFlags::empty(), 10.0), ('k', launched, 10.0)],
            "speed first: the speed ack is pre-launch"
        );
        assert_eq!(
            knock_frame(true, speed),
            vec![('k', launched, 10.0), ('s', launched, 10.0)],
            "knockback first: the speed ack carries the launch"
        );
    }

    /// A collision height change is one event of the same queue (`0x6f075f`), acked with the full
    /// status (`0x6f077d` -> `0x7413f0`) in its wire place beside a knockback.
    #[test]
    fn a_collision_height_acks_in_wire_order_with_the_full_status() {
        let height = OwedAck::Height(HeightGrant {
            guid: 7,
            counter: 4,
            height: 3.25,
            arrival: 0,
        });
        let launched = move_flags::FALLING | move_flags::FORWARD | move_flags::PENDING_STOP;
        assert_eq!(
            knock_frame(false, height),
            vec![('h', MoveFlags::empty(), 10.0), ('k', launched, 10.0)]
        );
        assert_eq!(
            knock_frame(true, height),
            vec![('k', launched, 10.0), ('h', launched, 10.0)]
        );
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD,
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD,
            0.0,
            ArcEdges::default(),
            0.0,
            &[height],
            None,
            no_skip(),
        );
        let ack = rx
            .try_iter()
            .find_map(|c| match c {
                ClientCommand::CollisionHeightAck {
                    guid,
                    counter,
                    height,
                    flags,
                    ..
                } => Some((guid, counter, height, flags)),
                _ => None,
            })
            .expect("the height ack");
        assert_eq!(ack, (7, 4, 3.25, move_flags::FORWARD));
    }

    /// The same with a can-fly grant: each ack carries the mode bits as of its own event, the
    /// knockback's own ack without a grant the server sent after it, and without one before it,
    /// which the launch takes (`0x6e9ff0`).
    #[test]
    fn a_knockback_acks_in_wire_order_beside_a_mode_grant() {
        let grant = OwedAck::Mode {
            msg: benilla_session::net::MoveModeMessage {
                guid: 7,
                counter: 2,
                mode: benilla_protocol::MoveMode::CanFly,
                apply: true,
                arrival: 0,
            },
            flipped: move_flags::CAN_FLY,
            before: MoveFlags::empty(),
            before2: 0,
        };
        let launched = move_flags::FALLING | move_flags::FORWARD | move_flags::PENDING_STOP;
        assert_eq!(
            knock_frame(false, grant),
            vec![('m', move_flags::CAN_FLY, 10.0), ('k', launched, 10.0)],
            "grant first: the grant's ack is pre-launch with its bit, the launch takes it"
        );
        assert_eq!(
            knock_frame(true, grant),
            vec![
                ('k', launched, 10.0),
                ('m', launched | move_flags::CAN_FLY, 10.0)
            ],
            "knockback first: its ack has no can-fly bit yet, the grant's ack carries the launch"
        );
    }

    #[test]
    fn park_mover_is_a_noop_once_already_stopped() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default(); // move_flags == 0
        park_mover(&tx, &mut player);
        assert!(
            rx.try_recv().is_err(),
            "no Stop is sent when we were already reported stopped"
        );
    }

    /// A root grant acks first; its event then sends one stop for the cleared direction bits
    /// (`0x6e9870`): `STOP` for forward or back, else `STOP_STRAFE`, carrying the root; a still
    /// mover sends only the ack.
    #[test]
    fn a_root_acks_then_sends_one_stop_for_the_cleared_direction() {
        let root = OwedAck::Mode {
            msg: benilla_session::net::MoveModeMessage {
                guid: 7,
                counter: 1,
                mode: benilla_protocol::MoveMode::Root,
                apply: true,
                arrival: 1,
            },
            flipped: move_flags::ROOT,
            before: MoveFlags::empty(),
            before2: 0,
        };
        let fly = move_flags::FLYING | move_flags::CAN_FLY;
        let cases = [
            (
                move_flags::FORWARD | move_flags::STRAFE_LEFT,
                MoveFlags::empty(),
                Some(MoveKind::Stop),
            ),
            (
                move_flags::STRAFE_LEFT,
                MoveFlags::empty(),
                Some(MoveKind::StopStrafe),
            ),
            (move_flags::FORWARD | fly, fly, Some(MoveKind::Stop)),
            (fly, fly, None),
        ];
        for (before, kept, stop) in cases {
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut player = Player {
                move_flags: before,
                ..Default::default()
            };
            let now = move_flags::ROOT | kept;
            stream_self_movement(
                &tx,
                &mut player,
                now,
                0.0,
                ArcEdges::default(),
                0.0,
                &[root],
                None,
                no_skip(),
            );
            let out: Vec<_> = rx.try_iter().collect();
            assert!(
                matches!(out.first(), Some(ClientCommand::MoveModeAck { .. })),
                "{before:?}: the ack goes first"
            );
            let moves: Vec<_> = out[1..]
                .iter()
                .map(|c| match c {
                    ClientCommand::Move { kind, flags, .. } => (*kind, *flags),
                    _ => panic!("{before:?}: one ack only"),
                })
                .collect();
            assert_eq!(
                moves,
                stop.map(|k| (k, now)).into_iter().collect::<Vec<_>>(),
                "{before:?}"
            );
        }
    }

    /// A status at `facing` and `pitch` stamped `time` on the packet clock.
    fn st(flags: MoveFlags, facing: f32, pitch: f32, time: u32) -> WireStatus {
        WireStatus {
            flags,
            pos: [0.0; 3],
            facing,
            pitch,
            fall_time: 0,
            jump: None,
            transport: None,
            time: Some(time),
        }
    }

    /// An event the executor ran with the status its verb left; `None` for a heartbeat.
    type Ran = (Option<MoveEvent>, WireStatus);

    fn ev(event: MoveEvent, status: WireStatus) -> Ran {
        (Some(event), status)
    }

    /// One update's sends: each event `ran` through the move sender (`0x7413f0`) at its status's
    /// time, each heartbeat as it went, then the stream with the frame's final `flags`: each
    /// message's kind, facing and time.
    fn timeline(
        player: &mut Player,
        flags: MoveFlags,
        ran: Vec<Ran>,
        now: f32,
    ) -> Vec<(MoveKind, f32, Option<u32>)> {
        let flags2 = player.move_flags2();
        let mut out = Vec::new();
        let mut m = memory(player);
        for (e, st) in ran {
            match e {
                Some(e) => {
                    m.send_queued_event(&mut out, flags2, e, st, st.time.unwrap_or(0));
                }
                None => {
                    m.record(&st, flags2);
                    out.push(Outgoing {
                        kind: Sent::Move(MoveKind::Heartbeat),
                        status: st,
                        flags2,
                    });
                }
            }
        }
        let ran = out;
        let (tx, rx) = crossbeam_channel::unbounded();
        stream_self_movement(
            &tx,
            player,
            flags,
            0.0,
            ArcEdges {
                ran,
                ..Default::default()
            },
            now,
            &[],
            None,
            no_skip(),
        );
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::Move {
                    kind,
                    orientation,
                    time,
                    ..
                } => Some((kind, orientation, time)),
                _ => None,
            })
            .collect()
    }

    fn kinds(sends: &[(MoveKind, f32, Option<u32>)]) -> Vec<MoveKind> {
        sends.iter().map(|s| s.0).collect()
    }

    /// The executor sends each event it runs in queue order (`0x6ef860` at `0x6f0b58`), each
    /// message carrying its event's time (`0x71f0c0`): a start and a stop queued in one pass both
    /// go out, and two starts go in their call order with their call times.
    #[test]
    fn the_queued_events_go_out_in_call_order_with_their_times() {
        let fwd = move_flags::FORWARD;
        let out = timeline(
            &mut Player::default(),
            MoveFlags::empty(),
            vec![
                ev(MoveEvent::Start { forward: true }, st(fwd, 0.0, 0.0, 100)),
                ev(MoveEvent::Stop, st(MoveFlags::empty(), 0.0, 0.0, 100)),
            ],
            0.1,
        );
        assert_eq!(
            out.iter().map(|s| (s.0, s.2)).collect::<Vec<_>>(),
            [
                (MoveKind::StartForward, Some(100)),
                (MoveKind::Stop, Some(100))
            ]
        );
        let both = fwd | move_flags::STRAFE_LEFT;
        let out = timeline(
            &mut Player::default(),
            both,
            vec![
                ev(MoveEvent::Start { forward: true }, st(fwd, 0.0, 0.0, 100)),
                ev(
                    MoveEvent::StartStrafe { left: true },
                    st(both, 0.0, 0.0, 103),
                ),
            ],
            0.1,
        );
        assert_eq!(
            out.iter().map(|s| (s.0, s.2)).collect::<Vec<_>>(),
            [
                (MoveKind::StartForward, Some(100)),
                (MoveKind::StartStrafeLeft, Some(103))
            ]
        );
    }

    /// The move start's case sends whatever its verb did, in a fall too (`0x6ef860`); the
    /// heartbeat takes its place among the events by its time (`0x6f0b4d`).
    #[test]
    fn a_start_in_the_air_and_the_heartbeat_go_in_their_order() {
        let falling = move_flags::FALLING;
        let out = timeline(
            &mut Player::default(),
            falling,
            vec![
                ev(
                    MoveEvent::Start { forward: true },
                    st(falling, 0.0, 0.0, 10),
                ),
                (None, st(falling, 0.0, 0.0, 500)),
                ev(MoveEvent::Stop, st(falling, 0.0, 0.0, 600)),
            ],
            0.6,
        );
        assert_eq!(
            kinds(&out),
            [MoveKind::StartForward, MoveKind::Heartbeat, MoveKind::Stop]
        );
    }

    /// The walk toggle's event sends its mode standing still (`0x6ecf10`): `SET_WALK_MODE` (0xc3)
    /// for a mover running, `SET_RUN_MODE` (0xc2) for one walking.
    #[test]
    fn the_walk_toggle_sends_its_own_opcode_with_no_movement_at_all() {
        let walking = move_flags::WALKING;
        let out = timeline(
            &mut Player::default(),
            walking,
            vec![ev(
                MoveEvent::RunMode { run: false },
                st(walking, 0.0, 0.0, 1),
            )],
            0.0,
        );
        assert_eq!(kinds(&out), [MoveKind::SetWalkMode]);
        assert_eq!(MoveKind::SetWalkMode.opcode(), 0x00C3);
        let out = timeline(
            &mut Player::default(),
            MoveFlags::empty(),
            vec![ev(
                MoveEvent::RunMode { run: true },
                st(MoveFlags::empty(), 0.0, 0.0, 1),
            )],
            0.0,
        );
        assert_eq!(kinds(&out), [MoveKind::SetRunMode]);
        assert_eq!(MoveKind::SetRunMode.opcode(), 0x00C2);
    }

    /// `0x71ae80` at `0x741520`: a facing set goes once it leaves the last sent by 0.1 rad, and
    /// every send moves the reference.
    #[test]
    fn a_facing_set_reports_each_tenth_of_a_radian() {
        let mut player = Player::default();
        let none = MoveFlags::empty();
        let mut sent = Vec::new();
        for (i, f) in [0.5, 0.55, 0.62, 0.65].into_iter().enumerate() {
            let out = timeline(
                &mut player,
                none,
                vec![ev(MoveEvent::Facing(f), st(none, f, 0.0, i as u32))],
                0.0,
            );
            sent.push(kinds(&out) == [MoveKind::SetFacing]);
        }
        assert_eq!(sent, [true, false, true, false]);
    }

    /// A pitch set reports only while swimming, flying or always pitching (`0x7414c5`), and only
    /// once 0.1 rad off the last sent.
    #[test]
    fn a_pitch_set_reports_only_afloat() {
        let set = |flags, pitch| {
            let mut player = Player::default();
            player.reported_angles.stamp(0.0, 0.0, true);
            kinds(&timeline(
                &mut player,
                flags,
                vec![ev(MoveEvent::Pitch(pitch), st(flags, 0.0, pitch, 1))],
                0.0,
            ))
        };
        assert!(set(MoveFlags::empty(), 0.5).is_empty(), "a walker never");
        assert_eq!(set(move_flags::FLYING, 0.5), [MoveKind::SetPitch]);
        assert!(set(move_flags::FLYING, 0.05).is_empty(), "inside 0.1 rad");
    }

    /// A full-speed turner defers a turn start (`0x7219f0`): it goes out past 100 ms
    /// (`0x721be7`); a stop inside the wait sends a `SET_FACING` for the facing made, or nothing
    /// under 0.1 rad. Without the second word's `0x8` the start goes at once (`0x7414f0`).
    #[test]
    fn a_full_speed_turners_start_waits_and_a_quick_stop_reports_a_facing() {
        let fresh = || {
            let mut player = Player::default();
            player.modes.flags2 = FULL_SPEED_TURNING;
            player.reported_angles.stamp(0.0, 0.0, false);
            player
        };
        let left = move_flags::LEFT;
        let none = MoveFlags::empty();
        let start = |f| vec![ev(MoveEvent::StartTurn { left: true }, st(left, f, 0.0, 0))];
        let stop = |f| vec![ev(MoveEvent::StopTurn, st(none, f, 0.0, 0))];
        // Held past the wait: the start goes out by itself, then the stop.
        let mut player = fresh();
        assert!(timeline(&mut player, left, start(0.0), 0.0).is_empty());
        assert!(timeline(&mut player, left, Vec::new(), 0.05).is_empty());
        assert_eq!(
            kinds(&timeline(&mut player, left, Vec::new(), 0.15)),
            [MoveKind::StartTurnLeft]
        );
        assert_eq!(
            kinds(&timeline(&mut player, none, stop(0.2), 0.2)),
            [MoveKind::StopTurn]
        );
        // Released inside the wait: the facing made goes as a set.
        let mut player = fresh();
        timeline(&mut player, left, start(0.0), 0.0);
        assert_eq!(
            kinds(&timeline(&mut player, none, stop(0.3), 0.05)),
            [MoveKind::SetFacing]
        );
        assert!(timeline(&mut player, none, Vec::new(), 0.5).is_empty());
        // Released inside the wait under 0.1 rad: nothing at all.
        let mut player = fresh();
        timeline(&mut player, left, start(0.0), 0.0);
        assert!(timeline(&mut player, none, stop(0.05), 0.05).is_empty());
        // Without the second word's `0x8` the start goes at once.
        assert_eq!(
            kinds(&timeline(&mut Player::default(), left, start(0.0), 0.0)),
            [MoveKind::StartTurnLeft]
        );
    }

    /// A full-speed pitcher defers a pitch start the same way (`0x721ac0` at `0x741514`), its
    /// quick stop sending a `SET_PITCH`.
    #[test]
    fn a_full_speed_pitchers_start_waits_and_a_quick_stop_reports_a_set() {
        let flying = move_flags::FLYING;
        let mut player = Player::default();
        player.modes.flags2 = FULL_SPEED_PITCHING;
        player.reported_angles.stamp(0.0, 0.0, true);
        let up = vec![ev(
            MoveEvent::StartPitch { up: true },
            st(flying | move_flags::PITCH_UP, 0.0, 0.0, 0),
        )];
        assert!(timeline(&mut player, flying, up, 0.0).is_empty());
        let stop = vec![ev(MoveEvent::StopPitch, st(flying, 0.0, 0.3, 50))];
        assert_eq!(
            kinds(&timeline(&mut player, flying, stop, 0.05)),
            [MoveKind::SetPitch]
        );
    }

    /// The deferred start's wait reads the movement clock its start was stored at (`0x721b90`
    /// from `0x6f14fd`): a start stored at 1004 ms waits there, though the clock in seconds as an
    /// f32 rounds to 1003 ms.
    #[test]
    fn the_deferred_wait_reads_the_clock_its_start_was_stored_at() {
        let mut player = Player::default();
        player.modes.flags2 = FULL_SPEED_TURNING;
        let left = move_flags::LEFT;
        let flags2 = player.move_flags2();
        let mut out = Vec::new();
        memory(&mut player).send_queued_event(
            &mut out,
            flags2,
            MoveEvent::StartTurn { left: true },
            st(left, 0.0, 0.0, 1004),
            1004,
        );
        assert!(out.is_empty(), "the start waits");
        let now = 1.004_f32;
        assert_eq!((now * 1000.0) as u32, 1003, "the seconds clock rounds down");
        let (tx, rx) = crossbeam_channel::unbounded();
        stream(
            &tx,
            &mut player,
            StreamJob {
                move_flags_now: left,
                pitch: 0.0,
                arc: ArcEdges::default(),
                now,
                now_ms: 1004,
                transport: None,
                skip: no_skip(),
            },
        );
        assert_eq!(rx.try_iter().count(), 0, "still waiting");
        assert!(player.deferred_turn.pending.is_some());
    }

    /// The server's events run in time order with the input's (`0x6ec090` sorts on `[e+0x8]`):
    /// a speed change handled after the frame's key press goes out behind the press's
    /// `START_FORWARD` and the deferred turn start that message takes with it (`0x721c20` at
    /// `0x741557`); handled before the press, its ack takes the turn start instead.
    #[test]
    fn the_acks_run_in_time_order_with_the_inputs_events() {
        use super::super::move_queue::Queued;
        let speed = OwedAck::Speed(benilla_session::net::SpeedChangeMessage {
            guid: 1,
            kind: benilla_protocol::messages::SpeedKind::Run,
            counter: 1,
            speed: 8.0,
            arrival: 0,
        });
        let order = |ack_at: u32| {
            let mut player = Player::default();
            player.modes.flags2 = FULL_SPEED_TURNING;
            let q = &mut player.driven.queue;
            q.enqueue(Queued {
                time: 0,
                event: MoveEvent::StartTurn { left: true },
            });
            q.enqueue(Queued {
                time: 10,
                event: MoveEvent::Start { forward: true },
            });
            q.enqueue(Queued {
                time: ack_at,
                event: MoveEvent::Server(speed),
            });
            let (ran, _) = super::super::driven::run_queue(&mut player, 10);
            ran.iter()
                .map(|o| match o.kind {
                    Sent::Ack(_) => "ack",
                    Sent::Move(MoveKind::StartTurnLeft) => "turn",
                    Sent::Move(MoveKind::StartForward) => "forward",
                    Sent::Move(k) => panic!("{k:?}"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(order(10), ["forward", "turn", "ack"]);
        assert_eq!(order(5), ["ack", "turn", "forward"]);
    }

    /// The update moves the body up to an ack's event before the executor runs it (`0x6f0a5e`-
    /// `0x6f0a6b`, then `0x6f0b58` -> `0x7413f0`): the ack carries the block where the update
    /// left it, not the pose our state held as the frame began.
    #[test]
    fn an_ack_carries_the_block_where_the_update_left_it() {
        let mut player = Player {
            pos: benilla_assets::coords::wow_to_bevy([1.0, 2.0, 3.0]),
            ..Default::default()
        };
        player.driven.block.position = benilla_movement::math::Vec3::new(7.0, 2.0, 3.0);
        player.driven.block.flags = benilla_movement::flags::FORWARD;
        let speed = OwedAck::Speed(benilla_session::net::SpeedChangeMessage {
            guid: 1,
            kind: benilla_protocol::messages::SpeedKind::Run,
            counter: 1,
            speed: 8.0,
            arrival: 0,
        });
        let ran = ack_events(&mut player, &[speed], 50);
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].status.pos, [7.0, 2.0, 3.0]);
        assert_eq!(ran[0].status.flags, move_flags::FORWARD);
        assert_eq!(ran[0].status.time, Some(50));
    }

    /// An ack goes through the move sender, which re-arms the heartbeat from its time (`0x6e9b70`
    /// at `0x71f1d7`), the deferred start it takes with it included, so the update that ran it
    /// owes no heartbeat behind them.
    #[test]
    fn an_ack_re_arms_the_heartbeat_with_the_start_behind_it() {
        use super::super::move_queue::Queued;
        let mut player = Player::default();
        player.modes.flags2 = FULL_SPEED_TURNING;
        player.driven.deadline = 3;
        let q = &mut player.driven.queue;
        q.enqueue(Queued {
            time: 0,
            event: MoveEvent::StartTurn { left: true },
        });
        q.enqueue(Queued {
            time: 40,
            event: MoveEvent::Server(OwedAck::Speed(benilla_session::net::SpeedChangeMessage {
                guid: 1,
                kind: benilla_protocol::messages::SpeedKind::Run,
                counter: 1,
                speed: 8.0,
                arrival: 0,
            })),
        });
        let (ran, _) = super::super::driven::run_queue(&mut player, 40);
        assert_eq!(ran.len(), 2, "the ack and the turn start behind it");
        assert_eq!(
            player.driven.deadline,
            40 + super::super::driven::HEARTBEAT_MS
        );
    }

    /// Every message sent sends a deferred start behind it (`0x721c20` at `0x741557`).
    #[test]
    fn a_sent_event_takes_a_deferred_turn_start_with_it() {
        let mut player = Player::default();
        player.modes.flags2 = FULL_SPEED_TURNING;
        let left = move_flags::LEFT;
        let both = left | move_flags::FORWARD;
        timeline(
            &mut player,
            left,
            vec![ev(
                MoveEvent::StartTurn { left: true },
                st(left, 0.0, 0.0, 0),
            )],
            0.0,
        );
        let out = timeline(
            &mut player,
            both,
            vec![ev(
                MoveEvent::Start { forward: true },
                st(both, 0.0, 0.0, 20),
            )],
            0.02,
        );
        assert_eq!(
            kinds(&out),
            [MoveKind::StartForward, MoveKind::StartTurnLeft]
        );
    }
}
