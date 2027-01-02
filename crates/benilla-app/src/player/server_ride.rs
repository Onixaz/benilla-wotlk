//! A server path on the unit we drive (an `SMSG_MONSTER_MOVE` naming it: a charge, a taxi, a
//! fear's run): built on the mover's own block (`0x73c8e0`), moved by its update (`0x6f09f0`,
//! each step through the frame `0x762e00`) while the input yields to it (`0x5fa060`), and owed back
//! as `CMSG_MOVE_SPLINE_DONE` when it ends or is put at its end (`0x6eae70` -> `0x71f210`).

use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_assets::coords::bevy_to_wow;
use benilla_movement::math::Vec3 as MVec3;
use benilla_movement::spline::Path;
use benilla_movement::world::FacetSource;
use bevy::prelude::*;

use crate::net::{MoveEventCue, Spline, SplineStopped};
use crate::units::creature_anim::{move_flags, BodyTwist, FallStart, MovementState};
use benilla_session::net::{
    ClientCommand, DrivenCreate, DrivenMove, Embodied, GuidIndex, NetCommands, ObjectStore,
};

use super::driven::{self, Asked, Deck};
use super::{movement_net, Player};

/// The yaw of a pure-Y facing rotation, as the net bridge and `sample_splines` write it; Bevy yaw
/// equals the WoW orientation, so this is both `face_yaw` and the wire orientation.
pub(super) fn yaw_of(rotation: Quat) -> f32 {
    rotation.to_euler(EulerRot::YXZ).0
}

/// What the path's frame needs from the world: the streamed facets, the transports and the
/// other units a final facing may face.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct RideWorld<'w, 's> {
    facets: benilla_world::terrain_stream::WorldFacets<'w>,
    transports: super::TransportQuery<'w, 's>,
    index: Res<'w, GuidIndex>,
    others: Query<'w, 's, &'static Transform, Without<Embodied>>,
}

impl RideWorld<'_, '_> {
    /// Where the unit `guid` names stands, WoW axes.
    fn target(&self, guid: u64) -> Option<MVec3> {
        let t = self
            .index
            .0
            .get(&guid)
            .and_then(|&e| self.others.get(e).ok())?;
        let [x, y, z] = bevy_to_wow(t.translation);
        Some(MVec3::new(x, y, z))
    }
}

/// Builds each path held until a body was driven and our create's onto the block (a monster move
/// is built at its receipt, [`build_ride_at_receipt`]), then runs the block's path for the frame and mirrors it into [`Player`] and the body; a path that ends or never starts is
/// acked. Runs at the head of `control`, which yields to the ride (`Player::server_riding`). Each
/// step that sends or builds runs whole with the `World` lent, its mover syncs (`0x73d18b`,
/// `0x71f28a`) run, their raises fired, before the next.
pub(super) fn drive_self_ride(world: &mut World, idle_ms: u32) {
    if !build_held(world, idle_ms) {
        return;
    }
    let Ok(step) = world.run_system_cached_with(ride_step, idle_ms) else {
        return;
    };
    // A done syncs at its own time, the update's (`0x5fbbc0` at `0x71f28a`, its time `0x71f21b`).
    for _ in 0..step.syncs {
        super::mover_sync::sync_at(world, true, idle_ms);
    }
    if step.rode {
        let _ = world.run_system_cached(mirror_body);
    }
}

/// A monster move on the unit we drive built at its receipt, ahead of the next packet's handler
/// (`0x73c8e0` from `0x73f64e`): its path is on the block from then on (`0x6eb680`), which the
/// mover setter's gate reads (`0x7290c1`-`0x7290d8`), and its sync runs (`0x73d18b`).
pub(crate) fn build_ride_at_receipt(world: &mut World) {
    let now_ms = crate::runtime::async_clock::now(world);
    build_held(world, now_ms);
    // A path that did not start leaves no walk beside it, only the facing it gave the block.
    let facing = world
        .get_resource::<Player>()
        .and_then(|p| (p.active && !p.detached && !p.server_riding).then_some(p.face_yaw));
    if let Some(facing) = facing {
        let mut walk = world.query_filtered::<Entity, (With<Embodied>, With<Spline>)>();
        if let Ok(e) = walk.single(world) {
            world
                .entity_mut(e)
                .remove::<Spline>()
                .insert(crate::net::WalkEndFacing(
                    benilla_protocol::MonsterMoveFacing::Angle(facing),
                ));
        }
    }
}

/// The paths named on the unit we drive and not yet built, each built as of its arrival in the
/// order read, creates ahead of moves, at the clock its step read (`now_ms`); false while no body
/// is driven, the paths then held.
fn build_held(world: &mut World, now_ms: u32) -> bool {
    let Ok(Some(held)) = world.run_system_cached_with(ride_head, now_ms) else {
        return false;
    };
    for (at, ride) in held {
        let syncs = world
            .run_system_cached_with(take_one, (at, ride))
            .unwrap_or(0);
        sync_each(world, syncs);
    }
    true
}

/// The syncs a path's build owes, each with the `World` lent at the clock now (`0x86ae20` at
/// `0x73d17e`, `0x5fbbc0` at `0x73d18b`).
fn sync_each(world: &mut World, syncs: u8) {
    for _ in 0..syncs {
        super::mover_sync::sync_at_site(world, true);
    }
}

/// Our embodied body, as the path's steps read and write it.
type RideBody<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Transform,
        Option<&'static Spline>,
        Option<&'static SplineStopped>,
        Option<&'static mut MovementState>,
        Option<&'static mut BodyTwist>,
        Option<&'static ObjectStore>,
        Option<&'static mut MoveEventCue>,
    ),
    With<Embodied>,
>;

/// The ride's head: a detach or a body not yet driven holds or drops the paths, a teleport since
/// last frame voids the one under way; `Some` with the held paths to build.
fn ride_head(
    In(now_ms): In<u32>,
    mut commands: Commands,
    mut player: ResMut<Player>,
    mut moves: MessageReader<DrivenMove>,
    mut created: MessageReader<DrivenCreate>,
    q: RideBody,
) -> Option<Vec<(u32, HeldRide)>> {
    // A free-fly detach abandons the ride (the server still ends it).
    if player.detached {
        moves.clear();
        created.clear();
        let p = &mut *player;
        p.held_rides.clear();
        if p.driven.path.take().is_some() {
            p.driven.block.release_path();
        }
        p.server_riding = false;
        return None;
    }
    // Until we drive a body, a path is held, not lost: the server resumes a taxi in the packet
    // after the world verify, while we still load.
    let body = q.single();
    if !player.active || body.is_err() {
        hold(&mut player, &mut created, &mut moves, now_ms);
        return None;
    }
    let (entity, _, spline, stopped, ..) = body.ok()?;
    // A teleport since last frame voids the path and owes no ack: the server ignores a done while
    // its teleport is pending, and mirroring the stale path would undo the snap.
    if std::mem::take(&mut player.ride_abort) {
        let p = &mut *player;
        if p.driven.path.take().is_some() {
            p.driven.block.release_path();
        }
        if spline.is_some() {
            commands.entity(entity).remove::<Spline>();
        }
        if stopped.is_some() {
            commands.entity(entity).remove::<SplineStopped>();
        }
        if p.server_riding {
            p.server_riding = false;
            p.move_flags = MoveFlags::empty();
            p.airborne_since = None;
            p.vel_y = 0.0;
            p.horiz_vel = Vec3::ZERO;
        }
    }
    hold(&mut player, &mut created, &mut moves, now_ms);
    Some(std::mem::take(&mut player.held_rides))
}

/// One held path built (`0x6f1240`, `0x73c8e0`); the syncs it owes.
fn take_one(
    In((at, ride)): In<(u32, HeldRide)>,
    net: Res<NetCommands>,
    mut player: ResMut<Player>,
    world: RideWorld,
) -> u8 {
    let decks = driven::decks(&world.transports);
    let target = |g: u64| world.target(g);
    let mut source = world.facets.source();
    take_held(&mut player, at, ride, &decks, &mut source, &target, &net)
}

/// What the path's frame did: whether it rode the block's path, and the syncs its done owes.
#[derive(Default)]
struct RideStep {
    rode: bool,
    syncs: u8,
}

/// The path's frame at the idle's clock (`0x6f1492`), the one the body's update runs at: the block's
/// own path, or a vehicle seat's on the rider's legacy walk.
fn ride_step(
    In(now_ms): In<u32>,
    net: Res<NetCommands>,
    mut commands: Commands,
    mut player: ResMut<Player>,
    world: RideWorld,
    q: RideBody,
) -> RideStep {
    let Ok((entity, transform, spline, stopped, _, _, store, _)) = q.single() else {
        return RideStep::default();
    };
    // A seat's path is the rider's walk, which ends in its own step below.
    if player.driven.path.as_ref().is_some_and(Path::live)
        || (player.server_riding && player.seat.is_none())
    {
        let decks = driven::decks(&world.transports);
        let target = |g: u64| world.target(g);
        let mut source = world.facets.source();
        let ghost = store.is_some_and(|s| s.0.player_flags() & 0x10 != 0);
        let syncs = ride_frame(
            &mut player,
            now_ms,
            ghost,
            &decks,
            &mut source,
            &target,
            &net,
        );
        return RideStep { rode: true, syncs };
    }
    // A vehicle seat's path, on the rider's legacy walk: mirrored, and acked at its end.
    let syncs = legacy_seat_ride(
        &mut player,
        &mut commands,
        entity,
        transform,
        spline,
        stopped,
        &net,
    );
    RideStep { rode: false, syncs }
}

/// The ridden block into the body: its pose, the animation's motion, no counter-twist.
fn mirror_body(mut commands: Commands, mut player: ResMut<Player>, mut q: RideBody) {
    let Ok((entity, mut transform, spline, _, motion, twist, _, cue)) = q.single_mut() else {
        return;
    };
    if let Some(found) = player.driven.repick.take() {
        if let Some(mut cue) = cue {
            cue.tell(found);
        }
    }
    let p = &*player;
    let b = &p.driven.block;
    transform.translation = p.pos;
    // A swimmer or flyer on its path draws its pitch (`0x71fd80` -> `0x719a90`); any other
    // tilt is the block's floor normal, which a flying path banks (`0x98ca00`).
    let afloat =
        b.flags & (benilla_movement::flags::SWIMMING | benilla_movement::flags::FLYING) != 0;
    transform.rotation = crate::units::creature_anim::smoothed_swim_rotation(
        p.face_yaw,
        if afloat { b.pitch } else { 0.0 },
        0.0,
    );
    if let Some(mut motion) = motion {
        motion.speed = b.move_speed(false) as f32;
        motion.base_speed = None;
        motion.vertical_speed = p.vel_y;
        motion.air = Some(crate::units::creature_anim::AirState::of(b));
        motion.fall = p.fall;
        motion.flags = p.move_flags;
        motion.stand_state = 0;
    }
    // Moving forward puts the body on the aim (the `flags & 0x2003` snap), so no
    // counter-twist; `control`, the gap's normal owner, is parked behind the ride guard.
    if let Some(mut twist) = twist {
        twist.yaw_gap = 0.0;
    }
    if !player.server_riding && spline.is_some() {
        commands.entity(entity).remove::<Spline>();
    }
}

/// A path named on the unit we drive: our create's, or a monster move's.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum HeldRide {
    Create(benilla_protocol::CreateSpline),
    Move(DrivenMove),
}

/// Queues this frame's paths with their arrival time, creates ahead of moves as they are read.
fn hold(
    player: &mut Player,
    created: &mut MessageReader<DrivenCreate>,
    moves: &mut MessageReader<DrivenMove>,
    now_ms: u32,
) {
    let held = &mut player.held_rides;
    held.extend(
        created
            .read()
            .map(|c| (now_ms, HeldRide::Create(c.0.clone()))),
    );
    held.extend(moves.read().map(|m| (now_ms, HeldRide::Move(m.clone()))));
}

/// Builds one held path as of its arrival time `at`; returns the syncs it owes.
fn take_held(
    player: &mut Player,
    at: u32,
    ride: HeldRide,
    decks: &[Deck],
    world: &mut dyn FacetSource,
    target: &dyn Fn(u64) -> Option<MVec3>,
    net: &NetCommands,
) -> u8 {
    // Built, the move re-picks the base (`0x73d28c`), whenever its packet came.
    player.driven.repick.event(true);
    match ride {
        HeldRide::Create(c) => {
            // `0x6f1240`: our own create's path, as it copies any unit's.
            let d = &mut player.driven;
            let p = crate::net::created_path(&mut d.block, &c, at);
            p.sync(&mut d.block);
            d.path = Some(p);
            0
        }
        HeldRide::Move(m) => take_move(player, &m, at, decks, world, target, net),
    }
}

/// A monster move on the unit we drive (`0x73c8e0`): the packet's transport forced on
/// (`0x73c926`), a change told at once, from the block as the change leaves it and ahead of the
/// path (`0x6f0cd7`), then the path built against the block and started, or the block put at its
/// end; a path that does not start is dropped from our block and owed back at once (`0x6f11b0` ->
/// `0x6eae70`). With no mover it syncs none (`0x73d161`) and owes none, the ended path staying
/// marked `0x400` (`0x6eaecb`). Returns the syncs it owes.
fn take_move(
    player: &mut Player,
    m: &DrivenMove,
    now_ms: u32,
    decks: &[Deck],
    world: &mut dyn FacetSource,
    target: &dyn Fn(u64) -> Option<MVec3>,
    net: &NetCommands,
) -> u8 {
    let changed = player
        .driven
        .take_transport(m.transport.unwrap_or(0), decks);
    // The active mover's alone (`0x6f0c91`-`0x6f0cad`), and refused under a path without `0x400`
    // (`0x71ef4b`), as no `0x38d` is let through (`0x9904e0`).
    if changed && !player.control_lost && !player.path_holds() {
        let st = block_status(player, &player.driven.block, decks, None);
        movement_net::transport_forced(&net.0, player, st);
    }
    let d = &mut player.driven;
    let mut body = crate::net::UnitBody {
        block: d.block,
        path: d.path.take(),
        lists: std::mem::take(&mut d.lists),
        listed: true,
        ..Default::default()
    };
    let fallback = m.target.map(|[x, y, z]| MVec3::new(x, y, z));
    crate::net::body_monster_move(
        &mut body,
        m.start,
        m.spline_id,
        m.stop,
        m.flags,
        m.duration_ms,
        &m.waypoints,
        m.facing,
        m.arc,
        None,
        now_ms,
        |g| target(g).or(fallback),
        world,
    );
    d.block = body.block;
    d.lists = body.lists;
    d.path = body.path;
    super::move_trace::ride_built(m, d.path.as_ref(), &d.block);
    let d = &mut player.driven;
    if let Some(p) = d.path.as_ref().filter(|p| p.live()) {
        // An arc with no delay leaves the ground at once: the jump event, or the knockback's for a
        // path that keeps its facing (`0x6e9702`, `0x6e9735`, `0x6e9769`).
        if d.block.on_parabola() {
            player.fall = Some(if p.flags & benilla_movement::spline::FIXED_FACING != 0 {
                FallStart::Knockback(now_ms)
            } else {
                FallStart::Jump(now_ms)
            });
        }
        // The sync's mover refuses the input's moves under the path (`0x5fa060`).
        player.server_riding = true;
        // The built path syncs the mover (`0x73d18b`).
        return u8::from(!player.control_lost);
    }
    if player.control_lost {
        player.server_riding = false;
        mirror(player, decks);
        return 0;
    }
    let mut syncs = 1;
    if let Some(p) = d.path.take() {
        let b = driven::drop_path(&mut d.block);
        player.server_riding = false;
        mirror(player, decks);
        syncs += send_done(net, player, p.id, &b, decks);
    }
    syncs
}

/// The path's frame: the block's update (`0x6f09f0`) plots it and moves the body; the block goes
/// back into [`Player`], and a path that ran out is owed back (`0x6eae70`). Returns the syncs it owes.
fn ride_frame(
    player: &mut Player,
    now_ms: u32,
    ghost: bool,
    decks: &[Deck],
    world: &mut dyn FacetSource,
    target: &dyn Fn(u64) -> Option<MVec3>,
    net: &NetCommands,
) -> u8 {
    let mover = benilla_movement::query::Mover {
        locally_controlled: true,
        active_mover: !player.control_lost,
        ghost,
    };
    super::move_trace::block("in", now_ms, &player.driven.block);
    let mut run = driven::Run {
        now_ms,
        held: false,
        mover,
        asked: Asked {
            fall: player.fall,
            ..Default::default()
        },
        events: false,
        waiting: false,
        packet_offset: 0,
        flags2: player.modes.flags2,
        seat: player.seat,
        stage: driven::Stage::Start,
    };
    let p = &mut *player;
    let send = super::movement_net::SendMemory {
        angles: &mut p.reported_angles,
        told_falling: &mut p.told_falling,
        turn: &mut p.deferred_turn,
        pitch: &mut p.deferred_pitch,
    };
    // A path frame runs no events, so its update never stops for a sync, asks for liquid or waits
    // on a transport.
    p.driven
        .step(&mut run, decks, world, target, &|_| false, &|_| true, send);
    let asked = run.asked;
    player.fall = asked.fall;
    super::move_trace::block("out", now_ms, &player.driven.block);
    super::move_trace::ride(now_ms, player.driven.path.as_ref(), &player.driven.block);
    mirror(player, decks);
    if let Some((id, b)) = asked.spline_done {
        player.server_riding = false;
        let syncs = send_done(net, player, id, &b, decks);
        // The input's halted bits clear (`0x5f95e0` at `0x71f280`), so the done's sync takes up
        // the keys still held.
        player.synced.halt();
        syncs
    } else {
        player.server_riding = player.driven.path.as_ref().is_some_and(Path::live);
        0
    }
}

/// The block back into [`Player`]: the pose, the deck, the flags the stream and the animation
/// read, the fall and the speed.
fn mirror(p: &mut Player, decks: &[Deck]) {
    let b = p.driven.block;
    p.pos = p.driven.world_pos(decks);
    p.face_yaw = p.driven.world_facing(decks);
    p.model_yaw = p.face_yaw;
    p.driven.wrote = Some((p.pos, p.face_yaw));
    mirror_word(p);
    p.horiz_vel = Vec3::ZERO;
    p.ride = decks
        .iter()
        .find(|d| d.guid == b.transport)
        .map(|d| super::state::PlayerRide {
            entity: d.entity,
            guid: d.guid,
            local_pos: benilla_assets::coords::wow_to_bevy([
                b.position.x,
                b.position.y,
                b.position.z,
            ]),
            boat_yaw: d.yaw,
        });
}

/// The block's word back into [`Player`]: the pitch, swimming, flight, the fall and its speed,
/// and while a path holds the block, the word the stream sends. [`mirror`] runs it each path
/// frame, and the swim decision after it applies a verb at once on a live path
/// ([`super::swim::decide_on_path`]).
pub(super) fn mirror_word(p: &mut Player) {
    let b = p.driven.block;
    let bf = b.flags;
    p.mover_pitch = b.pitch;
    p.swimming = bf & benilla_movement::flags::SWIMMING != 0;
    p.flying = bf & benilla_movement::flags::FLYING != 0;
    let falling = bf & benilla_movement::flags::FALLING != 0;
    p.airborne_since = None;
    // A fall under way as the path took us goes on to its landing (`0x6eb22a`-`0x6eb24e`).
    p.fall = FallStart::of(p.fall, &b);
    p.vel_y = if falling {
        -(benilla_movement::fall::fall_speed(&b) as f32)
    } else {
        0.0
    };
    // The word the stream last sent stays the path's until `control` streams the stop the done
    // leaves (`0x6eb2ae`).
    if p.driven.path.is_some() {
        p.move_flags = movement_net::outbound_flags(bf, b.transport != 0);
    }
}

/// The status block `b` carries on the wire (`0x71f0c0`): its outbound word, its place and facing
/// in the world, the pitch it reports, the fall's clock and tail, and its deck's pose; at `time` on
/// the packet clock, `None` for the time of the write.
fn block_status(
    p: &Player,
    b: &benilla_movement::block::MoveBlock,
    decks: &[Deck],
    time: Option<u32>,
) -> movement_net::WireStatus {
    use benilla_movement::flags as bf;
    let flags = movement_net::outbound_flags(b.flags, b.transport != 0);
    let deck = decks.iter().find(|d| d.guid == b.transport);
    let facing = b.facing + deck.map_or(0.0, |d| d.matrix.rows[0][1].atan2(d.matrix.rows[0][0]));
    let transport = deck.map(|d| benilla_protocol::TransportPose {
        guid: d.guid,
        pos: benilla_protocol::wire::Vector3d {
            x: b.position.x,
            y: b.position.y,
            z: b.position.z,
        },
        orientation: b.facing.rem_euclid(std::f32::consts::TAU),
        seat: -1,
        time: Default::default(),
    });
    movement_net::WireStatus {
        flags,
        pos: bevy_to_wow(driven::world_of(b, decks)),
        facing: facing.rem_euclid(std::f32::consts::TAU),
        pitch: if movement_net::pitches(flags, p.move_flags2()) {
            b.pitch
        } else {
            0.0
        },
        fall_time: b.fall_time_ms,
        jump: (b.flags & bf::FALLING != 0).then_some(benilla_protocol::JumpInfo {
            zspeed: b.fall_velocity,
            cos_angle: b.move_dir_2d.x,
            sin_angle: b.move_dir_2d.y,
            xy_speed: b.current_speed,
        }),
        transport,
        time,
    }
}

/// `CMSG_MOVE_SPLINE_DONE` for path `id` with the status the dropped path left (`0x71f210`);
/// returns the sync it owes.
pub(super) fn send_done(
    net: &NetCommands,
    p: &mut Player,
    id: u32,
    b: &benilla_movement::block::MoveBlock,
    decks: &[Deck],
) -> u8 {
    let st = block_status(p, b, decks, None);
    p.told_falling = st.flags.intersects(move_flags::FALLING);
    super::move_trace::ride_done(id, b);
    let _ = net.0.send(ClientCommand::MoveSplineDone {
        flags: st.flags,
        flags2: p.move_flags2(),
        pos: st.pos,
        orientation: st.facing,
        pitch: st.pitch,
        fall_time: st.fall_time,
        jump: st.jump,
        transport: p.transport_clock.fill_mover(st.transport),
        spline_id: id,
    });
    // The done syncs the mover after it goes (`0x71f28a`).
    1
}

/// What the swim decision on a live path needs to send its verb at once ([`send_swim_verb`]).
pub(super) struct PathSend<'a> {
    pub(super) net: &'a NetCommands,
    pub(super) decks: &'a [Deck],
    /// The update's time on the movement clock, ms, and the clock in seconds.
    pub(super) now_ms: u32,
    pub(super) now: f32,
}

/// The swim start's `MSG_MOVE_START_SWIM` (`0x6ee9d7`) or the stop's `MSG_MOVE_STOP_SWIM`
/// (`0x6eeb09`) at once, as the verb applies on a live path (`0x7413f0` -> `0x71f0c0`): the send's
/// gate refuses a message under a live path but these, which `0x9904e0` lets through (`0x71ef20`
/// at `0x71ef4b`). It carries the block's status after the verb at the update's time, drops any
/// deferred start behind it unsent as that gate refuses it (`0x741557` -> `0x721c20`), and sets
/// the heartbeat's deadline from it (`0x6e9b70` at `0x71f1d7`). The word it sent is the stream's
/// last, so the path's end sends it no more: [`mirror_word`], which the decision runs next, writes
/// it into `move_flags`.
pub(super) fn send_swim_verb(p: &mut Player, start: bool, send: &PathSend) {
    // The update's time on the packet clock: `now_ms` plus the packet clock less the movement
    // clock, taken now as the drive's own sends take it, which is the packet clock now.
    let time = benilla_protocol::client_uptime_ms();
    let st = block_status(p, &p.driven.block, send.decks, Some(time));
    send_swim_status(p, start, send, st);
}

/// [`send_swim_verb`] on a vehicle seat's path on our body, which the legacy walk moves and no
/// block path holds: the status is the seat's ([`seat_status`]), its word as the stop left the
/// block (`0x98bff0`, [`movement_net::swim_stopped_word`]) with a fall's tail from it, since 12340
/// builds the message from the block (`0x71f0c0`).
pub(super) fn send_swim_verb_on_seat(p: &mut Player, start: bool, send: &PathSend) {
    let mut st = seat_status(p, Some(benilla_protocol::client_uptime_ms()));
    if !start {
        let b = &p.driven.block;
        st.flags = movement_net::swim_stopped_word(st.flags, b, p.move_flags2());
        (st.fall_time, st.jump) = movement_net::fall_tail_of(b);
    }
    send_swim_status(p, start, send, st);
}

/// Our status on a vehicle seat's path on the legacy walk, at `time` on the packet clock: the
/// walk's word with the modes and the seat's tail, its place and facing in the world, at rest
/// (as the seat's done takes them, [`seat_done`]).
fn seat_status(p: &Player, time: Option<u32>) -> movement_net::WireStatus {
    let transport = p.seat.map(|s| s.tail(p.face_yaw));
    let mut flags = p.move_flags | p.modes.wire_flags();
    flags.set(move_flags::ON_TRANSPORT, transport.is_some());
    movement_net::WireStatus {
        flags,
        pos: bevy_to_wow(p.pos),
        facing: p.face_yaw.rem_euclid(std::f32::consts::TAU),
        pitch: p.wire_pitch(),
        fall_time: 0,
        jump: None,
        transport,
        time,
    }
}

/// The swim message with status `st` through the path gate, and the heartbeat's deadline from it.
fn send_swim_status(p: &mut Player, start: bool, send: &PathSend, st: movement_net::WireStatus) {
    let kind = if start {
        benilla_session::net::MoveKind::StartSwim
    } else {
        benilla_session::net::MoveKind::StopSwim
    };
    let flags2 = p.move_flags2();
    movement_net::send_on_live_path(&send.net.0, p, flags2, kind, st);
    p.last_heartbeat = send.now;
    p.driven.deadline = send.now_ms.wrapping_add(driven::HEARTBEAT_MS);
}

/// The per-frame tick behind the update on a live path (`0x6f14fd` -> `0x721b90`): a deferred
/// turn or pitch start past its 100 ms wait is dropped unsent, the send's path gate refusing it
/// (`0x71ef4b`), with only the facing and pitch stamped from the block (`0x71f0ee`, `0x71f115`).
pub(super) fn expire_deferred_on_path(p: &mut Player, send: &PathSend) {
    movement_net::expire_on_live_path(p, send.now_ms, |p| {
        block_status(p, &p.driven.block, send.decks, None)
    });
}

/// [`expire_deferred_on_path`] on a vehicle seat's path on the legacy walk, which 12340 holds on
/// the block as any path (`0x6f14fd` -> `0x721b90`): the angles stamped from the seat's status.
pub(super) fn expire_deferred_on_seat_path(p: &mut Player, send: &PathSend) {
    movement_net::expire_on_live_path(p, send.now_ms, |p| seat_status(p, None));
}

/// A vehicle seat's path on the unit we drive, which the vehicle's rider walk still moves: its
/// pose mirrored into [`Player`] each frame, and its end, or a stop with no walk, acked with the
/// newest id, or as control returns with no mover (`0x6eaecb`); returns the sync the done owes.
fn legacy_seat_ride(
    player: &mut Player,
    commands: &mut Commands,
    entity: Entity,
    transform: &Transform,
    spline: Option<&Spline>,
    stopped: Option<&SplineStopped>,
    net: &NetCommands,
) -> u8 {
    match spline {
        Some(spline) => {
            seat_ride_live(player, transform, spline);
            0
        }
        None if player.server_riding => {
            // The rider walk tells the path's end (`0x6eb1f5`), a stop's packet its own re-pick.
            player.pos = transform.translation;
            player.face_yaw = yaw_of(transform.rotation);
            player.model_yaw = player.face_yaw;
            player.server_riding = false;
            player.move_flags = MoveFlags::empty();
            player.airborne_since = None;
            player.vel_y = 0.0;
            player.horiz_vel = Vec3::ZERO;
            let spline_id = stopped.map_or(player.ride_spline_id, |s| s.0);
            if player.control_lost {
                commands.entity(entity).insert(SplineStopped(spline_id));
                return 0;
            }
            if stopped.is_some() {
                commands.entity(entity).remove::<SplineStopped>();
            }
            seat_done(
                net,
                player,
                bevy_to_wow(player.pos),
                player.face_yaw,
                spline_id,
            )
        }
        None if stopped.is_some() && !player.control_lost => {
            let id = stopped.expect("checked above").0;
            commands.entity(entity).remove::<SplineStopped>();
            seat_done(
                net,
                player,
                bevy_to_wow(transform.translation),
                yaw_of(transform.rotation),
                id,
            )
        }
        None => 0,
    }
}

/// A seat's path under way on the unit we drive: its pose into [`Player`], which yields to it.
fn seat_ride_live(player: &mut Player, transform: &Transform, spline: &Spline) {
    let yaw = yaw_of(transform.rotation);
    player.pos = transform.translation;
    player.face_yaw = yaw;
    player.model_yaw = yaw;
    player.server_riding = true;
    player.ride_spline_id = spline.id;
    player.move_flags = if spline.backward {
        move_flags::BACKWARD
    } else {
        move_flags::FORWARD
    };
    player.fall = None;
}

/// A monster move on our own body while another unit is the mover, on its own path and queue at
/// its receipt as on any unit (`0x73c8e0` from `0x73f64e`); `seat` names a vehicle seat's path.
/// A move that leaves no path puts our body at its end, faced as it says, with nothing walking it
/// and no done owed (`0x73d199`, `0x6f11b0` at `0x73d233`, `0x6eaecb`).
pub(crate) fn our_body_move_at_receipt(world: &mut World, m: DrivenMove, seat: bool) {
    // A known gap: after the setter stored our guid (`0x72910a`) and before the re-seat, 12340
    // builds the move on our body as the mover and syncs it (`0x73d161`, `0x5fbbc0` at
    // `0x73d18b`); here it reaches only the legacy walk's spline of our body.
    if world
        .get_resource::<Player>()
        .is_some_and(|p| p.foreign_mover.is_none())
    {
        return;
    }
    let now_ms = crate::runtime::async_clock::now(world);
    let Ok(Some((local, pos, yaw))) =
        world.run_system_cached_with(our_body_move, (now_ms, m, seat))
    else {
        return;
    };
    let mut q = world.query_filtered::<(
        Entity,
        &mut Transform,
        Option<&mut crate::game_world::transport::TransportRider>,
    ), With<benilla_session::net::SelfPlayer>>();
    let Ok((e, mut t, rider)) = q.single_mut(world) else {
        return;
    };
    // On a streamed deck the block holds the deck's frame, which the rider's pose is in.
    match (local.transport != 0, rider) {
        (true, Some(mut r)) => {
            r.local_pos = [local.position.x, local.position.y, local.position.z];
            r.local_orientation = local.facing;
        }
        _ => {
            t.translation = pos;
            t.rotation = Quat::from_rotation_y(yaw);
        }
    }
    world
        .entity_mut(e)
        .remove::<(Spline, SplineStopped, crate::net::DisplayFacing)>();
}

/// Our body's block is its last path's, else seeded where its body stands with its own speeds;
/// a move that leaves no path returns the block at its end and its world pose.
fn our_body_move(
    In((now_ms, m, seat)): In<(u32, DrivenMove, bool)>,
    mut player: ResMut<Player>,
    world: RideWorld,
    me: Query<
        (&Transform, Option<&benilla_session::net::UnitSpeeds>),
        With<benilla_session::net::SelfPlayer>,
    >,
) -> Option<(benilla_movement::block::MoveBlock, Vec3, f32)> {
    let seed = me.single().map_or_else(
        |_| Default::default(),
        |(t, speeds)| {
            let mut b = crate::net::UnitBody::created(
                bevy_to_wow(t.translation),
                yaw_of(t.rotation),
                0,
                0,
                0.0,
                &speeds.map(|s| s.0).unwrap_or_default(),
                None,
                now_ms,
            )
            .block;
            b.flags &= !benilla_movement::flags::FALLING;
            b
        },
    );
    let decks = driven::decks(&world.transports);
    let target = |g: u64| world.target(g);
    let mut source = world.facets.source();
    let build = (!seat).then_some(|body: &mut crate::net::UnitBody| {
        let mut d = driven::Driven {
            block: body.block,
            ..Default::default()
        };
        d.take_transport(m.transport.unwrap_or(0), &decks);
        body.block = d.block;
        let fallback = m.target.map(|[x, y, z]| MVec3::new(x, y, z));
        crate::net::body_monster_move(
            body,
            m.start,
            m.spline_id,
            m.stop,
            m.flags,
            m.duration_ms,
            &m.waypoints,
            m.facing,
            m.arc,
            None,
            now_ms,
            |g| target(g).or(fallback),
            &mut source,
        );
    });
    let end = super::wire_in::our_body_moved(&mut player, seed, now_ms, build)?;
    let d = driven::Driven {
        block: end,
        ..Default::default()
    };
    Some((end, d.world_pos(&decks), d.world_facing(&decks)))
}

/// A vehicle seat's monster move on the unit we drive, `guid`, on its body from its receipt
/// (`0x73c8e0`), so the mover setter's gate later in the poll reads it (`0x7290c1`-`0x7290d8`), or
/// over and owed back there (`0x6eae70`) by the mover alone (`0x6eaecb`).
pub(crate) fn seat_ride_at_receipt(world: &mut World, guid: u64) {
    let syncs = world
        .run_system_cached_with(seat_ride_taken, guid)
        .unwrap_or(0);
    sync_each(world, syncs);
}

fn seat_ride_taken(
    In(guid): In<u64>,
    net: Res<NetCommands>,
    self_guid: Res<benilla_session::net::SelfGuid>,
    mut commands: Commands,
    mut player: ResMut<Player>,
    q: RideBody,
) -> u8 {
    let Ok((entity, transform, spline, stopped, ..)) = q.single() else {
        return 0;
    };
    if player.driven.path.is_some() || player.mover(self_guid.0) != Some(guid) {
        return 0;
    }
    legacy_seat_ride(
        &mut player,
        &mut commands,
        entity,
        transform,
        spline,
        stopped,
        &net,
    )
}

/// The seat path's `CMSG_MOVE_SPLINE_DONE`, at rest under its modes, with the seat's tail; returns
/// the sync it owes.
fn seat_done(net: &NetCommands, p: &mut Player, pos: [f32; 3], facing: f32, id: u32) -> u8 {
    let transport = p.seat.map(|s| s.tail(facing));
    let mut flags = p.modes.wire_flags();
    if transport.is_some() {
        flags |= move_flags::ON_TRANSPORT;
    }
    let _ = net.0.send(ClientCommand::MoveSplineDone {
        flags,
        flags2: p.move_flags2(),
        pos,
        orientation: facing.rem_euclid(std::f32::consts::TAU),
        pitch: p.wire_pitch(),
        fall_time: 0,
        jump: None,
        transport: p.transport_clock.fill_mover(transport),
        spline_id: id,
    });
    // The done syncs the mover after it goes (`0x71f28a`).
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_movement::math::{Bounds, Facet, Plane};

    /// A floor at z = 0 under the whole test.
    fn floor(_: &Bounds, _: &Bounds, _: u32, f: &mut Vec<Facet>, i: &mut Vec<u64>) -> bool {
        f.push(Facet {
            plane: Plane::new(MVec3::new(0.0, 0.0, 1.0), 0.0),
            v: [
                MVec3::new(-1000.0, -1000.0, 0.0),
                MVec3::new(1000.0, -1000.0, 0.0),
                MVec3::new(0.0, 1000.0, 0.0),
            ],
        });
        i.push(1);
        true
    }

    /// Our body standing at `at` on the floor, its clock at 1000 ms.
    fn standing(at: MVec3) -> Player {
        let mut p = Player {
            active: true,
            ..Default::default()
        };
        let b = &mut p.driven.block;
        b.run_speed = 7.0;
        b.walk_speed = 2.5;
        b.run_back_speed = 4.5;
        b.collision_radius = 0.3;
        b.collision_height = 2.0;
        b.step_height = 1.0;
        b.turn_rate = std::f32::consts::PI;
        b.position = at;
        b.update_anchors(false);
        p.driven.last_ms = Some(1000);
        p
    }

    fn path(id: u32, start: [f32; 3], to: [f32; 3], duration_ms: u32) -> DrivenMove {
        DrivenMove {
            transport: None,
            start,
            spline_id: id,
            stop: false,
            flags: 0,
            duration_ms,
            waypoints: vec![to],
            facing: benilla_protocol::MonsterMoveFacing::None,
            target: None,
            arc: None,
        }
    }

    fn take(p: &mut Player, m: &DrivenMove, net: &NetCommands) {
        let mut world = floor;
        take_move(p, m, 1000, &[], &mut world, &|_| None, net);
    }

    fn net() -> (NetCommands, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (NetCommands(tx), rx)
    }

    fn done_of(
        rx: &crossbeam_channel::Receiver<ClientCommand>,
    ) -> Option<(u32, [f32; 3], MoveFlags)> {
        rx.try_iter().find_map(|c| match c {
            ClientCommand::MoveSplineDone {
                spline_id,
                pos,
                flags,
                ..
            } => Some((spline_id, pos, flags)),
            _ => None,
        })
    }

    /// The path runs on the block, the input yields to it, and its end drops it and acks it
    /// with the stopped status (`0x6eb0b0` -> `0x6eae70` -> `0x71f210`).
    #[test]
    fn a_path_walks_the_block_and_its_end_is_acked_once() {
        let (net, rx) = net();
        let mut p = standing(MVec3::new(0.0, 0.0, 0.0));
        take(&mut p, &path(7, [0.0; 3], [10.0, 0.0, 0.0], 2000), &net);
        assert!(p.server_riding && p.driven.path.as_ref().is_some_and(Path::live));
        assert_eq!(p.driven.block.flags & benilla_movement::flags::FORWARD, 1);
        let mut world = floor;
        let mut t = 1000;
        while p.server_riding {
            t += 100;
            ride_frame(&mut p, t, false, &[], &mut world, &|_| None, &net);
            assert!(t < 4000, "the path ends");
        }
        let (id, pos, flags) = done_of(&rx).expect("the end is acked");
        assert_eq!(id, 7);
        assert!(
            (pos[0] - 10.0).abs() < 1e-3 && pos[1].abs() < 1e-3,
            "{pos:?}"
        );
        assert!(
            !flags.intersects(move_flags::FORWARD),
            "the done carries the stop"
        );
        assert!(p.driven.path.is_none() && p.driven.block.spline.is_none());
        // The stream's word is still the path's, so `control` streams the stop next.
        assert!(p.move_flags.intersects(move_flags::FORWARD));
        ride_frame(&mut p, t + 100, false, &[], &mut world, &|_| None, &net);
        assert!(done_of(&rx).is_none(), "acked once");
    }

    /// A monster move that puts us on a deck or takes us off one tells the server of the change
    /// ahead of its path, with the block's status at the change (`0x73c926` -> `0x6f0cd7`): the new
    /// deck's pose, and none of the path's moving forward. One that changes no transport tells
    /// nothing (`0x6f0c8f`), nor does one under a live path (`0x71ef4b`) or with no mover
    /// (`0x6f0c91`).
    #[test]
    fn a_move_that_changes_our_transport_is_told_ahead_of_its_path() {
        use benilla_session::net::MoveKind;
        const BOAT: u64 = 0x1fc0_0000_0000_0001;
        let at = Transform::from_translation(benilla_assets::coords::wow_to_bevy([90.0, 0.0, 0.0]));
        let decks = [Deck {
            guid: BOAT,
            entity: Entity::PLACEHOLDER,
            yaw: 0.0,
            matrix: driven::deck_matrix(&at),
            hull: None,
        }];
        // The floor is the deck's own aboard, so the body keeps its transport, and the ground's off it.
        let aboard = std::cell::Cell::new(true);
        let ground = |a: &Bounds, b: &Bounds, m: u32, f: &mut Vec<Facet>, i: &mut Vec<u64>| {
            let hit = floor(a, b, m, f, i);
            if aboard.get() {
                i.fill(BOAT);
            }
            hit
        };
        let (net, rx) = net();
        let go = |p: &mut Player, id, transport, x: f32| {
            let m = DrivenMove {
                transport,
                ..path(id, [x, 0.0, 0.0], [x + 5.0, 0.0, 0.0], 1000)
            };
            aboard.set(transport.is_some());
            let mut world = ground;
            take_move(p, &m, 1000, &decks, &mut world, &|_| None, &net);
        };
        let ends = |p: &mut Player| {
            let mut world = ground;
            let mut t = 1000;
            while p.server_riding {
                t += 100;
                ride_frame(p, t, false, &decks, &mut world, &|_| None, &net);
                assert!(t < 4000, "the path ends");
            }
            p.driven.last_ms = Some(1000);
        };
        // Each message, a change with its word, its place in the world and its deck's pose.
        let told = || -> Vec<String> {
            rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::Move {
                        kind: MoveKind::ChangeTransport,
                        flags,
                        pos,
                        transport,
                        ..
                    } => Some(format!(
                        "change fwd={} x={:.1} on={:?}",
                        flags.intersects(move_flags::FORWARD),
                        pos[0],
                        transport.map(|t| (t.guid, t.pos.x.round() as i32, t.seat)),
                    )),
                    ClientCommand::MoveSplineDone { spline_id, .. } => {
                        Some(format!("done {spline_id}"))
                    }
                    _ => None,
                })
                .collect()
        };
        let mut p = standing(MVec3::new(100.0, 0.0, 0.0));
        go(&mut p, 1, Some(BOAT), 10.0);
        assert!(p.driven.path.as_ref().is_some_and(Path::live));
        ends(&mut p);
        assert_eq!(
            told(),
            [
                format!("change fwd=false x=100.0 on={:?}", Some((BOAT, 10, -1))),
                "done 1".into()
            ],
            "onto the deck, then the path"
        );
        go(&mut p, 2, Some(BOAT), 15.0);
        ends(&mut p);
        assert_eq!(told(), ["done 2"], "the deck we are on");
        go(&mut p, 3, None, 110.0);
        assert_eq!(told(), ["change fwd=false x=110.0 on=None"], "off it");
        go(&mut p, 4, Some(BOAT), 20.0);
        assert!(told().is_empty(), "under a live path");
        assert_eq!(p.driven.block.transport, BOAT, "though it boards");

        let mut p = standing(MVec3::new(100.0, 0.0, 0.0));
        go(&mut p, 5, None, 100.0);
        ends(&mut p);
        assert_eq!(told(), ["done 5"], "on none, naming none");
        p.control_lost = true;
        go(&mut p, 6, Some(BOAT), 15.0);
        assert!(told().is_empty(), "no mover of ours");
    }

    /// A path that takes us in mid-jump leaves the jump to its landing: the pick runs as the fall
    /// ends (`0x6eb22a`-`0x6eb24e`), not as the path starts.
    #[test]
    fn a_path_taken_in_mid_jump_keeps_the_jump_until_it_lands() {
        use benilla_movement::flags::FALLING;
        let (net, _rx) = net();
        let mut p = standing(MVec3::new(0.0, 0.0, 0.0));
        assert!(p.driven.block.start_jump(true));
        p.fall = Some(FallStart::Jump(1000));
        take(&mut p, &path(7, [0.0; 3], [10.0, 0.0, 0.0], 2000), &net);
        assert!(p.server_riding);
        let (mut world, mut aloft) = (floor, 0);
        for t in (1050..4000).step_by(50) {
            ride_frame(&mut p, t, false, &[], &mut world, &|_| None, &net);
            if p.driven.block.flags & FALLING == 0 {
                assert_eq!(p.fall, None, "landed");
                break;
            }
            assert_eq!(p.fall, Some(FallStart::Jump(1000)), "aloft at {t}");
            aloft += 1;
        }
        assert!(aloft > 0, "the jump outlives the path's start");
        assert_eq!(p.driven.block.flags & FALLING, 0, "the jump lands");
    }

    /// A parabolic path takes us off the ground with the jump event (`0x6e9769`), one that keeps its
    /// facing with the knockback's (`0x6e9735`), and one with an effect delay as that ends
    /// (`0x6e9cfb`); the start goes with the arc.
    #[test]
    fn a_parabolic_path_starts_our_jump() {
        use crate::units::creature_anim::AirState;
        use benilla_movement::spline::{FIXED_FACING, PARABOLIC};
        for (flags, delay) in [
            (PARABOLIC, 0),
            (PARABOLIC | FIXED_FACING, 0),
            (PARABOLIC, 500),
        ] {
            let (net, _rx) = net();
            let mut p = standing(MVec3::new(0.0, 0.0, 0.0));
            let mut m = path(7, [0.0; 3], [10.0, 0.0, 0.0], 2000);
            (m.flags, m.arc) = (flags, Some((16.0, delay)));
            take(&mut p, &m, &net);
            let (mut world, mut starts) = (floor, Vec::new());
            for t in (1050..3500).step_by(50) {
                ride_frame(&mut p, t, false, &[], &mut world, &|_| None, &net);
                let up = p.driven.path.is_some() && AirState::of(&p.driven.block).falls;
                assert_eq!(p.fall.is_some(), up, "{flags:#x} at {t}");
                starts.extend(p.fall);
            }
            starts.dedup();
            match (starts.as_slice(), delay) {
                ([FallStart::Jump(1000)], 0) if flags == PARABOLIC => {}
                ([FallStart::Knockback(1000)], 0) if flags != PARABOLIC => {}
                ([FallStart::Jump(at)], 500) => assert!((1500..=1600).contains(at), "{at}"),
                other => panic!("{flags:#x}: {other:?}"),
            }
        }
    }

    /// A path that arrives before we drive is built as of its arrival: a taxi the server resumes
    /// while we load is ridden from where it stands at the seat, not restarted (`0x73c8e0`).
    #[test]
    fn a_path_held_before_the_seat_runs_from_its_arrival() {
        let (net, rx) = net();
        let mut p = standing(MVec3::new(0.0, 0.0, 0.0));
        p.held_rides.push((
            1000,
            HeldRide::Move(path(3, [0.0; 3], [10.0, 0.0, 0.0], 2000)),
        ));
        let mut world = floor;
        for (at, ride) in std::mem::take(&mut p.held_rides) {
            take_held(&mut p, at, ride, &[], &mut world, &|_| None, &net);
        }
        assert!(p.held_rides.is_empty());
        assert!(p.server_riding && p.driven.path.as_ref().is_some_and(Path::live));
        // Seated 800 ms after it arrived: 800 of its 2000 ms are already behind it.
        ride_frame(&mut p, 1800, false, &[], &mut world, &|_| None, &net);
        assert!(
            (p.driven.block.position.x - 4.0).abs() < 0.05,
            "{:?}",
            p.driven.block.position
        );
        assert!(done_of(&rx).is_none());
    }

    /// A body short of the path's start by under a yard walks from its own foot on the path, not
    /// from the packet's start (`0x7180c0`).
    #[test]
    fn a_path_starts_where_the_body_stands_on_it() {
        let (net, _rx) = net();
        let mut p = standing(MVec3::new(2.0, 0.3, 0.0));
        take(&mut p, &path(1, [0.0; 3], [10.0, 0.0, 0.0], 2000), &net);
        let c = &p.driven.path.as_ref().expect("a path").curve;
        assert_eq!(c.points[1], MVec3::new(2.0, 0.0, 0.0));
    }

    /// A charge faster than four times the run speed runs at the cap (`0x73cfbe`).
    #[test]
    fn a_fast_path_is_slowed_to_the_cap() {
        let (net, _rx) = net();
        let mut p = standing(MVec3::new(0.0, 0.0, 0.0));
        // 42 yd in 1000 ms on a 7 yd/s runner: 28 yd/s, 1500 ms.
        take(&mut p, &path(1, [0.0; 3], [42.0, 0.0, 0.0], 1000), &net);
        assert_eq!(p.driven.path.as_ref().expect("a path").duration_ms, 1500);
    }

    /// A stop where the body stands, or a path too short to walk, ends at once and is acked in
    /// the same handler (`0x6f11b0` -> `0x6eae70`).
    #[test]
    fn a_path_that_does_not_start_is_acked_at_once() {
        let (net, rx) = net();
        let mut p = standing(MVec3::new(0.0, 0.0, 0.0));
        let mut stop = path(3, [0.5, 0.0, 0.0], [0.0; 3], 0);
        stop.stop = true;
        take(&mut p, &stop, &net);
        assert_eq!(done_of(&rx).map(|d| d.0), Some(3));
        assert!(!p.server_riding && p.driven.path.is_none());
        take(&mut p, &path(4, [0.0; 3], [0.1, 0.0, 0.0], 100), &net);
        assert_eq!(
            done_of(&rx).map(|d| d.0),
            Some(4),
            "a 0.1 yd path is not walked"
        );
    }

    /// With no mover a path syncs and acks nothing (`0x73d161`, `0x6eaecb`): run out, or refused by
    /// a root, it stays marked `0x400`.
    #[test]
    fn a_path_out_of_control_owes_no_done() {
        for rooted in [false, true] {
            let (net, rx) = net();
            let mut p = standing(MVec3::new(0.0, 0.0, 0.0));
            p.control_lost = true;
            if rooted {
                p.driven.block.flags |= benilla_movement::flags::ROOT;
            }
            let mut world = floor;
            let m = path(7, [0.0; 3], [10.0, 0.0, 0.0], 2000);
            let syncs = take_move(&mut p, &m, 1000, &[], &mut world, &|_| None, &net);
            assert_eq!((syncs, p.server_riding), (0, !rooted));
            let mut t = 1000;
            while p.server_riding {
                t += 100;
                let syncs = ride_frame(&mut p, t, false, &[], &mut world, &|_| None, &net);
                assert_eq!(syncs, 0);
                assert!(t < 4000, "the path ends");
            }
            assert!(rx.try_recv().is_err(), "rooted {rooted}");
            let kept = p.driven.path.as_ref().map(|p| (p.id, p.live()));
            assert_eq!(kept, Some((7, false)));
        }
    }

    /// Our create's path on a block that never moves, as AzerothCore sends a vehicle exit the
    /// character never finished (logged back in after closing the client in a seat):
    /// `SPLINE_ENABLED` alone and a 1 ms exit at 0 ms. The update takes the still body off the
    /// movers list, which stops the path and acks it (`0x6f0b74` -> `0x6eaf50` -> `0x6eae70`),
    /// so the input takes the body back; nothing plots it, so it would otherwise hold for good.
    #[test]
    fn a_created_path_on_a_still_block_is_stopped_and_acked() {
        let (net, rx) = net();
        let mut p = standing(MVec3::new(5.0, 5.0, 0.0));
        let at = [5.0, 5.0, 0.0];
        let exit = benilla_protocol::CreateSpline {
            path: vec![at, at],
            id: 969_546_607,
            time_passed_ms: 0,
            duration_ms: 1,
            flying: false,
            cyclic: false,
            enter_cycle: false,
            duration_mods: [1.0, 1.0],
            phantoms: [at, at],
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            final_facing: benilla_protocol::MonsterMoveFacing::Angle(2.1),
            catmull_rom: false,
            flags: 0x0102_0000,
            effect_start_ms: 0,
        };
        p.held_rides.push((1000, HeldRide::Create(exit)));
        let mut world = floor;
        for (at, ride) in std::mem::take(&mut p.held_rides) {
            take_held(&mut p, at, ride, &[], &mut world, &|_| None, &net);
        }
        assert!(p.driven.path.as_ref().is_some_and(Path::live));
        assert_eq!(
            p.driven.block.flags & benilla_movement::flags::KEEPS_LISTED,
            0
        );
        ride_frame(&mut p, 1100, false, &[], &mut world, &|_| None, &net);
        assert_eq!(done_of(&rx).map(|d| d.0), Some(969_546_607));
        assert!(!p.server_riding, "the input has the body again");
        assert!(p.driven.path.is_none() && p.driven.block.spline.is_none());
        ride_frame(&mut p, 1200, false, &[], &mut world, &|_| None, &net);
        assert!(done_of(&rx).is_none(), "acked once");
    }

    /// A new path in flight replaces the old with no ack for it (`0x6eb680` -> `0x6eaf50`).
    #[test]
    fn a_new_path_replaces_the_old_without_an_ack() {
        let (net, rx) = net();
        let mut p = standing(MVec3::new(0.0, 0.0, 0.0));
        take(&mut p, &path(1, [0.0; 3], [10.0, 0.0, 0.0], 2000), &net);
        take(&mut p, &path(2, [0.0; 3], [0.0, 10.0, 0.0], 2000), &net);
        assert!(done_of(&rx).is_none());
        assert_eq!(p.driven.path.as_ref().map(|p| p.id), Some(2));
    }
}
