//! Our own movement onto the wire: a `MSG_MOVE_*` per flag transition, the jump and the landing,
//! a heartbeat while moving and a `SET_FACING` or `SET_PITCH` once the facing or pitch has moved
//! 0.1 rad from the last packet. The wire must mirror
//! the avatar's actual motion: vmangos relays each packet verbatim and observers extrapolate from
//! its flags, so a flag left set is a phantom walk on every other screen.

use crate::creature_anim::move_flags::MoveFlags;
use benilla_assets::coords::bevy_to_wow;
use benilla_protocol::{JumpInfo, TransportPose};
use crossbeam_channel::Sender;

use crate::creature_anim::move_flags;
use crate::net::{ClientCommand, MoveKind};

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

/// This frame's airborne edges, as the send rules read them.
#[derive(Default)]
pub(super) struct ArcEdges {
    /// A take-off launched this frame.
    pub(super) jumped: bool,
    /// The take-off came from a knockback, so it sends no `MSG_MOVE_JUMP`: that packet's one
    /// emission site is the move-command drain's jump arm; the knockback arm sends its ack (`0xf0`).
    pub(super) wire_launch: bool,
    /// The standstill air nudge fired (`0x988a20` from a fall with no move): the one mid-air press that moves
    /// us, so the one that breaks the airborne silence.
    pub(super) air_nudged: bool,
    /// The arc ended this frame with a drop worth reporting: `MSG_MOVE_FALL_LAND`, which carries
    /// the landing's flags in place of the step's start, stop and turn messages (`0x6eb255`).
    pub(super) landed: bool,
    /// The block's fall clock (`+0x80`), which the landing leaves standing; vmangos deals fall
    /// damage only from a landing `fallTime` of 1229 ms (`Player.cpp:20954`).
    pub(super) fall_time: u32,
    /// The block's jump tail (`0x987140`): the fall's start speed `+0xb8`, the ground direction
    /// `+0x70`/`+0x74` and the speed `+0x8c`.
    pub(super) jump: JumpInfo,
    /// The update reached the heartbeat's deadline, at this world position and facing
    /// (`0x6f0b4d`).
    pub(super) heartbeat: Option<([f32; 3], f32)>,
    /// A fall's clock restarted on the ground (`0x6e9270`).
    pub(super) fall_reset: bool,
    /// The transport changed under the body with no landing (`0x6eb2a6`).
    pub(super) change_transport: bool,
    /// The frame set the facing through the facing verb (`0x98c480`): a mouse turn, not a deck's.
    pub(super) facing_set: bool,
    /// The frame set the pitch through the pitch verb (`0x989bc0`), with the pitch before it.
    pub(super) pitch_set: Option<f32>,
    /// The pitch keys' command the frame ran (`0x6ef860` events `0xe`-`0x10`).
    pub(super) pitch_key: Option<MoveKind>,
    /// The status the frame's input commands left, ahead of the update: their packets carry it,
    /// as each runs at its own time before the span after it moves the body (`0x6f09f0`). `None`
    /// sends them with the frame's final status.
    pub(super) verb: Option<WireStatus>,
}

/// One movement packet's status: the flags, the pose and the tails.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WireStatus {
    pub(super) flags: MoveFlags,
    pub(super) pos: [f32; 3],
    pub(super) facing: f32,
    pub(super) pitch: f32,
    pub(super) fall_time: u32,
    pub(super) jump: Option<JumpInfo>,
    pub(super) transport: Option<TransportPose>,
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

/// What the stream's sends lend the mover sync (`0x5fbbc0`) a send runs as it goes: our
/// [`Player`] between the sends, and the sync itself, with the `World` lent where there is one.
pub(super) trait StreamHost {
    /// Our player, as the last send and its sync left it.
    fn player(&mut self) -> &mut Player;
    /// The mover sync at a send, its raises fired before the next send.
    fn sync(&mut self);
}

/// A bare [`Player`] drives no mover the sync could steer: its head returns at once (`0x5fbbed`).
impl StreamHost for Player {
    fn player(&mut self) -> &mut Player {
        self
    }

    fn sync(&mut self) {}
}

/// One frame's stream, as `control` hands it to its sends ([`stream`]).
pub(super) struct StreamJob {
    pub(super) move_flags_now: MoveFlags,
    pub(super) pitch: f32,
    pub(super) arc: ArcEdges,
    pub(super) now: f32,
    pub(super) owed: Vec<OwedAck>,
    pub(super) pre_launch: Option<AckStatus>,
    pub(super) transport: Option<TransportPose>,
    pub(super) skip: SkipClock,
}

/// The frame's statuses, taken at the stream's head.
struct Head {
    wire_flags: MoveFlags,
    flags2: u16,
    /// The frame's final status.
    post: WireStatus,
    /// The status the frame's input commands left.
    verb: WireStatus,
    /// The live status every ack shares but its flags.
    pose: AckPose,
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
        };
        let verb = arc.verb.map_or(post, |v| WireStatus {
            flags: v.flags & OUTBOUND_FLAG_MASK,
            jump: v
                .flags
                .intersects(move_flags::FALLING)
                .then_some(v.jump.unwrap_or(arc.jump)),
            ..v
        });
        // A forced speed change is acked within the server's 4 s window with this frame's live
        // payload, which vmangos relocates us to and runs its anticheat position tests on. A
        // granted or revoked mode is acked the same way: the reference's drain acks each event from
        // the live status it left (`0x6ed17d`), so a root taken mid-fall goes back with its
        // pending bit, FALLING and the jump tail; it applies and acks one event (`0x6ed70a`)
        // before it takes the next (`0x6ed84e`), so an ack does not yet carry a mode a later
        // packet of the frame changed.
        let pose = AckPose {
            pos: wow_pos,
            orientation: facing,
            pitch,
            fall_time: arc.fall_time,
            jump: wire_jump,
            transport,
        };
        Self {
            wire_flags,
            flags2,
            post,
            verb,
            pose,
        }
    }
}

/// [`stream`] over a bare [`Player`], its inputs one by one.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn stream_self_movement(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    move_flags_now: MoveFlags,
    pitch: f32,
    arc: ArcEdges,
    now: f32,
    owed: &[OwedAck],
    pre_launch: Option<AckStatus>,
    transport: Option<TransportPose>,
    skip: SkipClock,
) -> bool {
    stream(
        sender,
        player,
        StreamJob {
            move_flags_now,
            pitch,
            arc,
            now,
            owed: owed.to_vec(),
            pre_launch,
            transport,
            skip,
        },
    )
}

/// Streams this frame's movement as the reference does: a `MSG_MOVE_*` per axis transition (its
/// broadcaster picks the opcode from the flag delta, `0x6e9870`), a `SET_FACING` or `SET_PITCH`
/// once the facing or pitch leaves the last sent by 0.1 rad (`0x71ae80`), and a heartbeat every
/// 500 ms while moving. Airborne, the forward, back and strafe transitions go silent and their
/// live bits ride the packets that do go out. Sends are fire-and-forget; updates `player`'s
/// last-sent flags, facing and pitch. Whether anything went out, which re-arms the heartbeat's
/// deadline (`0x6e9b70`). Every packet carries the mover's second word (`0x987153`) and `pitch`,
/// which the status write gates (`0x4f4ed0`). Each event runs whole before the next
/// (`0x7413f0`): a send that syncs the mover runs the sync through `host` before the next send.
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
        owed,
        pre_launch,
        transport,
        skip,
    } = job;
    stream_skipped_time(sender, host.player(), skip);
    let head = Head::of(host.player(), move_flags_now, pitch, &arc, transport);
    // A knockback is one event of the drain (`0x6ed0f0`): its launch (`0x6ed17d`) runs between the
    // acks of the packets around it, so those ahead of it carry the pre-launch status and those
    // after it, the knockback's own ack included, the launch. `launch` is echoed bit for bit:
    // vmangos matches the four floats within 0.01 (`Unit.cpp:7097-7100`).
    let launched_at = owed
        .iter()
        .position(|a| matches!(a, OwedAck::Knock(_)))
        .filter(|_| pre_launch.is_some())
        .unwrap_or(0);
    let pre = pre_launch.as_ref().map(|p| p.flags);
    let words: Vec<_> = ack_flags(&owed, head.wire_flags, pre)
        .into_iter()
        .zip(ack_flags2(&owed, head.flags2))
        .collect();
    for (i, (ack, words)) in owed.iter().zip(words).enumerate() {
        let p = match &pre_launch {
            Some(p) if i < launched_at => &p.pose,
            _ => &head.pose,
        };
        send_ack(sender, ack, words, p);
        let player = host.player();
        // The ack relocates us server-side, so it is a position report too, and it is a movement
        // send (`0x7413f0` -> `0x71f0c0`); a teleport's carries no status.
        if !matches!(ack, OwedAck::Teleport(_)) {
            player.last_pos = p.pos;
            player
                .reported_angles
                .stamp(p.orientation, p.pitch, pitches(words.0, words.1));
            player.deferred_pitch.announced |= words.0.intersects(move_flags::PITCHES);
            player.deferred_turn.announced |= words.0.intersects(TURN);
        }
        // A root's or unroot's ack (`0x74167a`) and a teleport's (`0x7415ce`) sync the mover as
        // they go, ahead of the next event.
        if ack.syncs() {
            host.sync();
        }
    }
    let mut sent = false;
    if !owed.is_empty() {
        sent |= flush_deferred(sender, host.player(), head.flags2, head.post);
    }
    // A flight edge's report, then the resync it triggers (`0x7413f0`), so a held key's
    // `START_ASCEND` follows it.
    if std::mem::take(&mut host.player().set_fly_owed) {
        send_status(
            sender,
            host.player(),
            head.flags2,
            MoveKind::SetFly,
            head.post,
        );
        sent = true;
        sent |= flush_deferred(sender, host.player(), head.flags2, head.post);
        // The report syncs the mover as it goes (`0x741659`).
        host.sync();
    }
    finish(sender, host.player(), &head, arc, now, sent)
}

/// One movement packet with status `st` (`0x71f0c0`), which vmangos relocates the mover to
/// (`HandleMoverRelocation`).
fn send_status(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    flags2: u16,
    kind: MoveKind,
    st: WireStatus,
) {
    if *crate::net::CAST_TRACE {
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
    super::move_trace::sent(kind, st.flags, flags2, st.pitch, st.facing, st.pos);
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
        transport: st.transport,
    });
    player.last_pos = st.pos;
    player
        .reported_angles
        .stamp(st.facing, st.pitch, pitches(st.flags, flags2));
    player.deferred_pitch.announced |= st.flags.intersects(move_flags::PITCHES);
    player.deferred_turn.announced |= st.flags.intersects(TURN);
}

/// A command the move sender reports sends a deferred turn, then pitch, start behind it
/// (`0x741557` -> `0x721c20`), with status `post`. Whether one went out.
fn flush_deferred(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    flags2: u16,
    post: WireStatus,
) -> bool {
    let mut sent = false;
    if let Some((kind, _)) = player.deferred_turn.pending.take() {
        send_status(sender, player, flags2, kind, post);
        sent = true;
    }
    if let Some((kind, _)) = player.deferred_pitch.pending.take() {
        send_status(sender, player, flags2, kind, post);
        sent = true;
    }
    sent
}

/// The stream past its drain and flight report: the update's own sends, then the frame's
/// transitions, in their order.
fn finish(
    sender: &Sender<ClientCommand>,
    player: &mut Player,
    head: &Head,
    arc: ArcEdges,
    now: f32,
    mut sent: bool,
) -> bool {
    let ArcEdges {
        jumped,
        wire_launch,
        air_nudged,
        landed,
        fall_time,
        heartbeat,
        fall_reset,
        change_transport,
        facing_set,
        pitch_set,
        pitch_key,
        ..
    } = arc;
    let (wire_flags, flags2, post, verb) = (head.wire_flags, head.flags2, head.post, head.verb);
    let (wire_jump, transport) = (post.jump, post.transport);
    let now_ms = (now * 1000.0) as u32;
    let prev = player.move_flags;
    let added = wire_flags & !prev;
    let removed = prev & !wire_flags;
    macro_rules! send_at {
        ($kind:expr, $st:expr) => {{
            send_status(sender, player, flags2, $kind, $st);
            sent = true;
        }};
    }
    macro_rules! send_move {
        ($kind:expr) => {
            send_at!($kind, post)
        };
    }
    macro_rules! send_deferred {
        () => {
            sent |= flush_deferred(sender, player, flags2, post)
        };
    }
    const FB: MoveFlags = move_flags::FORWARD.union(move_flags::BACKWARD);
    const STRAFE: MoveFlags = move_flags::STRAFE_LEFT.union(move_flags::STRAFE_RIGHT);
    // Airborne, the forward, back and strafe transitions are silent: while FALLING the reference's
    // move start defers a press into a pending bit (`0x988a20`, `0x988b00`), so the broadcaster
    // sees no flag delta. It defers nothing with nothing moving, so the standstill air nudge does
    // send, carrying the re-seeded jump tail.
    let falling = wire_flags.intersects(move_flags::FALLING);
    // The vertical channel's command goes out as the executor runs it (`0x6ef860` cases 6-8),
    // ahead of a hop it may end in this same frame.
    if let Some(kind) = player.vertical.take_sent() {
        send_at!(kind, verb);
        send_deferred!();
    }
    // The pitch keys' command, sent while swimming, flying or always pitching (`0x7414c5`); a
    // full-speed pitcher defers it (`0x721ac0`).
    if let Some(kind) = pitch_key.filter(|_| pitches(verb.flags, flags2)) {
        if flags2 & FULL_SPEED_PITCHING == 0 {
            send_at!(kind, verb);
            send_deferred!();
        } else if kind != MoveKind::StopPitch {
            player.deferred_pitch.pending = Some((kind, now_ms));
        } else if player.deferred_pitch.pending.is_some() && !player.deferred_pitch.announced {
            // The start never went out: the pitch it made goes as a set, or nothing.
            player.deferred_pitch.pending = None;
            if !player.reported_angles.within_step(
                verb.facing,
                verb.pitch,
                pitches(verb.flags, flags2),
            ) {
                send_at!(MoveKind::SetPitch, verb);
            }
        } else {
            send_at!(MoveKind::StopPitch, verb);
            player.deferred_pitch.announced = false;
            player.deferred_pitch.pending = None;
        }
    }
    // The update's own sends come first, in its order: the heartbeat at the deadline
    // (`0x6f0b4d`), then the step's events (`0x6eb0b0`): the landing, else a transport change.
    if let Some((pos, o)) = heartbeat {
        send_at!(
            MoveKind::Heartbeat,
            WireStatus {
                pos,
                facing: o,
                ..post
            }
        );
    }
    if landed {
        send_move!(MoveKind::FallLand);
    } else if change_transport {
        send_move!(MoveKind::ChangeTransport);
    }
    if fall_reset {
        send_move!(MoveKind::FallReset);
    }
    if jumped && !wire_launch {
        send_at!(MoveKind::Jump, verb);
        send_deferred!();
    }
    // `START_SWIM` (0xca) and `STOP_SWIM` (0xcb) go out the frame `SWIMMING` flips, enqueued by the
    // swim decision (`0x6ee940`); airborne and swimming never overlap, so the arc cannot race. A
    // take-off out of the water sends no STOP: the fall start clears SWIMMING itself (`0x988370`),
    // and the decision's stop arm runs only on a swimmer below the leave depth (`0x730e83`).
    if added.intersects(move_flags::SWIMMING) {
        send_move!(MoveKind::StartSwim);
        send_deferred!();
    } else if removed.intersects(move_flags::SWIMMING) && !jumped {
        send_move!(MoveKind::StopSwim);
        send_deferred!();
    }
    // `SET_WALK_MODE` (0xc3) and `SET_RUN_MODE` (0xc2) go out the frame the bit flips, airborne or
    // standing still: the reference's run toggle enqueues its own event, since the broadcaster
    // gates on the locomotion nibble (0xf) and would drop it.
    if added.intersects(move_flags::WALKING) {
        send_at!(MoveKind::SetWalkMode, verb);
        send_deferred!();
    } else if removed.intersects(move_flags::WALKING) {
        send_at!(MoveKind::SetRunMode, verb);
        send_deferred!();
    }
    // A root clears every direction bit in one event, whose handler sends one stop for the old
    // flags: `STOP` for a cleared forward or back, else `STOP_STRAFE` (`0x6eb0b0`, `0x6e9870`).
    let rooted_now = added.intersects(move_flags::ROOT);
    // The stop arms stay silent while falling even on the nudge frame: a mid-air release is always
    // deferred (`0x98c8d0`, `0x98bf80`), and this keeps one on the other axis from slipping out
    // with the nudge.
    if (!falling || air_nudged) && !landed {
        let mut stopped = false;
        if added.intersects(move_flags::FORWARD) {
            send_at!(MoveKind::StartForward, verb);
        } else if added.intersects(move_flags::BACKWARD) {
            send_at!(MoveKind::StartBackward, verb);
        } else if !falling && removed.intersects(FB) && !wire_flags.intersects(FB) {
            send_at!(MoveKind::Stop, verb);
            stopped = true;
        }
        if added.intersects(move_flags::STRAFE_LEFT) {
            send_at!(MoveKind::StartStrafeLeft, verb);
        } else if added.intersects(move_flags::STRAFE_RIGHT) {
            send_at!(MoveKind::StartStrafeRight, verb);
        } else if !falling
            && removed.intersects(STRAFE)
            && !wire_flags.intersects(STRAFE)
            && !(rooted_now && stopped)
        {
            send_at!(MoveKind::StopStrafe, verb);
        }
    }
    // The turn axis sends airborne too: turning works mid-air. A turn's report goes out as its
    // command runs, ahead of the plot that turns the body (`0x6f09f0`).
    if landed {
        // The landing's message already carries the turn bits.
    } else if let Some(kind) = if added.intersects(move_flags::LEFT) {
        Some(MoveKind::StartTurnLeft)
    } else if added.intersects(move_flags::RIGHT) {
        Some(MoveKind::StartTurnRight)
    } else if removed.intersects(TURN) && !wire_flags.intersects(TURN) {
        Some(MoveKind::StopTurn)
    } else {
        None
    } {
        // A full-speed turner defers it (`0x7414f0` -> `0x7219f0`).
        if flags2 & FULL_SPEED_TURNING == 0 {
            send_at!(kind, verb);
            send_deferred!();
        } else if kind != MoveKind::StopTurn {
            player.deferred_turn.pending = Some((kind, now_ms));
        } else if player.deferred_turn.pending.is_some() && !player.deferred_turn.announced {
            // The start never went out: the facing it made goes as a set, or nothing.
            player.deferred_turn.pending = None;
            if !player.reported_angles.within_step(
                verb.facing,
                verb.pitch,
                pitches(verb.flags, flags2),
            ) {
                send_at!(MoveKind::SetFacing, verb);
            }
        } else {
            send_at!(MoveKind::StopTurn, verb);
            player.deferred_turn.announced = false;
            player.deferred_turn.pending = None;
        }
    }
    // The mouse's facing event runs ahead of its pitch event (`0x6025c5`, `0x6025f4`), so the
    // facing report carries the pitch from before this frame's set. Each goes out only once the
    // facing or pitch is 0.1 rad off the last sent packet (`0x74151e`); none while a turn bit is
    // set, which already rotates the mover for observers.
    if !wire_flags.intersects(TURN) && facing_set {
        let mut st = verb;
        if let Some(before) = pitch_set.filter(|_| pitches(st.flags, flags2)) {
            st.pitch = before;
        }
        if !player
            .reported_angles
            .within_step(st.facing, st.pitch, pitches(st.flags, flags2))
        {
            send_at!(MoveKind::SetFacing, st);
            send_deferred!();
        }
    }
    // A pitch set reports only while swimming, flying or always pitching (`0x7414c5`).
    if pitch_set.is_some()
        && pitches(verb.flags, flags2)
        && !player
            .reported_angles
            .within_step(verb.facing, verb.pitch, true)
    {
        send_at!(MoveKind::SetPitch, verb);
        send_deferred!();
    }
    // A deferred start past its wait goes out by itself, the turn's first (`0x721b90`, from
    // `0x6f1490`).
    if let Some((kind, at)) = player.deferred_turn.pending {
        if now_ms.wrapping_sub(at) > PITCH_DEFER_MS {
            player.deferred_turn.pending = None;
            send_move!(kind);
        }
    }
    if let Some((kind, at)) = player.deferred_pitch.pending {
        if now_ms.wrapping_sub(at) > PITCH_DEFER_MS {
            player.deferred_pitch.pending = None;
            send_move!(kind);
        }
    }
    if sent {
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
    let pos = bevy_to_wow(player.pos);
    let facing = player.face_yaw.rem_euclid(std::f32::consts::TAU);
    let WireTail {
        fall_time,
        jump,
        transport,
    } = player.wire_tail;
    let pitch = player.wire_pitch();
    let flags2 = player.move_flags2();
    super::move_trace::sent(
        MoveKind::Heartbeat,
        player.move_flags,
        flags2,
        pitch,
        facing,
        pos,
    );
    let _ = sender.send(ClientCommand::Move {
        kind: MoveKind::Heartbeat,
        flags: player.move_flags,
        flags2,
        pos,
        orientation: facing,
        pitch,
        fall_time,
        jump,
        transport,
    });
    player.last_pos = pos;
    player.last_heartbeat = now;
    let pitched = pitches(player.move_flags, flags2);
    player.reported_angles.stamp(facing, pitch, pitched);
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
    });
    player.move_flags = MoveFlags::empty();
    player
        .reported_angles
        .stamp(facing, pitch, flags2 & ALWAYS_PITCHES != 0);
    player.wire_tail = WireTail::default();
}

/// The rider's deck-local pose for the `ON_TRANSPORT` tail, or `None` off a deck. `bevy_to_wow` is
/// a pure rotation, so it converts the local offset too; the local facing is `face_yaw - boat_yaw`.
pub(super) fn wire_transport(player: &Player) -> Option<TransportPose> {
    if player.seat_tail.is_some() {
        return player.seat_tail;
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
        }
    })
}

/// A forced speed or mode packet owed an ack, in the order the server sent it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum OwedAck {
    Speed(crate::net::SpeedChangeMessage),
    /// A collision height set from the drain (`0x6f075f`) and acked with it (`0x6f077d`).
    Height(HeightGrant),
    /// A mode change, with the mode bits it flipped and their state before it, and the mover's
    /// second word before it.
    Mode {
        msg: crate::net::MoveModeMessage,
        flipped: MoveFlags,
        before: MoveFlags,
        before2: u16,
    },
    /// A knockback the frame launched, acked from the status the launch left (`0x6ed17d`).
    Knock(super::state::PendingKnockback),
    /// A teleport, applied at its receipt and echoed as the drain runs its event (`0x6ed686`).
    Teleport(crate::net::TeleportMessage),
}

impl OwedAck {
    /// A root's or unroot's ack (`0x74167a`) and a teleport's (`0x7415ce`) sync the mover as they
    /// go.
    fn syncs(&self) -> bool {
        matches!(self, Self::Mode { msg, .. } if msg.mode == benilla_protocol::MoveMode::Root)
            || matches!(self, Self::Teleport(_))
    }

    /// Its place in the wire order ([`crate::net::ForcedMoveArrivals`]).
    pub(super) fn arrival(&self) -> u64 {
        match self {
            Self::Speed(s) => s.arrival,
            Self::Height(h) => h.arrival,
            Self::Mode { msg, .. } => msg.arrival,
            Self::Knock(k) => k.arrival,
            Self::Teleport(t) => t.arrival,
        }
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

/// Each ack's flags: the frame's final `flags` with the mode changes of every later packet taken
/// back, as the reference's drain acks each event (`0x6ed70a`) before it takes the next
/// (`0x6ed84e`). With a knockback in the frame and its `pre_launch` flags, the acks ahead of it
/// count forward from those instead, each with its own mode change applied, as the launch has not
/// run yet when they go out.
fn ack_flags(owed: &[OwedAck], flags: MoveFlags, pre_launch: Option<MoveFlags>) -> Vec<MoveFlags> {
    let mut out = vec![MoveFlags::empty(); owed.len()];
    let launched_at = pre_launch
        .and(owed.iter().position(|a| matches!(a, OwedAck::Knock(_))))
        .unwrap_or(0);
    let mut live = flags;
    for (slot, ack) in out[launched_at..]
        .iter_mut()
        .zip(&owed[launched_at..])
        .rev()
    {
        *slot = live;
        if let OwedAck::Mode {
            flipped, before, ..
        } = *ack
        {
            live = live & !flipped | before & flipped;
        }
    }
    let mut live = pre_launch.unwrap_or(flags);
    for (slot, ack) in out[..launched_at].iter_mut().zip(&owed[..launched_at]) {
        if let OwedAck::Mode {
            flipped, before, ..
        } = *ack
        {
            live = live & !flipped | !before & flipped;
        }
        *slot = live;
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

/// The status an ack carries: the flags and the pose.
pub(super) struct AckStatus {
    pub(super) flags: MoveFlags,
    pub(super) pose: AckPose,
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
    ack: &OwedAck,
    (flags, flags2): (MoveFlags, u16),
    pose: &AckPose,
) {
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
            transport: pose.transport,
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
            transport: pose.transport,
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
            transport: pose.transport,
        },
        // The echo is the whole handshake: vmangos relocates us only when it lands
        // (`ExecuteTeleportNear`, `MovementHandler.cpp:237`).
        OwedAck::Teleport(t) => ClientCommand::TeleportAck {
            guid: t.guid,
            counter: t.counter,
        },
        OwedAck::Knock(k) => ClientCommand::KnockBackAck {
            guid: k.guid,
            counter: k.counter,
            launch: k.launch,
            flags,
            flags2,
            pos: pose.pos,
            orientation: pose.orientation,
            pitch: pose.pitch,
            transport: pose.transport,
        },
    });
}

/// Acks changes to a body other than the mover, our own while a vehicle or a possessed unit
/// moves, from that body's own status (`0x71eff7`): its `modes` word and second word, its world
/// pose and facing, and its passenger tail while seated. An ack skips the may-send gate
/// (`0x71efc9`-`0x71efd4`).
pub(super) fn ack_body(
    sender: &Sender<ClientCommand>,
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
    let words = ack_flags(owed, flags, None)
        .into_iter()
        .zip(ack_flags2(owed, flags2));
    for (ack, words) in owed.iter().zip(words) {
        send_ack(sender, ack, words, &pose);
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
    let words: Vec<_> = ack_flags(owed, flags, None)
        .into_iter()
        .zip(ack_flags2(owed, player.move_flags2()))
        .collect();
    for (ack, words) in owed.iter().zip(words) {
        send_ack(sender, ack, words, &pose);
        if !matches!(ack, OwedAck::Teleport(_)) {
            host.player().reported_angles.stamp(
                pose.orientation,
                pose.pitch,
                pitches(words.0, words.1),
            );
        }
        if ack.syncs() {
            host.sync();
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
    fn the_walk_toggle_sends_its_own_opcode_with_no_movement_at_all() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default();
        let arc = || ArcEdges {
            jumped: false,
            wire_launch: false,
            air_nudged: false,
            landed: false,
            fall_time: 0,
            ..Default::default()
        };
        // Entering walk: MSG_MOVE_SET_WALK_MODE (0xc3).
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::WALKING,
            0.0,
            arc(),
            0.0,
            &[],
            None,
            None,
            no_skip(),
        );
        let ClientCommand::Move { kind, flags, .. } =
            rx.try_recv().expect("a standing walk toggle still sends")
        else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::SetWalkMode);
        assert_eq!(kind.opcode(), 0x00C3);
        assert_eq!(flags & move_flags::WALKING, move_flags::WALKING);

        // Leaving it: MSG_MOVE_SET_RUN_MODE (0xc2).
        stream_self_movement(
            &tx,
            &mut player,
            MoveFlags::empty(),
            0.0,
            arc(),
            0.0,
            &[],
            None,
            None,
            no_skip(),
        );
        let ClientCommand::Move { kind, flags, .. } =
            rx.try_recv().expect("the run half sends too")
        else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::SetRunMode);
        assert_eq!(kind.opcode(), 0x00C2);
        assert!(!flags.intersects(move_flags::WALKING));

        stream_self_movement(
            &tx,
            &mut player,
            move_flags::WALKING,
            0.0,
            arc(),
            0.0,
            &[],
            None,
            None,
            no_skip(),
        );
        while let Ok(ClientCommand::Move { kind, .. }) = rx.try_recv() {
            assert_eq!(kind, MoveKind::SetWalkMode, "the re-entry edge only");
        }
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::WALKING,
            0.1,
            arc(),
            0.1,
            &[],
            None,
            None,
            no_skip(),
        );
        assert!(
            rx.try_recv().is_err(),
            "a walk already announced is silent until it flips back"
        );
    }

    #[test]
    fn a_walk_toggle_taken_mid_air_is_not_swallowed_by_the_airborne_silence() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD | move_flags::FALLING,
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD | move_flags::FALLING | move_flags::WALKING,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 400,
                ..Default::default()
            },
            0.0,
            &[],
            None,
            None,
            no_skip(),
        );
        let kinds: Vec<_> = rx
            .try_iter()
            .map(|c| match c {
                ClientCommand::Move { kind, .. } => kind,
                _ => panic!("expected Move commands"),
            })
            .collect();
        assert!(
            kinds.contains(&MoveKind::SetWalkMode),
            "the walk edge rides out mid-arc: {kinds:?}"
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
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 0,
                ..Default::default()
            },
            0.0,
            &[],
            None,
            None,
            no_skip(),
        );

        let ClientCommand::Move { orientation, .. } = rx
            .try_recv()
            .expect("a StartForward is sent on first FORWARD")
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
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: true,
                fall_time: 1700,
                ..Default::default()
            },
            // 1.7 s of fall, past vmangos's 1229 ms fall-damage gate
            0.0,
            &[],
            None,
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

    #[test]
    fn airborne_direction_release_is_silent_and_the_landing_sends_only_fall_land() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD | move_flags::FALLING, // last sent: the JUMP's flags
            ..Default::default()
        };
        // Mid-air, W released.
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FALLING,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 300,
                ..Default::default()
            },
            0.2,
            &[],
            None,
            None,
            no_skip(),
        );
        assert!(rx.try_recv().is_err(), "a mid-air release sends nothing");
        assert_eq!(
            player.move_flags,
            move_flags::FALLING,
            "the flag state still updated silently"
        );
        // The landing frame, no keys held.
        stream_self_movement(
            &tx,
            &mut player,
            MoveFlags::empty(),
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: true,
                fall_time: 800,
                ..Default::default()
            },
            0.8,
            &[],
            None,
            None,
            no_skip(),
        );
        let ClientCommand::Move { kind, flags, .. } = rx.try_recv().expect("the landing packet")
        else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::FallLand);
        assert!(
            flags.is_empty(),
            "the FALL_LAND carries the live (released) flags"
        );
        assert!(
            rx.try_recv().is_err(),
            "no trailing Stop after the FALL_LAND"
        );
    }

    #[test]
    fn a_jumpless_fall_opens_with_nothing_and_heartbeats_on_the_deadline() {
        let (tx, rx) = crossbeam_channel::unbounded();
        // Grounded last frame, airborne now with no jump: a walk-off.
        let mut player = Player::default();
        // The update reports the deadline it reached (`0x6f0b4d`).
        let step_off = |now: f32, player: &mut Player| {
            stream_self_movement(
                &tx,
                player,
                move_flags::FALLING,
                0.0,
                ArcEdges {
                    jumped: false,
                    wire_launch: false,
                    air_nudged: false,
                    landed: false,
                    fall_time: (now * 1000.0) as u32,
                    heartbeat: (now >= 0.5).then_some(([1.0, 2.0, 3.0], 0.5)),
                    ..Default::default()
                },
                now,
                &[],
                None,
                None,
                no_skip(),
            );
        };

        step_off(0.1, &mut player);
        assert!(
            rx.try_recv().is_err(),
            "the arc's first frame puts NOTHING on the wire — a packet here un-seats the player"
        );
        assert_eq!(
            player.move_flags,
            move_flags::FALLING,
            "the flag state still updated silently, to ride the next packet that does go out"
        );

        step_off(0.4, &mut player);
        assert!(rx.try_recv().is_err(), "inside the deadline, still silent");

        step_off(0.7, &mut player);
        let ClientCommand::Move { kind, flags, .. } = rx
            .try_recv()
            .expect("past the deadline the fall heartbeats")
        else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::Heartbeat);
        assert!(
            flags.intersects(move_flags::FALLING),
            "and it carries the arc, so observers learn of a long fall in progress"
        );
    }

    #[test]
    fn the_standstill_air_nudge_is_the_one_press_that_breaks_the_airborne_silence() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FALLING, // the standing jump: airborne, no direction
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD | move_flags::FALLING,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: true,
                landed: false,
                fall_time: 300,
                // Post-nudge: the block re-seeded the ground speed this frame.
                jump: benilla_protocol::JumpInfo {
                    zspeed: 0.0,
                    cos_angle: 1.0,
                    sin_angle: 0.0,
                    xy_speed: 2.5,
                },
                ..Default::default()
            },
            0.3,
            &[],
            None,
            None,
            no_skip(),
        );
        let ClientCommand::Move {
            kind, flags, jump, ..
        } = rx.try_recv().expect("the nudge broadcasts its transition")
        else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::StartForward);
        assert!(flags.intersects(move_flags::FALLING), "it rides the arc");
        let tail = jump.expect("an airborne packet carries the ballistic tail");
        assert!(
            (tail.xy_speed - 2.5).abs() < 1.0e-3,
            "the tail carries the RE-SEEDED horizontal — the whole point: an observer whose \
             arc says xy_speed = 0 learns the mover started moving, got {}",
            tail.xy_speed
        );
        assert!(rx.try_recv().is_err(), "one packet, not a burst");

        // A press mid-arc with momentum is deferred, so silent.
        let mut moving = Player {
            move_flags: move_flags::FORWARD | move_flags::FALLING,
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut moving,
            move_flags::FORWARD | move_flags::STRAFE_LEFT | move_flags::FALLING,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 300,
                ..Default::default()
            },
            0.3,
            &[],
            None,
            None,
            no_skip(),
        );
        assert!(
            rx.try_recv().is_err(),
            "a deferred mid-air press sends nothing"
        );
    }

    #[test]
    fn airborne_turn_transitions_and_facing_still_stream() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD | move_flags::FALLING,
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD | move_flags::LEFT | move_flags::FALLING,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 200,
                ..Default::default()
            },
            0.2,
            &[],
            None,
            None,
            no_skip(),
        );
        let ClientCommand::Move { kind, flags, .. } =
            rx.try_recv().expect("a mid-air turn broadcasts")
        else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::StartTurnLeft);
        assert!(
            flags.intersects(move_flags::FALLING),
            "the packet rides the arc"
        );
        assert!(rx.try_recv().is_err(), "the turn axis carries the facing");
        // A mouse turn as the turn key releases, past the heartbeat deadline: the heartbeat is
        // `!sent`-gated, so only the StopTurn and the SET_FACING go out.
        player.face_yaw = 1.0;
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD | move_flags::FALLING,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 900,
                facing_set: true,
                ..Default::default()
            },
            1.5,
            &[],
            None,
            None,
            no_skip(),
        );
        let kinds: Vec<_> = rx
            .try_iter()
            .map(|c| match c {
                ClientCommand::Move { kind, .. } => kind,
                _ => panic!("expected Move commands"),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![MoveKind::StopTurn],
            "the stop carries the new facing, so the facing report is inside 0.1 rad of it (`0x71f0c0`)"
        );
    }

    #[test]
    fn facing_streams_while_running() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD, // already running: no transition this frame
            ..Default::default()
        };
        player.face_yaw = 0.7;
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 0,
                facing_set: true,
                ..Default::default()
            },
            0.05,
            &[],
            None,
            None,
            no_skip(),
        );
        let ClientCommand::Move { kind, flags, .. } = rx
            .try_recv()
            .expect("a mouse-turn while running reports its facing")
        else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::SetFacing);
        assert_eq!(
            flags,
            move_flags::FORWARD,
            "the facing report carries the live direction flags"
        );
        assert!(
            rx.try_recv().is_err(),
            "exactly one packet per changed frame"
        );
        // The same facing, inside the heartbeat deadline.
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 0,
                ..Default::default()
            },
            0.06,
            &[],
            None,
            None,
            no_skip(),
        );
        assert!(rx.try_recv().is_err(), "an unchanged facing is silent");
    }

    #[test]
    fn the_turn_axis_carries_its_own_facing() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD | move_flags::RIGHT,
            ..Default::default()
        };
        for (i, yaw) in [0.3_f32, 0.6, 0.9].into_iter().enumerate() {
            player.face_yaw = yaw;
            stream_self_movement(
                &tx,
                &mut player,
                move_flags::FORWARD | move_flags::RIGHT,
                0.0,
                ArcEdges {
                    jumped: false,
                    wire_launch: false,
                    air_nudged: false,
                    landed: false,
                    fall_time: 0,
                    ..Default::default()
                },
                0.05 * (i as f32 + 1.0),
                &[],
                None,
                None,
                no_skip(),
            );
            assert!(
                rx.try_recv().is_err(),
                "the turn axis is silent (frame {i})"
            );
        }
        // Release the turn key, the facing unchanged since the last frame.
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 0,
                ..Default::default()
            },
            0.2,
            &[],
            None,
            None,
            no_skip(),
        );
        let ClientCommand::Move { kind, .. } = rx.try_recv().expect("the STOP_TURN") else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::StopTurn);
        assert!(
            rx.try_recv().is_err(),
            "no catch-up SET_FACING after a suppressed turn"
        );
    }

    #[test]
    fn a_transition_carries_the_facing_report() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD,
            ..Default::default()
        };
        player.face_yaw = 1.2;
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD | move_flags::STRAFE_RIGHT,
            0.0,
            ArcEdges {
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 0,
                facing_set: true,
                ..Default::default()
            },
            0.05,
            &[],
            None,
            None,
            no_skip(),
        );
        let kinds: Vec<_> = rx
            .try_iter()
            .map(|c| match c {
                ClientCommand::Move { kind, .. } => kind,
                _ => panic!("expected Move commands"),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![MoveKind::StartStrafeRight],
            "the strafe start carries the new facing, which the facing report then matches"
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
                jumped: false,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 0,
                ..Default::default()
            },
            0.0,
            &[],
            None,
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
        let ack = crate::net::SpeedChangeMessage {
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
        };
        let player = Player {
            seat_tail: Some(seat_tail),
            ..Default::default()
        };
        assert_eq!(wire_transport(&player), Some(seat_tail));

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
        let speed = OwedAck::Speed(crate::net::SpeedChangeMessage {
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
            msg: crate::net::MoveModeMessage {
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

    /// `0x6ed84e`: each packet is acked from the status it left before the next is handled, so a
    /// speed ack ahead of a can-fly change in the frame carries the can-fly bit as it was.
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
                    jumped: false,
                    wire_launch: false,
                    air_nudged: false,
                    landed: false,
                    fall_time: 0,
                    ..Default::default()
                },
                0.0,
                &owed,
                None,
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
        // push north is `horiz_vel.z = −25`, and `jump_zspeed` is up-positive.
        let launch = benilla_protocol::JumpInfo {
            zspeed: -12.0,
            cos_angle: 1.0,
            sin_angle: 0.0,
            xy_speed: 25.0,
        };
        let mut player = Player {
            horiz_vel: bevy::prelude::Vec3::new(0.0, 0.0, -25.0),
            jump_zspeed: 12.0,
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FALLING,
            0.0,
            ArcEdges {
                jumped: true, // the arc opened; only `wire_launch` tells a knockback apart
                wire_launch: true,
                air_nudged: false,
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
        let mut player = Player {
            jump_zspeed: 9.5,
            ..Default::default()
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FALLING,
            0.0,
            ArcEdges {
                jumped: true,
                wire_launch: true,
                air_nudged: false,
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
    /// order, streamed from a standing body at WoW x 10 that the launch leaves falling at x 12.
    fn knock_frame(knock_first: bool, other: OwedAck) -> Vec<(char, MoveFlags, f32)> {
        let (knock_at, other_at) = if knock_first { (1, 2) } else { (2, 1) };
        let other = match other {
            OwedAck::Speed(s) => OwedAck::Speed(crate::net::SpeedChangeMessage {
                arrival: other_at,
                ..s
            }),
            OwedAck::Mode {
                msg,
                flipped,
                before,
                before2,
            } => OwedAck::Mode {
                msg: crate::net::MoveModeMessage {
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
            pos: benilla_assets::coords::wow_to_bevy([12.0, 0.0, 0.0]),
            ..Default::default()
        };
        let pre = AckStatus {
            flags: MoveFlags::empty(),
            pose: AckPose::of(
                benilla_assets::coords::wow_to_bevy([10.0, 0.0, 0.0]),
                0.0,
                0.0,
                0,
                None,
                None,
            ),
        };
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FALLING | move_flags::FORWARD | mode_bits,
            0.0,
            ArcEdges {
                jumped: true,
                wire_launch: true,
                ..Default::default()
            },
            0.0,
            &owed,
            Some(pre),
            None,
            no_skip(),
        );
        sent_with_pose(&rx)
    }

    /// `0x6ed0f0` handles one event at a time, the knockback's launch (`0x6ed17d`) among them, and
    /// acks each (`0x6ed70a`) before the drain loop takes the next (`0x6ed832`-`0x6ed853`): a
    /// speed change ahead of the knockback goes out first with the standing pose, one after it
    /// follows the knockback's ack with the launch.
    #[test]
    fn a_knockback_acks_in_wire_order_beside_a_speed_change() {
        let speed = OwedAck::Speed(crate::net::SpeedChangeMessage {
            guid: 7,
            kind: benilla_protocol::SpeedKind::Run,
            counter: 1,
            speed: 3.5,
            arrival: 0,
        });
        let launched = move_flags::FALLING | move_flags::FORWARD;
        assert_eq!(
            knock_frame(false, speed),
            vec![('s', MoveFlags::empty(), 10.0), ('k', launched, 12.0)],
            "speed first: the speed ack is pre-launch"
        );
        assert_eq!(
            knock_frame(true, speed),
            vec![('k', launched, 12.0), ('s', launched, 12.0)],
            "knockback first: the speed ack carries the launch"
        );
    }

    /// A collision height change is one event of the same drain (`0x6ed6e0`), acked with the full
    /// status (`0x6f077d` -> `0x7413f0`) in its wire place beside a knockback.
    #[test]
    fn a_collision_height_acks_in_wire_order_with_the_full_status() {
        let height = OwedAck::Height(HeightGrant {
            guid: 7,
            counter: 4,
            height: 3.25,
            arrival: 0,
        });
        let launched = move_flags::FALLING | move_flags::FORWARD;
        assert_eq!(
            knock_frame(false, height),
            vec![('h', MoveFlags::empty(), 10.0), ('k', launched, 12.0)]
        );
        assert_eq!(
            knock_frame(true, height),
            vec![('k', launched, 12.0), ('h', launched, 12.0)]
        );
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default();
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FORWARD,
            0.0,
            ArcEdges::default(),
            0.0,
            &[height],
            None,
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
    /// knockback's own ack without a grant the server sent after it.
    #[test]
    fn a_knockback_acks_in_wire_order_beside_a_mode_grant() {
        let grant = OwedAck::Mode {
            msg: crate::net::MoveModeMessage {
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
        let launched = move_flags::FALLING | move_flags::FORWARD;
        assert_eq!(
            knock_frame(false, grant),
            vec![
                ('m', move_flags::CAN_FLY, 10.0),
                ('k', launched | move_flags::CAN_FLY, 12.0)
            ],
            "grant first: the grant's ack is pre-launch with its bit, the knockback's carries both"
        );
        assert_eq!(
            knock_frame(true, grant),
            vec![
                ('k', launched, 12.0),
                ('m', launched | move_flags::CAN_FLY, 12.0)
            ],
            "knockback first: its ack has no can-fly bit yet, the grant's ack carries the launch"
        );
    }

    #[test]
    fn an_ordinary_jump_still_sends_its_jump() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default();
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FALLING,
            0.0,
            ArcEdges {
                jumped: true,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 0,
                jump: benilla_protocol::JumpInfo {
                    zspeed: -7.955547,
                    ..Default::default()
                },
                ..Default::default()
            },
            0.0,
            &[],
            None,
            None,
            no_skip(),
        );
        let ClientCommand::Move { kind, jump, .. } =
            rx.try_recv().expect("a jump take-off is announced")
        else {
            panic!("expected a Move command");
        };
        assert_eq!(kind, MoveKind::Jump);
        let tail = jump.expect("the JUMP carries the ballistic tail");
        assert!(
            (tail.zspeed + 7.955547).abs() < 1.0e-4,
            "the wire zspeed is down-positive: a rising jump reports negative, got {}",
            tail.zspeed
        );
    }

    /// Space held in water: `START_ASCEND` carries SWIMMING with ASCENDING, the release
    /// `STOP_ASCEND`, and a frame the resync left alone sends neither.
    #[test]
    fn the_vertical_channel_sends_its_start_and_its_stop() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::SWIMMING,
            ..Default::default()
        };
        let frame = |player: &mut Player, up: bool, now: f32| {
            player.vertical.resync(up, false, true, true, false);
            let flags = move_flags::SWIMMING | player.vertical.flags();
            stream_self_movement(
                &tx,
                player,
                flags,
                0.0,
                ArcEdges {
                    jumped: false,
                    wire_launch: false,
                    air_nudged: false,
                    landed: false,
                    fall_time: 0,
                    ..Default::default()
                },
                now,
                &[],
                None,
                None,
                no_skip(),
            );
        };
        let sent = || -> Vec<(MoveKind, MoveFlags)> {
            rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::Move { kind, flags, .. } => Some((kind, flags)),
                    _ => None,
                })
                .collect()
        };
        frame(&mut player, true, 0.0);
        assert_eq!(
            sent(),
            vec![(
                MoveKind::StartAscend,
                move_flags::SWIMMING | move_flags::ASCENDING
            )]
        );
        frame(&mut player, true, 0.1);
        assert!(sent().iter().all(|(k, _)| *k == MoveKind::Heartbeat));
        frame(&mut player, false, 0.2);
        assert_eq!(
            sent().first(),
            Some(&(MoveKind::StopAscend, move_flags::SWIMMING))
        );

        // The surface hop: the ascent's start and the jump, and no STOP_SWIM beside them.
        player.jump_zspeed = 9.096_748;
        player.vertical.resync(true, false, true, true, false);
        player.vertical.end();
        stream_self_movement(
            &tx,
            &mut player,
            move_flags::FALLING,
            0.0,
            ArcEdges {
                jumped: true,
                wire_launch: false,
                air_nudged: false,
                landed: false,
                fall_time: 0,
                ..Default::default()
            },
            0.3,
            &[],
            None,
            None,
            no_skip(),
        );
        assert_eq!(
            sent(),
            vec![
                (MoveKind::StartAscend, move_flags::FALLING),
                (MoveKind::Jump, move_flags::FALLING)
            ]
        );
    }

    /// A take-off with Space held: `CMSG_MOVE_SET_FLY` with FLYING, then the resync's
    /// `START_ASCEND`; the landing sends `CMSG_MOVE_SET_FLY` again without FLYING.
    #[test]
    fn a_take_off_reports_set_fly_ahead_of_the_ascent() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player::default();
        player.modes.can_fly = true;
        let base = move_flags::CAN_FLY;
        let frame = |player: &mut Player, flags: MoveFlags, now: f32| {
            stream_self_movement(
                &tx,
                player,
                flags,
                0.0,
                ArcEdges {
                    jumped: false,
                    wire_launch: false,
                    air_nudged: false,
                    landed: false,
                    fall_time: 0,
                    ..Default::default()
                },
                now,
                &[],
                None,
                None,
                no_skip(),
            );
            rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::Move { kind, flags, .. } => Some((kind, flags)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(crate::player::flight::take_off(&mut player, 0.0));
        player.set_fly_owed = true;
        player.vertical.resync(true, false, true, true, false);
        let up = base | move_flags::FLYING | move_flags::ASCENDING;
        assert_eq!(
            frame(&mut player, up, 0.0),
            vec![(MoveKind::SetFly, up), (MoveKind::StartAscend, up)]
        );
        assert!(!player.set_fly_owed, "sent once");
        crate::player::flight::land(&mut player);
        player.set_fly_owed = true;
        assert_eq!(
            frame(&mut player, base, 3.0).first(),
            Some(&(MoveKind::SetFly, base))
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

    /// One frame's sends, each as its kind, flags, orientation and pitch.
    fn frame_sends(
        tx: &Sender<ClientCommand>,
        rx: &crossbeam_channel::Receiver<ClientCommand>,
        player: &mut Player,
        flags: MoveFlags,
        pitch: f32,
        arc: ArcEdges,
        now: f32,
    ) -> Vec<(MoveKind, MoveFlags, f32, f32)> {
        stream_self_movement(
            tx,
            player,
            flags,
            pitch,
            arc,
            now,
            &[],
            None,
            None,
            no_skip(),
        );
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::Move {
                    kind,
                    flags,
                    orientation,
                    pitch,
                    ..
                } => Some((kind, flags, orientation, pitch)),
                _ => None,
            })
            .collect()
    }

    fn kinds(sends: &[(MoveKind, MoveFlags, f32, f32)]) -> Vec<MoveKind> {
        sends.iter().map(|s| s.0).collect()
    }

    /// `0x71ae80`: a mouse sweep of one degree a frame reports its facing on the first frame and
    /// then each time it is 0.1 rad past the last report, every sixth frame.
    #[test]
    fn a_mouse_sweep_reports_its_facing_each_tenth_of_a_radian() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD,
            ..Default::default()
        };
        let step = 1f32.to_radians();
        let mut at = Vec::new();
        for i in 0..30 {
            player.face_yaw = 0.5 + step * i as f32;
            let arc = ArcEdges {
                facing_set: true,
                ..Default::default()
            };
            let out = frame_sends(
                &tx,
                &rx,
                &mut player,
                move_flags::FORWARD,
                0.0,
                arc,
                0.01 * i as f32,
            );
            if !out.is_empty() {
                assert_eq!(kinds(&out), vec![MoveKind::SetFacing], "frame {i}");
                at.push(i);
            }
        }
        assert_eq!(at, vec![0, 6, 12, 18, 24]);
    }

    /// A nudge under 0.1 rad sends nothing, and any movement send, a heartbeat here, is the new
    /// reference (`0x71f0c0` stamps every send).
    #[test]
    fn a_small_nudge_is_silent_and_every_send_moves_the_reference() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            move_flags: move_flags::FORWARD,
            ..Default::default()
        };
        let set = || ArcEdges {
            facing_set: true,
            ..Default::default()
        };
        let f = move_flags::FORWARD;
        player.face_yaw = 1.0;
        assert_eq!(
            kinds(&frame_sends(&tx, &rx, &mut player, f, 0.0, set(), 0.0)),
            vec![MoveKind::SetFacing]
        );
        player.face_yaw = 1.05;
        assert!(frame_sends(&tx, &rx, &mut player, f, 0.0, set(), 0.1).is_empty());
        let beat = ArcEdges {
            heartbeat: Some(([0.0; 3], 1.05)),
            ..Default::default()
        };
        assert_eq!(
            kinds(&frame_sends(&tx, &rx, &mut player, f, 0.0, beat, 0.6)),
            vec![MoveKind::Heartbeat]
        );
        player.face_yaw = 1.12;
        assert!(
            frame_sends(&tx, &rx, &mut player, f, 0.0, set(), 0.7).is_empty(),
            "0.12 from the last facing report, but 0.07 from the heartbeat"
        );
    }

    /// A flyer's mouse pitch reports `SET_PITCH` each 0.1 rad off the last send (`0x74151e`); on
    /// land the pitch is not reported (`0x7414c5`).
    #[test]
    fn a_flyers_pitch_reports_each_tenth_of_a_radian_and_a_walkers_never() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let flying = move_flags::FLYING | move_flags::CAN_FLY;
        let mut player = Player {
            move_flags: flying,
            ..Default::default()
        };
        let mut at = Vec::new();
        for i in 0..5 {
            let pitch = 0.06 * i as f32;
            let arc = ArcEdges {
                pitch_set: Some(pitch - 0.06),
                ..Default::default()
            };
            let out = frame_sends(&tx, &rx, &mut player, flying, pitch, arc, 0.01 * i as f32);
            if !out.is_empty() {
                assert_eq!(kinds(&out), vec![MoveKind::SetPitch]);
                assert_eq!(out[0].3, pitch, "the packet carries the new pitch");
                at.push(i);
            }
        }
        assert_eq!(at, vec![0, 2, 4]);

        let mut walker = Player::default();
        for i in 0..5 {
            let arc = ArcEdges {
                pitch_set: Some(0.0),
                ..Default::default()
            };
            let out = frame_sends(
                &tx,
                &rx,
                &mut walker,
                MoveFlags::empty(),
                0.3 * i as f32,
                arc,
                0.0,
            );
            assert!(out.is_empty(), "frame {i}");
        }
    }

    /// The facing event runs ahead of the pitch event (`0x6025c5`, `0x6025f4`): a frame that sets
    /// both reports the facing with the pitch before the set, then the pitch.
    #[test]
    fn a_facing_report_carries_the_pitch_from_before_the_frames_set() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let flying = move_flags::FLYING | move_flags::CAN_FLY;
        let mut player = Player {
            move_flags: flying,
            face_yaw: 2.0,
            ..Default::default()
        };
        let arc = ArcEdges {
            facing_set: true,
            pitch_set: Some(0.1),
            ..Default::default()
        };
        let out = frame_sends(&tx, &rx, &mut player, flying, 0.4, arc, 0.0);
        assert_eq!(kinds(&out), vec![MoveKind::SetFacing, MoveKind::SetPitch]);
        assert_eq!(out[0].3, 0.1);
        assert_eq!(out[1].3, 0.4);
    }

    /// The pitch keys' commands go out while flying (`0x6eff38`-`0x6effff` into `0x7413f0`) and
    /// not on land.
    #[test]
    fn the_pitch_keys_send_their_start_and_stop_while_flying() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let flying = move_flags::FLYING | move_flags::CAN_FLY;
        let mut player = Player {
            move_flags: flying,
            ..Default::default()
        };
        let key = |k| ArcEdges {
            pitch_key: Some(k),
            ..Default::default()
        };
        let up = frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.0,
            key(MoveKind::StartPitchUp),
            0.0,
        );
        assert_eq!(kinds(&up), vec![MoveKind::StartPitchUp]);
        let stop = frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.2,
            key(MoveKind::StopPitch),
            0.2,
        );
        assert_eq!(kinds(&stop), vec![MoveKind::StopPitch]);

        let mut walker = Player::default();
        let none = MoveFlags::empty();
        assert!(frame_sends(
            &tx,
            &rx,
            &mut walker,
            none,
            0.0,
            key(MoveKind::StartPitchDown),
            0.0
        )
        .is_empty());
    }

    /// A full-speed turner defers a turn start (`0x7219f0`): it goes out past 100 ms (`0x721b90`);
    /// a stop inside the wait sends a `SET_FACING` for the turn made, or nothing under 0.1 rad.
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
        let turn = |player: &mut Player, flags, facing: f32, now| {
            let (tx, rx) = crossbeam_channel::unbounded();
            player.face_yaw = facing;
            frame_sends(&tx, &rx, player, flags, 0.0, ArcEdges::default(), now)
        };
        // Held past the wait: the start goes out by itself, then the stop.
        let mut player = fresh();
        assert!(turn(&mut player, left, 0.0, 0.0).is_empty());
        assert!(turn(&mut player, left, 0.05, 0.05).is_empty());
        assert_eq!(
            kinds(&turn(&mut player, left, 0.15, 0.15)),
            vec![MoveKind::StartTurnLeft]
        );
        assert_eq!(
            kinds(&turn(&mut player, none, 0.2, 0.2)),
            vec![MoveKind::StopTurn]
        );
        // Released inside the wait: the facing made goes as a set.
        let mut player = fresh();
        turn(&mut player, left, 0.0, 0.0);
        assert_eq!(
            kinds(&turn(&mut player, none, 0.3, 0.05)),
            vec![MoveKind::SetFacing]
        );
        assert!(turn(&mut player, none, 0.3, 0.5).is_empty());
        // Released inside the wait under 0.1 rad: nothing at all.
        let mut player = fresh();
        turn(&mut player, left, 0.0, 0.0);
        assert!(turn(&mut player, none, 0.05, 0.05).is_empty());
        assert!(turn(&mut player, none, 0.05, 0.5).is_empty());
        // Without the second word's `0x8` the start goes at once.
        let mut player = Player::default();
        assert_eq!(
            kinds(&turn(&mut player, left, 0.0, 0.0)),
            vec![MoveKind::StartTurnLeft]
        );
    }

    /// A full-speed pitcher defers a pitch start (`0x721ac0`): it goes out past 100 ms
    /// (`0x721be7`); a stop inside the wait sends a `SET_PITCH` for the pitch made, or nothing
    /// when it is under 0.1 rad.
    #[test]
    fn a_full_speed_pitchers_start_waits_and_a_quick_stop_reports_a_set() {
        let flying = move_flags::FLYING | move_flags::CAN_FLY;
        let key = |k| ArcEdges {
            pitch_key: Some(k),
            ..Default::default()
        };
        let fresh = || {
            let mut player = Player {
                move_flags: flying,
                ..Default::default()
            };
            player.modes.flags2 = FULL_SPEED_PITCHING;
            player.reported_angles.stamp(0.0, 0.0, true);
            player
        };
        let (tx, rx) = crossbeam_channel::unbounded();

        // Held past the wait: the start goes out by itself, then the stop.
        let mut player = fresh();
        assert!(frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.0,
            key(MoveKind::StartPitchUp),
            0.0
        )
        .is_empty());
        assert!(frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.05,
            ArcEdges::default(),
            0.05
        )
        .is_empty());
        let late = frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.15,
            ArcEdges::default(),
            0.15,
        );
        assert_eq!(kinds(&late), vec![MoveKind::StartPitchUp]);
        let stop = frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.2,
            key(MoveKind::StopPitch),
            0.2,
        );
        assert_eq!(kinds(&stop), vec![MoveKind::StopPitch]);

        // Released inside the wait: the pitch made goes as a set.
        let mut player = fresh();
        frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.0,
            key(MoveKind::StartPitchUp),
            0.0,
        );
        let quick = frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.3,
            key(MoveKind::StopPitch),
            0.05,
        );
        assert_eq!(kinds(&quick), vec![MoveKind::SetPitch]);
        assert!(
            frame_sends(&tx, &rx, &mut player, flying, 0.3, ArcEdges::default(), 0.5).is_empty()
        );

        // Released inside the wait under 0.1 rad: nothing at all.
        let mut player = fresh();
        frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.0,
            key(MoveKind::StartPitchUp),
            0.0,
        );
        assert!(frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.05,
            key(MoveKind::StopPitch),
            0.05
        )
        .is_empty());
        assert!(frame_sends(
            &tx,
            &rx,
            &mut player,
            flying,
            0.05,
            ArcEdges::default(),
            0.5
        )
        .is_empty());
    }

    /// A root grant acks first; its event then sends one stop for the cleared direction bits
    /// (`0x6e9870`): `STOP` for forward or back, else `STOP_STRAFE`, carrying the root; a still
    /// mover sends only the ack.
    #[test]
    fn a_root_acks_then_sends_one_stop_for_the_cleared_direction() {
        let root = OwedAck::Mode {
            msg: crate::net::MoveModeMessage {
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

    /// The input commands' packets carry the status they ran in, ahead of the update: a turn
    /// start reports the facing before the frame's turn.
    #[test]
    fn a_turn_start_reports_the_facing_before_the_frames_turn() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut player = Player {
            face_yaw: 0.0251,
            ..Default::default()
        };
        let arc = ArcEdges {
            verb: Some(WireStatus {
                flags: move_flags::LEFT,
                pos: [0.0; 3],
                facing: 0.0,
                pitch: 0.0,
                fall_time: 0,
                jump: None,
                transport: None,
            }),
            ..Default::default()
        };
        let out = frame_sends(&tx, &rx, &mut player, move_flags::LEFT, 0.0, arc, 0.0);
        assert_eq!(kinds(&out), vec![MoveKind::StartTurnLeft]);
        assert_eq!(out[0].2, 0.0);
    }
}
