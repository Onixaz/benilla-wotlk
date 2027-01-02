//! The per-frame player controller, [`control`]: this frame's input to the avatar's pose, its
//! animation state and the packets owed the server. The phases live in sibling modules; their order
//! here is the reference's frame order and is load-bearing (the swim latch before the mover, the
//! posture commit before the pose, the server's events queued behind the input's).

use super::*;
use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_protocol::MoveMode;

/// The spline flag under which the time-skipped send still goes (`0x717da9`), and the mover
/// setter's hand-over still runs (`0x7290d1`).
pub(super) const SPLINE_TIME_SKIP: u32 = 0x400;

/// Free-flies until the server places us, then drives the avatar and streams its movement as the
/// mover; the dev chord with `F` toggles free fly. A server path on our mover runs first
/// ([`server_ride::drive_self_ride`]), then the body up to its update, the update with the `World`
/// lent between its pieces ([`drive_update`]), the body after it, then the stream it owes.
pub(super) fn control(world: &mut World) {
    // The idle reads the clock once as it starts (`0x6f1492`); the ride and the body run at it.
    let idle_ms = crate::runtime::async_clock::now(world);
    let _ = world.run_system_cached_with(wire_in::body_update, idle_ms);
    wire_in::other_units_update(world);
    server_ride::drive_self_ride(world, idle_ms);
    let begun = crate::ui_host::script_calls::raising_step_out_with(world, control_body, idle_ms);
    // The body's dry decisions go to the splash, whatever the body's run ended in.
    swim::hand_mover_decisions_on(world);
    let Some(begun) = begun else {
        return;
    };
    let Some(begun) = begun else {
        // No mover driven. Free fly's queue runs as an outgoing mover's does, the server's events
        // applied and acked, the input's let go ([`wire_in::flush_outgoing`]); before the body is
        // ours, its server events but the knockbacks wait in the parked acks, as an undriven
        // frame's do, the walk toggle lands on the block and the rest of the input is let go.
        let (detached, inactive, queued) = world
            .get_resource::<Player>()
            .map_or((false, false, false), |p| {
                (p.detached, !p.active, !p.driven.queue.is_empty())
            });
        if queued && detached {
            wire_in::flush_outgoing(world, None);
        } else if queued && inactive {
            use super::move_queue::MoveEvent;
            let mut player = world.resource_mut::<Player>();
            let mut server = player
                .driven
                .queue
                .take_server(|a| !matches!(a, movement_net::OwedAck::Knock(_)));
            player.undriven_owed.append(&mut server);
            let input = player
                .driven
                .queue
                .take_where(|e| !matches!(e, MoveEvent::Server(_)));
            for q in input {
                if let MoveEvent::RunMode { run } = q.event {
                    player.driven.block.set_run_mode(run);
                }
            }
            // The walk the driven frame's intent reads, as the flush leaves it.
            player.walking = player.driven.block.flags & benilla_movement::flags::WALKING != 0;
        }
        return;
    };
    let sends = match begun {
        Begun::Sends(sends) => sends,
        Begun::Drive(mut drive) => {
            drive_update(world, &mut drive);
            match crate::ui_host::script_calls::raising_step_out_with(world, control_after, drive) {
                Some(sends) => sends,
                None => return,
            }
        }
    };
    send_owed(world, sends);
}

/// Whether a free-look sync reaches the body's facing set (`0x5fb260`), changed facing or not.
fn body_takes_facing(player: &Player, mouse_turns_body: bool) -> bool {
    mouse_turns_body && !player.control_lost && !player.reseat && !player.path_holds()
}

/// Whether a free-look sync's pitch set reaches a body we drive.
fn pitch_reaches_body(player: &Player) -> bool {
    player.active
        && !player.detached
        && !player.server_riding
        && !player.control_lost
        && !player.reseat
}

/// One free-look sync's two sets (`0x6023d0`), at its clock read: its facing set (`0x5fb260` at
/// `0x6025c5` -> `0x72ea50` at `0x5fb345`), then its pitch set (`0x5fbe70` at `0x6025f4`), queued
/// in call order as its caller runs. The body hand-off skips a body that is stunned, dead or
/// seated (`mouse_turns_body`) or not ours to drive (`control_lost`, `reseat`), while the camera's
/// turn stands; the hand-off commits the camera's facing, not a delta.
/// A server path without `0x400` refuses the turn (`0x5fb266` -> `0x5fa70a`-`0x5fa721`); a free fly
/// or a body not yet ours takes the facing as it is. The pitch set reaches only a body we drive: the
/// mover pitch (the movement block's `+0x20`) is set to the aim through the pitch setter, a store
/// clamped ±89° (the ±π/2 clamp is the pitch keys'), whose write precedes its SWIMMING test; the aim
/// includes the pivot bias, as the reference passes `[cam+0x130] + [cam+0x120]` (`0x602469`).
pub(super) fn apply_look_sync(
    player: &mut Player,
    sync: &camera::LookSync,
    mouse_turns_body: bool,
    vehicle: Option<crate::units::vehicle::AimFacts>,
    live: &mut crate::units::vehicle::LiveAim,
    angles: &mut crate::units::vehicle::Angles,
) {
    let turn_gate = body_takes_facing(player, mouse_turns_body);
    let pitch_gate = pitch_reaches_body(player);
    if turn_gate && sync.facing != player.face_yaw {
        if player.active && !player.detached {
            player.queue_facing(sync.facing, sync.at);
        } else {
            player.face_yaw = sync.facing;
        }
    }
    if let Some(facts) = vehicle {
        // `0x6023d0`'s pitch set (`0x5fbe70` at `0x6025f4`): with a vehicle record the plain
        // camera-pitch store does not run; the sync sets the aim unless `0x756f00` suppresses it
        // (`0x6025e1`) or `0x5fa790` refuses.
        live.sync_pitch(facts, player, sync.aim_pitch, sync.at, angles);
    } else if pitch_gate && sync.aim_pitch != player.aim_pitch_seen {
        player.aim_pitch_seen = sync.aim_pitch;
        let pitch = sync
            .aim_pitch
            .clamp(-MOUSELOOK_PITCH_CLAMP, MOUSELOOK_PITCH_CLAMP);
        if pitch != player.mover_pitch {
            player.queue_pitch(pitch, sync.at);
            player.synced.clear_pitch_started();
        }
    }
}

/// A relative move the input pass takes, handled as it takes it (`0x5fba60` at `0x512ce7`): the
/// look's turn (`0x6020b0`), the vehicle aim's held route (`0x5fbb3d`-`0x5fbba2`) and its sync's
/// sets at the move's read (`0x6023d0` at `0x5fbbb4`), so a binding later in the pass reads the
/// camera this move left. The bit set that first holds a mouse bit engaged the look inside its
/// call (`0x6047e0` at `0x5fa264`); motion while the cursor is not held, or with no mouse bit set,
/// moves nothing.
pub(crate) fn take_relative_move(world: &mut World, m: crate::runtime::async_clock::LookMove) {
    let Ok(Some(turned)) = world.run_system_cached_with(relative_move, m) else {
        return;
    };
    // The sync's sets clear the tracking ahead of their events (`0x72ea86`, `0x72eb06`).
    let sets = world
        .get_resource::<Player>()
        .is_some_and(|p| p.active && !p.detached && body_takes_facing(p, turned.turns_body));
    if sets {
        super::mover_sync::set_ends_auto_move(world);
    }
    close_loot_for_pitch_set(world, turned);
    let _ = world.run_system_cached_with(look_sets, turned);
}

/// The sync's pitch set closes our loot inside its call, ahead of its event (`0x72eb53`), whether
/// or not the pitch changes.
pub(super) fn close_loot_for_pitch_set(world: &mut World, turned: Turned) {
    // No loot, nothing to close (`0x72eb44`).
    if world
        .get_resource::<crate::frames::loot::LootState>()
        .is_none_or(|l| l.source().is_none())
    {
        return;
    }
    if world
        .run_system_cached_with(sets_pitch, turned)
        .unwrap_or(false)
    {
        crate::ui_host::script_calls::in_call_step(
            world,
            crate::frames::loot::close_on_move_start_now,
        );
    }
}

/// Whether the sync's sets reach the mover's pitch set (`0x72ead0`): only past the free look's
/// gate (`0x5fbbaf`), then the pitch's own (`0x5fa790`).
fn sets_pitch(
    In(turned): In<Turned>,
    player: Res<Player>,
    live: crate::units::vehicle::LiveAim,
) -> bool {
    turned.turns_body
        && (turned.vehicle.is_some() || pitch_reaches_body(&player))
        && live.sets_pitch(turned.vehicle, turned.moved, &player)
}

/// A turn of the look, with the sync it owes the body.
#[derive(Clone, Copy)]
pub(super) struct Turned {
    pub(super) sync: camera::LookSync,
    pub(super) at: u32,
    pub(super) vehicle: Option<crate::units::vehicle::AimFacts>,
    /// The free look's gate passed (`0x5fa110`).
    pub(super) turns_body: bool,
    /// From a relative move (`0x5fba60`), which has the suppressed pitch route ahead of its sync.
    pub(super) moved: bool,
}

/// [`take_relative_move`]'s turn of the look.
#[allow(clippy::too_many_arguments)] // one handler's inputs
fn relative_move(
    In(m): In<crate::runtime::async_clock::LookMove>,
    player: Res<Player>,
    mut rig: ResMut<CameraControl>,
    mut cam: Query<&mut FlyCam, With<Camera>>,
    look_cfg: Res<camera::LookConfig>,
    options: Res<camera_dynamics::CameraOptions>,
    binds: Res<crate::runtime::bindings::BindingsState>,
    window: Single<&Window, With<PrimaryWindow>>,
    mode: Option<Res<crate::spell::auto_combat::CombatModeFlags>>,
    body: Query<&benilla_session::net::ObjectStore, With<Embodied>>,
    mut tests: ResMut<camera::WorldClickTests>,
    live: crate::units::vehicle::LiveAim,
) -> Option<Turned> {
    // The move reaches the handler only in the look's relative mode, which holds the cursor; with
    // any bit of the word set it charges the armed press first (`0x5fba69`, `0x5fbaeb`).
    let held = rig.look.is_some() && camera::look_holds_cursor(&rig, window.focused);
    let any = binds.control_word() != 0 || rig.world_mouse.scripted();
    if held && any {
        camera::charge_click_tests(&mut tests, m.delta, *look_cfg, window.size());
    }
    // The mouse bits as this pass's bindings leave them: the clear that lets go the last one puts
    // the mouse back to the cursor (`0x512dc0` at `0x5fa569`), so later motion is the cursor's and
    // reaches no handler; the handler syncs the body only under the turn bit (`0x5fa110` at
    // `0x5fbb03`).
    let word = binds.control_word() & 0x3 | u32::from(rig.world_mouse.scripted());
    if word == 0 || rig.look.is_none() || !camera::look_holds_cursor(&rig, window.focused) {
        return None;
    }
    let Ok(mut cam) = cam.single_mut() else {
        return None;
    };
    let channel = if word & 0x1 != 0 {
        LookButton::Right
    } else {
        LookButton::Left
    };
    // The vehicle aim's facts at this move (`0x5fba60`): the suppression test (`0x756f00` at
    // `0x5fbb23` and again at `0x6025e1`), the camera's pitch gate (`0x5fa790`) and the sync's
    // facing clamp (`0x71c1e0`) read the mover now, not a frame earlier.
    let turn_bit = channel == LookButton::Right;
    let (vehicle, facing) = live.facts(&player, turn_bit);
    rig.vehicle_facing = facing;
    let hold_pitch = vehicle.is_some_and(|f| f.holds_pitch());
    // The pivot's fork reads last frame's move word, as the reference's handler does.
    let subject = camera_dynamics::SubjectState {
        move_flags: player.move_flags,
        ..Default::default()
    };
    let turned = camera::turn_by_move(
        &m,
        (channel, false),
        &mut rig,
        &mut cam,
        *look_cfg,
        (&subject, &options),
        hold_pitch,
    );
    let mut sync = turned?;
    // Read here, ahead of the sets that end a tracking walk (`0x6024c6` before `0x6025c5`).
    sync.aim_pitch = camera::limit_sync_pitch(
        sync.aim_pitch,
        player.auto_forward || player.auto_turning,
        body.single().ok(),
        &rig,
        &options,
    );
    // The body hand-off's gate, as the movement idle reads it ([`control_body`]).
    let (stunned, dead, stand_byte) = body
        .single()
        .map(|s| {
            (
                s.0.unit_flags() & UNIT_FLAG_STUNNED != 0,
                s.0.unit_is_dead(),
                s.0.unit_stand_state(),
            )
        })
        .unwrap_or((false, false, 0));
    // The free look's gate (`0x5fa110` at `0x5fbb03`) reads the far-sight bit (`0x5fa0ad`).
    let mover = state::MoverInput {
        dead,
        view_is_out: state::view_is_out(
            player.foreign_mover.is_none(),
            mode.is_some_and(|m| m.0 & crate::spell::auto_combat::MODE_FAR_SIGHT != 0),
        ),
        vehicle: live.hold.gates(&player),
    };
    let stand_state = player.stand_pending.unwrap_or(stand_byte);
    let turns_body = mover.mouse_may_turn_body(stunned, stand_state);
    Some(Turned {
        sync,
        at: m.at,
        vehicle,
        turns_body,
        moved: true,
    })
}

/// The sets of a sync, behind a relative move's own.
pub(super) fn look_sets(
    In(turned): In<Turned>,
    mut player: ResMut<Player>,
    mut live: crate::units::vehicle::LiveAim,
    mut commands: Commands,
) {
    let Turned {
        sync,
        at,
        vehicle,
        turns_body,
        moved,
    } = turned;
    let mut angles = crate::units::vehicle::Angles::new();
    if let Some(facts) = vehicle.filter(|_| moved) {
        // `0x5fbb3d`-`0x5fbba2`: the suppressed route's pitch set at the move's own clock, ahead of
        // the sync's sets (`0x6023d0`).
        live.held_pitch(facts, &mut player, sync.held_pitch_delta, at, &mut angles);
    }
    apply_look_sync(
        &mut player,
        &sync,
        turns_body,
        vehicle,
        &mut live,
        &mut angles,
    );
    for angle in angles {
        commands.queue(move |world: &mut World| crate::units::vehicle::raise_angle(world, angle));
    }
}

/// What the movement idle's drain and update send once the frame's move is decided, each event
/// whole before the next (`0x7413f0`).
// One per frame, moved once: a box would allocate each frame.
#[allow(clippy::large_enum_variant)]
enum Sends {
    /// A frame the controller does not drive: the acks alone, from the parked status.
    Undriven(Vec<movement_net::OwedAck>),
    /// A driven frame's stream.
    Stream(movement_net::StreamJob),
}

/// What the body before its update hands on.
// One per frame, moved once, as [`Sends`].
#[allow(clippy::large_enum_variant)]
enum Begun {
    /// No update this frame: the sends alone.
    Sends(Sends),
    /// The update to run, and what the body after it reads.
    Drive(Box<Drive>),
}

/// A driven frame between the body before its update and the body after it.
struct Drive {
    run: driven::Run,
    /// The transports the body may ride this frame.
    decks: Vec<driven::Deck>,
    /// The frame's step in seconds, and the clock.
    dt: f32,
    now: f32,
    /// The last knockback this frame took.
    knockback: Option<state::PendingKnockback>,
    dead: bool,
    mouselook: bool,
    turn_rate: f32,
    follow_command: u32,
    subject: camera_dynamics::SubjectState,
    moved: bool,
    self_guid: Option<u64>,
}

/// The update (`0x6f09f0`) with the `World` lent between its pieces: where the executor stops
/// behind a flight report or an ack that syncs the mover, the sync it runs (`0x5fbbc0` at
/// `0x741659`, `0x74167a`, `0x7415ce`, a teleport's halting first at `0x7415bf`) runs at the
/// executor's time, its raises fired, and the executor goes on from there, so what the sync
/// queues runs in the same pass (`0x6ef870`).
fn drive_update(world: &mut World, drive: &mut Drive) {
    loop {
        let more = world.run_system_cached_with(update_piece, drive);
        report_pitch_stops(world, &mut drive.run.asked);
        match more {
            Ok(false) => {}
            _ => return,
        }
        let Some(time) = drive.run.asked.sync_at.take() else {
            return;
        };
        // The messages so far go out as their events ran, ahead of what the sync sends.
        let ran = std::mem::take(&mut drive.run.asked.ran);
        if let Some(sender) = world.get_resource::<NetCommands>().map(|n| n.0.clone()) {
            let asked = &mut drive.run.asked;
            asked.sent_early |= !ran.is_empty();
            asked.jumped_early |=
                movement_net::send_ran(&sender, &mut world.resource_mut::<Player>(), ran);
        }
        if std::mem::take(&mut drive.run.asked.sync_halts) {
            mover_sync::halted(world);
        }
        mover_sync::sync_at(world, true, time);
    }
}

/// Each pitch stop the executor ran raised the input control's stop callback (`0x5fb510`): the
/// stored full-speed target clears and `VEHICLE_ANGLE_UPDATE` reports the mover's pitch then.
fn report_pitch_stops(world: &mut World, asked: &mut driven::Asked) {
    if asked.angle_reports.is_empty() {
        return;
    }
    for pitch in std::mem::take(&mut asked.angle_reports) {
        if let Some(mut aim) = world.get_resource_mut::<crate::units::vehicle::VehicleAim>() {
            aim.clear_stored();
        }
        crate::units::vehicle::report_angle(world, pitch);
    }
}

/// One stretch of the update, up to its end or the executor's next stop ([`driven::Driven::step`]).
fn update_piece(
    InMut(drive): InMut<Drive>,
    mut player: ResMut<Player>,
    facets: benilla_world::terrain_stream::WorldFacets,
    point: benilla_world::world_point::WorldPoint,
    index: Option<Res<benilla_session::net::GuidIndex>>,
) -> bool {
    let p = &mut *player;
    let send = movement_net::SendMemory {
        angles: &mut p.reported_angles,
        told_falling: &mut p.told_falling,
        turn: &mut p.deferred_turn,
        pitch: &mut p.deferred_pitch,
    };
    let mut source = facets.source();
    let liquid = |at: Vec3| swim::surface_over_feet(&point, at).is_some();
    let present = |g: u64| index.as_ref().is_some_and(|i| i.0.contains_key(&g));
    p.driven.step(
        &mut drive.run,
        &drive.decks,
        &mut source,
        &|_| None,
        &liquid,
        &present,
        send,
    )
}

/// The sends with the `World` lent: an undriven frame's acks, so an ack that syncs the mover
/// (`0x74167a`, `0x7415ce`) runs the sync, its raises fired, before the next send; a driven
/// frame's stream.
fn send_owed(world: &mut World, sends: Sends) {
    let Some(sender) = world.get_resource::<NetCommands>().map(|n| n.0.clone()) else {
        return;
    };
    match sends {
        Sends::Undriven(owed) => movement_net::ack_undriven(&sender, world, &owed),
        Sends::Stream(job) => {
            let now_ms = job.now_ms;
            // A message the stream sends sets the heartbeat's deadline (`0x6e9b70`).
            if movement_net::stream(&sender, world, job) {
                world.resource_mut::<Player>().driven.deadline =
                    now_ms.wrapping_add(driven::HEARTBEAT_MS);
            }
        }
    }
}

/// [`control`]'s body up to the update: what it raises fires as the step returns.
#[allow(clippy::type_complexity)]
fn control_body(
    // The clock the movement idle read as it started (`0x6f1492`).
    In(idle_ms): In<u32>,
    // The frame's clock.
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    // Tupled parameters keep this system under Bevy's limit of 16.
    pointer: (
        Res<camera_zoom::ZoomLimit>,
        Res<camera::FollowConfig>,
        Res<camera_dynamics::CameraOptions>,
        Res<camera_zoom::VehicleSeatZoom>,
        // The mount model's still-jump flag; absent without game data.
        Option<Res<crate::units::entities::Creatures>>,
        // Our own player, as the stand-state setter reads it.
        super::posture::SetterUnit,
    ),
    mut net: (
        Res<NetCommands>,
        MessageReader<WorldportMessage>,
        MessageWriter<crate::units::creature_anim::SheathRequest>,
        // A `MSG_MOVE_*` for our own mover: a pose the server wrote, no ack owed.
        MessageReader<benilla_session::net::SelfMoveMessage>,
        MessageReader<StandStateRequest>,
        // `SMSG_STANDSTATE_UPDATE`, applied locally and ungated, with nothing sent back.
        MessageReader<super::ServerStandState>,
    ),
    mut speed_ui: (
        Res<MoveSpeed>,
        Res<crate::ui_host::script::UiKeyboardCapture>,
        // Every rebindable input reads here; raw `keys` serve only free fly and its chord.
        Res<crate::runtime::bindings::BindingsState>,
        // Tells a revoked body from a granted creature in the control handoff.
        Res<benilla_session::net::SelfGuid>,
        Res<scoped_view::ScopedView>,
        // Our body's create-block mover state, forced in as the reference's create does.
        MessageReader<benilla_session::net::SelfCreateMover>,
        // The driven body's guid, own modes and second word, for the hand-over (`wire_in`).
        Query<
            (
                &benilla_session::net::Guid,
                Option<&crate::net::UnitMoveModes>,
                Option<&crate::units::vehicle::MoveFlags2>,
                Has<crate::net::SwimFlyTransition>,
                Option<&crate::units::vehicle::Vehicle>,
                // The mover's passenger record waits for its vehicle's transition anim (`0x200`).
                Has<crate::units::vehicle::TransitWait>,
            ),
            With<Embodied>,
        >,
    ),
    mut commands: Commands,
    mut player: ResMut<Player>,
    mut rig: ResMut<CameraControl>,
    collide: benilla_world::collision::WorldCollision,
    mut cameras: Query<(&mut Transform, &mut FlyCam), With<Camera>>,
    // The body we drive, a possessed creature's included ([`BodyQuery`]).
    body: BodyQuery,
    window: Single<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    // This frame's camera inputs, which the camera update [`seat`] reads in the world update.
    mut seat: ResMut<CameraSeat>,
    // The liquid query, the transports, the world's facets and the body's collision radius.
    world_q: (
        benilla_world::world_point::WorldPoint,
        TransportQuery,
        Query<&crate::units::entities::CollisionRadius, With<Embodied>>,
        // Our own body while another unit is the mover, for the acks of its own mode changes.
        Query<
            (
                &Transform,
                Option<&crate::game_world::transport::TransportRider>,
                Option<&crate::units::vehicle::Passenger>,
            ),
            (
                With<benilla_session::net::SelfPlayer>,
                Without<Embodied>,
                Without<Camera>,
            ),
        >,
        // Whether any object holds a guid, the executor's transport wait (`0x71c600`).
        Option<Res<benilla_session::net::GuidIndex>>,
        // The unit we drive while it stands, what it shows turning toward its facing.
        Query<
            (),
            (
                With<Embodied>,
                With<crate::net::DisplayFacing>,
                Without<crate::net::Spline>,
                Without<crate::net::RemoteMotion>,
            ),
        >,
    ),
) -> Option<Begun> {
    let (world, transports) = (&world_q.0, &world_q.1);
    let time = &*time;
    let Ok((mut cam_t, mut cam)) = cameras.single_mut() else {
        return None;
    };
    let (mut window, mut cursor_opts) = window.into_inner();
    let (zoom_bounds, zoom_floor) = (pointer.0.bounds(&pointer.3), pointer.0.barber_floor);
    let vehicle_zoom = pointer.3.ask;
    let (move_speed, ui_capture) = (&speed_ui.0, &speed_ui.1);
    let binds = &speed_ui.2;
    let self_guid = speed_ui.3 .0;
    let scoped = &speed_ui.4;
    let dt = super::mover::move_step(time).as_secs_f32();
    // Free fly reads no keys while an EditBox is `typing` (not the per-key `consumed`, a binding's
    // concern); `binds` applied that gate when it latched, and the dev chords ignore it.
    let typing = ui_capture.typing;

    // Every press below comes from `camera::world_button`, so one the UI ate reaches none of them;
    // the raw buttons only hold and release a gesture the world already owns. Read before
    // the look session: the not-driving path seats its camera from this word and returns early.
    let input::LookInput {
        both_buttons,
        follow_command,
    } = input::look_input(binds, &player, &rig);

    // Last frame's word, as the reference's mouse-motion handler reads it: its caller precedes the
    // mover lookup.
    let dynamics = camera_dynamics::DynamicsInput {
        options: *pointer.2,
        // [`seat`] asks it of the followed unit.
        water: None,
        smooth_style: pointer.1.style,
        tracking_style: pointer.1.tracking_style,
        subject: camera_dynamics::SubjectState {
            move_flags: player.move_flags,
            // The driven body's descriptor: a possessed creature's taxi state, not ours.
            taxi: body
                .single()
                .ok()
                .and_then(|(_, _, _, _, store, ..)| store)
                .is_some_and(|s| s.0.unit_flags() & 0x0010_0000 != 0),
            track: player.server_riding || player.auto_forward || player.auto_turning,
            fear: player.control_lost,
            facing: player.face_yaw,
            mounted: body
                .single()
                .ok()
                .and_then(|(_, _, _, _, store, ..)| store)
                .is_some_and(|s| s.0.unit_mount_display_id() > 0),
            // The current speed off the mover's speeds and last frame's word.
            speed: body
                .single()
                .ok()
                .and_then(|(_, _, _, _, _, _, speeds, ..)| speeds)
                .map_or(0.0, |s| {
                    benilla_session::net::current_speed(&s.0, player.move_flags)
                }),
            command: follow_command,
            scoped: scoped.active(),
            // [`seat`] asks it of the followed unit.
            keeps_view: false,
        },
    };

    // A shadow copy, written back only on change: a `Mut` each frame marks `CursorOptions` changed,
    // and bevy_winit then re-applies the cursor to the OS every frame, which can stall.
    let mut opts_shadow = cursor_opts.bypass_change_detection().clone();
    // Off the driven body's descriptor: dead fails the shared precondition (health above zero), so
    // a corpse is stunned to the input tick; a ghost has health 1.
    let dead = body
        .single()
        .ok()
        .and_then(|(.., store, _, _, _, _, _, _)| store.map(|s| s.0.unit_is_dead()))
        .unwrap_or(false);
    let focused = window.focused;
    let was_looking = rig.look.is_some();
    run_look_session(
        binds.control_word(),
        &mut rig,
        &mut window,
        &mut opts_shadow,
        focused,
    );
    // The look's end is the freelook disable with its keep flag (`0x604850`): the sticky stop keeps
    // the camera where the drag left it, any other end lets it return.
    if was_looking && rig.look.is_none() {
        rig.follow.sticky = binds.keep_smoothing();
    }
    {
        let cur = cursor_opts.bypass_change_detection();
        if cur.visible != opts_shadow.visible
            || cur.grab_mode != opts_shadow.grab_mode
            || cur.hit_test != opts_shadow.hit_test
        {
            *cursor_opts = opts_shadow;
        }
    }

    // The zoom verbs moved the target inside their calls ([`super::camera_zoom::zoom_in_call`]);
    // the glide runs here.
    let zoom = 0.0;
    // A vehicle seat's zoom (`0x74c0e0`): its preferred distance within its range on the enter,
    // the distance before it on the exit.
    if let Some(z) = vehicle_zoom {
        rig.apply_vehicle_zoom(z, zoom_bounds);
    }
    apply_zoom_scroll(
        zoom,
        dt,
        &mut rig,
        zoom_bounds,
        zoom_floor,
        pointer.0.move_speed,
    );

    // Free fly is a dev tool on the dev chord: a bare `F` is the player's to bind.
    if crate::runtime::run_mode::dev_chord(&keys, KeyCode::KeyF) {
        player.detached = !player.detached;
    }

    // Before the server's pose ends a mover's wait for it, and after, with a teleport in it.
    let moved = player.put_elsewhere();

    // The server's movement edges. Held events released to the mover taken here come back to be
    // queued at their handlers' times and run by the executor, which applies and acks each
    // (`0x6ef860`).
    let acks = wire_in::apply_server_moves(
        time,
        idle_ms,
        &mut commands,
        &mut player,
        &mut cam,
        &net.0,
        &mut net.1,
        &mut net.3,
        &mut speed_ui.5,
        self_guid,
        transports,
        &|g| world_q.4.as_ref().is_some_and(|i| i.0.contains_key(&g)),
        body.single()
            .ok()
            .map(|(_, t, ..)| (t.translation, server_ride::yaw_of(t.rotation))),
        // The second word: the create block's, with the swim-to-fly bit its own grants keep.
        speed_ui.6.single().ok().map(|(g, m, m2, swim_fly, ..)| {
            let swim_fly = if swim_fly {
                benilla_protocol::messages::FLAG2_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY
            } else {
                0
            };
            (
                g.0,
                m.map_or(MoveFlags::empty(), |m| m.0),
                m2.map_or(0, |m| m.0) | swim_fly,
            )
        }),
        world_q
            .3
            .single()
            .ok()
            .map(|(t, rider, seat)| wire_in::OwnBody::of(t, rider, seat)),
    );

    // Each event released here on the mover's queue at its handler's time (`0x6ec090`).
    for ack in acks {
        let at = player.take_received_at(ack.arrival()).unwrap_or(idle_ms);
        player.driven.queue.enqueue(super::move_queue::Queued {
            time: at,
            event: super::move_queue::MoveEvent::Server(ack),
        });
    }

    let moved = moved || player.put_elsewhere();
    // A teleport's receipt ended the auto-move and closed the loot in its handler
    // ([`super::mover_sync::server_moves_mover`]).
    let teleported = std::mem::take(&mut player.teleported);

    // A pose written from outside the move (the server's, a snap), its facing too, goes into the
    // block as it is before the deck carries it; a teleport is the block's own (`0x98ba90`).
    let decks = driven::decks(transports);
    {
        let p = &mut *player;
        let transport = p.ride.as_ref().map_or(0, |r| r.guid);
        if p.driven.wrote != Some((p.pos, p.face_yaw)) {
            p.driven.relocate(p.pos, p.face_yaw, transport, &decks);
            // A pose put on the block lists it: a teleport's, whose apply lists it (`0x7b5020` at
            // `0x6ed08b` in `0x6ecf80`), or a snap of ours, which 12340 has no counterpart of. Its
            // next update ends in a decision.
            p.driven.unlisted = false;
            if teleported {
                // The teleport, then a fall from rest unless free (`0x6ed038`, `0x6ed06c`); under the
                // settle hold the fall waits for its release ([`PostSnapRelease`]), so no ack carries it.
                let b = &mut p.driven.block;
                b.teleport(b.position, b.facing);
                p.teleport_fall(idle_ms);
                // The teleport's mask ends flight, the climb and the pitch (`0x98bac8`, `0x98bab0`).
                p.flying = false;
                p.mover_pitch = 0.0;
            } else if p.airborne_since.is_none() {
                p.driven.block.stop_falling();
            }
            p.driven.wrote = Some((p.pos, p.face_yaw));
        }
    }
    // On a transport, recompose the rider from the deck's pose this frame, before input integrates.
    ride::carry(&mut player, &mut cam, transports);

    if player.active && !player.detached {
        // Not driving, while the camera stays on the body and input, physics and the stream yield:
        // - `server_riding`: a server spline (Charge, knockback, taxi, a flee path) owns the body;
        //   `drive_self_ride` has mirrored it into `Player`, reporting FORWARD on purpose.
        // - `control_lost`: someone else, or fear, drives our body. The server neither roots nor
        //   validates the victim, so this gate is the immobility.
        // - `reseat`: the mover guid is changing and the claimed unit has not streamed in; moves
        //   carry no guid, so driving would write one body's pose onto another.
        // Possession is none of these: it runs the ordinary path below, on the creature.
        if player.server_riding || player.control_lost || player.reseat {
            // A server path on our own body still ends each update with the swim decision, its
            // verbs applied at once, and the tick behind it drops the deferred starts past their
            // wait: on the block's live path ([`swim::decide_on_path`],
            // [`server_ride::expire_deferred_on_path`]), or on a vehicle seat's path that the
            // legacy walk moves, which holds none ([`swim::decide_on_seat_path`],
            // [`server_ride::expire_deferred_on_seat_path`]). Our body is the active mover only
            // when no one else drives it and no hand-over is under way.
            if player.server_riding
                && !player.control_lost
                && !player.reseat
                && player.foreign_mover.is_none()
            {
                let live = player
                    .driven
                    .path
                    .as_ref()
                    .is_some_and(benilla_movement::spline::Path::live);
                let was_status = player.swim_status;
                let surface_y = swim::surface_over_feet(world, player.pos);
                let unit_flags = body
                    .single()
                    .ok()
                    .and_then(|q| q.4)
                    .map_or(0x8, |s| s.0.unit_flags());
                let send = server_ride::PathSend {
                    net: &net.0,
                    decks: &decks,
                    now_ms: idle_ms,
                    now: time.elapsed_secs(),
                };
                if live {
                    swim::decide_on_path(&mut player, surface_y, unit_flags, &mut commands, &send);
                } else {
                    swim::decide_on_seat_path(&mut player, surface_y, unit_flags, &send);
                }
                swim::status_edge(&mut commands, was_status, player.swim_status);
                if live {
                    server_ride::expire_deferred_on_path(&mut player, &send);
                } else {
                    server_ride::expire_deferred_on_seat_path(&mut player, &send);
                }
            }
            // The moving body's transform is the truth; without this the camera stays behind
            // during a fear. Not while reseating, when `Player` still holds the body let go.
            if player.control_lost && !player.reseat {
                if let Ok((_, t, ..)) = body.single() {
                    let yaw = server_ride::yaw_of(t.rotation);
                    if t.translation != player.pos {
                        let swims = player
                            .move_flags()
                            .intersects(crate::units::creature_anim::move_flags::SWIMMING);
                        let surface_y = swim::surface_over_feet(world, t.translation);
                        swim::splash_only(&mut player, surface_y, t.translation.y, swims);
                    }
                    player.pos = t.translation;
                    player.model_yaw = yaw;
                    // Standing, it only shows the turn to its facing (`0x735f60`), which is its block's.
                    if world_q.5.is_empty() {
                        player.face_yaw = yaw;
                    }
                }
            }
            // Far sight outlives all three (Sentry Totem has no interrupt flags), and the
            // auto-follow runs through the reference's `Track` and `Fear` states.
            seat.0 = Some(SeatInput {
                dt,
                turn_delta: 0.0,
                // The last streamed word, which `wire_in` merges from the server's poses.
                swimming: player
                    .move_flags()
                    .intersects(crate::units::creature_anim::move_flags::SWIMMING),
                face_yaw: player.face_yaw,
                follow_command,
                subject: dynamics.subject,
                moved,
            });
            // With no mover nothing is sent (`0x71ef28`), the setter's flush having halted the block
            // (`0x6ed7e0`). Never under a ride, whose FORWARD is deliberate, nor across a hand-over,
            // whose take-control edge clears them.
            if !player.server_riding && !player.reseat {
                player.move_flags = MoveFlags::empty();
                player.wire_tail = Default::default();
            }
            // The server's events but the knockbacks, which wait for the executor; a path on the
            // block holds them all, its unit skipped by the movers walk (`0x6f1421`).
            let acks = if player
                .driven
                .path
                .as_ref()
                .is_some_and(benilla_movement::spline::Path::live)
            {
                Vec::new()
            } else {
                player
                    .driven
                    .queue
                    .take_server(|a| !matches!(a, movement_net::OwedAck::Knock(_)))
            };
            return Some(Begun::Sends(Sends::Undriven(acks)));
        }
        // The look turns the turn keys into strafes (`0x5fafbc`).
        let mouselook = both_buttons || rig.look == Some(LookButton::Right);
        input::log_unmapped_buttons(&buttons);
        // The driven unit's own speeds: the reference's input path never reads ours for another
        // mover, so a possessed creature moves and turns at its own.
        let mover_speeds = body.single().ok().and_then(|q| q.6).map(|s| s.0);
        // Zero is the ctor state, not a rate: a unit whose create block has not landed falls back.
        let turn_rate = mover_speeds
            .map(|s| s.turn_rate)
            .filter(|r| *r > 0.0)
            .unwrap_or(TURN_RATE);
        // The input's started bits and the auto-move's, which the stand reads.
        let moving = player.synced.moving() || player.auto_forward;
        let turned = player.synced.turning() || player.auto_turning;
        // The stand state and the sheath toggle, which interlock.
        posture::update(
            &mut player,
            &body,
            &net.0,
            &mut net.2,
            &mut net.4,
            &mut net.5,
            &mut commands,
            moving,
            turned,
            &pointer.5,
        );
        // The server's speeds (the LIVING block, then `SMSG_FORCE_*_SPEED_CHANGE`), or before the
        // create and under the `WOW_MOVE_SPEED` override, a set at the 2.5/4.5/7.0 ratios.
        let speeds = match mover_speeds {
            Some(s) if !move_speed.env_override => s,
            _ => benilla_protocol::MoveSpeeds {
                walk: move_speed.value * WALK_RATIO,
                run: move_speed.value,
                run_back: move_speed.value * RUN_BACK_RATIO,
                ..Default::default()
            },
        };
        let was_swimming = player.swimming;
        let was_status = player.swim_status;
        let now = time.elapsed_secs();
        let feet = player.pos;
        // The flight status check at the last update's end, beside the swim decision and ahead of
        // it (`0x73a890` from `0x73ab20`): its edge queues the flight start or end at that update's
        // time (`0x6ef230`), the start stamping the flight status time. Its rising test reads the
        // block as that update left it (`0x986ea0` at `0x73aad0`).
        // Both end the update of a listed body alone (`0x6f147f` -> `0x6f0bba` -> `0x73ab20`): one
        // the walk passed over, still, is checked again only on a status or a create, or once an
        // event lists it (`0x6eb9a6`, `0x6e8397`).
        let decided = !player.driven.passed_over;
        let at = player.driven.last_ms.unwrap_or(idle_ms);
        let edge = decided
            .then(|| {
                flight::status(
                    player.modes.can_fly,
                    player.flying,
                    player.airborne_since.is_some(),
                    benilla_movement::fall::rising(&player.driven.block),
                    player.flight_since,
                    at as f32 / 1000.0,
                    || flight::height_above_ground(&collide, feet),
                )
            })
            .flatten();
        if let Some(edge) = edge {
            let on = edge == flight::Edge::TakeOff;
            flight::queue_edge(&mut player, on, at);
            move_trace::flight(on, feet);
        }

        // Swim or walk, latched with hysteresis at the swim decision's boundary against flicker.
        let surface_y = swim::surface_over_feet(world, player.pos);
        // For the jump key and the walk's pitch, which ask between two updates.
        player.liquid_surface = surface_y;
        if benilla_assets::trace::enabled() {
            let wow = benilla_assets::coords::bevy_to_wow(player.pos);
            let claim = world.claim_at(benilla_world::world_point::Subject::Player, wow);
            move_trace::liquid_claim(&format!("{claim:?}"), wow, surface_y);
        }
        // The mover's `UNIT_FIELD_FLAGS` for the swim gate (`0x730d6c`); a body whose fields have
        // not landed is our own, and a player always carries `0x8`.
        let unit_flags = body
            .single()
            .ok()
            .and_then(|q| q.4)
            .map_or(0x8, |s| s.0.unit_flags());
        let swimming = if decided {
            swim::decide(
                &mut player,
                surface_y,
                unit_flags,
                was_swimming,
                &mut commands,
            )
        } else {
            player.swimming
        };
        if let Some(surface) = surface_y {
            move_trace::swim(player.pos.y, surface, swimming, player.collision_height.0);
        }
        // Into the water a flyer swims: the swim start clears FLYING (`0x989660`).
        if swimming {
            player.flying = false;
        }
        // A swimmer leaves through the top by a jump, which clears SWIMMING before the mover (the
        // fall start, `0x988370`). The swim decision jumps an ascent within a third of a yard of
        // the swim depth (`0x730e52`), reading the latch it enters with; a root refuses it, as every
        // jump (`0x9883f0`). It goes through the jump-key core (`0x72eb80`), which eats a mounted,
        // still swimmer's press in deep water, and queues the jump (`0x6ecc20`); the core reads the
        // block's own bits.
        let (block_moving, block_turning) = vertical::block_moves(&player.driven.block);
        let mount_display = body
            .single()
            .ok()
            .map_or(0, |(.., store, _, _, _, _, _, _)| {
                store.map_or(0, |s| s.0.unit_mount_display_id())
            });
        let press = vertical::jump_press(vertical::JumpInputs {
            mount_display,
            mount_jumps_when_still: pointer
                .4
                .as_ref()
                .is_some_and(|c| c.mount_jumps_when_still(mount_display)),
            can_fly: player.modes.can_fly,
            moving: block_moving,
            turning: block_turning,
            deep: crate::units::creature_anim::net::deep_in_liquid(
                surface_y,
                player.pos.y,
                player.collision_height.0,
            ),
        });
        let ascending = player.driven.block.flags & benilla_movement::flags::ASCENDING != 0;
        let hop = was_swimming
            && press == vertical::JumpPress::Jump
            && !player.modes.rooted
            && surface_y.is_some_and(|s| {
                vertical::surface_hop(
                    ascending,
                    swim::depth_over_feet(s, player.pos.y),
                    player.collision_height.0,
                )
            });
        // The last knockback queued, an event the executor launches and acks (`0x6f027e`); its
        // receipt's movement-start teardown (`0x72d1be`-`0x72d236`) ran in its handler
        // ([`super::mover_sync::server_moves_mover`]).
        let knockback = player
            .driven
            .queue
            .server()
            .filter_map(|a| match a {
                movement_net::OwedAck::Knock(k) => Some(k),
                _ => None,
            })
            .last();

        let breach = hop;
        if breach {
            player.swimming = false;
        }
        let swimming = swimming && !breach;
        swim::status_edge(&mut commands, was_status, player.swim_status);
        let flying = player.flying;

        // The body on 12340's movement layer: this frame's verbs, then the update (`0x6f09f0`).
        let held = player.settling;
        let now_ms = idle_ms;
        let (radius, scale, ghost, hover_height) = {
            let r = world_q.2.single().map_or(1.0 / 3.0, |r| r.0);
            let q = body.single().ok();
            let scale = q.and_then(|q| q.9).map_or(1.0, |n| n.scale.max(1.0));
            let store = q.and_then(|q| q.4);
            let ghost = store.is_some_and(|s| s.0.player_flags() & 0x10 != 0);
            // The hover height is the descriptor's `UNIT_FIELD_HOVERHEIGHT` as is (`0x71ca3f`).
            let hover = store.map_or(0.0, |s| s.0.unit_hover_height());
            (r, scale, ghost, hover)
        };
        let p = &mut *player;
        // The movement clock, raised to its last update's (`0x5fbc29`), and the packet clock less it.
        let call_ms = match p.driven.last_ms {
            Some(l) if (now_ms.wrapping_sub(l) as i32) < 0 => l,
            _ => now_ms,
        };
        let packet_offset = benilla_protocol::client_uptime_ms().wrapping_sub(now_ms);
        // The swim decision's hop (`0x72eb80` at `0x730e7a`), queued at its call (`0x6ec090`).
        if hop {
            p.driven.queue.enqueue(super::move_queue::Queued {
                time: call_ms,
                event: super::move_queue::MoveEvent::Jump,
            });
        }
        // The server's events, each queued in its handler's step at its time (`0x86ae20` at
        // `0x7307ab`, `0x6ec090`), which the block keeps until the executor runs each.
        let server: Vec<_> = p.driven.queue.server().collect();
        let pending = driven::Pending::of(&server);
        let b = &p.driven.block;
        let intent = driven::Intent {
            walking: p.walking,
            // A jump out of the water is the swimmer's own (`0x9883f0`).
            swim: swimming || breach,
            fly: pending.keep(MoveMode::CanFly, b, benilla_movement::flags::FLYING, flying),
            rooted: pending.keep(
                MoveMode::Root,
                b,
                benilla_movement::flags::ROOT | benilla_movement::flags::PENDING_ROOT,
                p.modes.rooted || p.modes.pending_root,
            ),
            water_walking: pending.keep(
                MoveMode::WaterWalk,
                b,
                benilla_movement::flags::WATER_WALKING,
                p.modes.water_walking,
            ),
            feather_fall: pending.keep(
                MoveMode::FeatherFall,
                b,
                benilla_movement::flags::SAFE_FALL,
                p.modes.feather_fall,
            ),
            hover: pending.keep(
                MoveMode::Hover,
                b,
                benilla_movement::flags::HOVER,
                p.modes.hover,
            ),
            levitating: pending.keep(
                MoveMode::DisableGravity,
                b,
                benilla_movement::flags::DISABLE_GRAVITY,
                p.modes.levitating,
            ),
            can_fly: pending.keep(
                MoveMode::CanFly,
                b,
                benilla_movement::flags::CAN_FLY,
                p.modes.can_fly,
            ),
            flags2: pending.flags2(b, p.modes.flags2),
        };
        {
            let speeds = pending.speeds(&p.driven.block, speeds);
            let b = &mut p.driven.block;
            if !pending.height {
                b.collision_height = p.collision_height.0;
            }
            b.collision_radius = radius;
            b.step_height = scale;
            b.hover_height = hover_height;
            p.driven.set_speeds(&speeds);
        }
        let before = p.driven.block.flags;
        p.driven.verbs(&intent);
        let after = p.driven.block.flags;
        // A medium or mode change the verbs made sets the heartbeat's deadline (`0x6e9b70`).
        const SENDS: u32 = 0x02e0_113f;
        if (before ^ after) & SENDS != 0 {
            p.driven.deadline = now_ms.wrapping_add(driven::HEARTBEAT_MS);
        }
        move_trace::block("in", now_ms, &p.driven.block);
        let mover = benilla_movement::query::Mover {
            locally_controlled: true,
            active_mover: true,
            ghost,
        };
        let run = driven::Run {
            now_ms,
            held,
            mover,
            asked: driven::Asked {
                fall: p.fall,
                ..Default::default()
            },
            events: true,
            // The mover's passenger record waits on its vehicle's transition anim (`0x748073`).
            waiting: speed_ui.6.single().is_ok_and(|(.., waiting)| waiting),
            packet_offset,
            flags2: p.driven.block.flags2,
            seat: p.seat,
            stage: driven::Stage::Start,
        };
        Some(Begun::Drive(Box::new(Drive {
            run,
            decks,
            dt,
            now,
            knockback,
            dead,
            mouselook,
            turn_rate,
            follow_command,
            subject: dynamics.subject,
            moved,
            self_guid,
        })))
    } else {
        // Free fly. Park the mover first, so a detach mid-move leaves no stale flags for observers
        // to extrapolate; a no-op once stopped.
        movement_net::park_mover(&net.0 .0, &mut player);
        seat.0 = None;
        camera::fly_free(dt, &keys, typing, &mut rig, &mut cam, &mut cam_t);
        None
    }
}

/// [`control`]'s body after the update: the block back into the body's state, the body's pose and
/// the camera's inputs, and the stream it owes; what it raises fires as the step returns.
#[allow(clippy::too_many_arguments)]
fn control_after(
    In(drive): In<Box<Drive>>,
    time: Res<Time>,
    mouse_motion: Res<AccumulatedMouseMotion>,
    mut player: ResMut<Player>,
    mut rig: ResMut<CameraControl>,
    mut body: BodyQuery,
    // The hard-landing report (the wound vocal and the dust).
    mut landing: MessageWriter<crate::units::creature_anim::HardLanding>,
    mut seat: ResMut<CameraSeat>,
    scoped: Res<scoped_view::ScopedView>,
) -> Sends {
    let d = *drive;
    let Drive {
        dt,
        now,
        knockback,
        dead,
        mouselook,
        turn_rate,
        follow_command,
        self_guid,
        ..
    } = d;
    let now_ms = d.run.now_ms;
    let decks = &d.decks;
    let p = &mut *player;
    // This frame's own turn, which the block's plot made (`0x987770`): the key turn's and a facing
    // set's the facing had not yet read (the wobble's); `seat_camera` carries the camera by it.
    let mut turn_delta = 0.0;
    move_trace::block("out", now_ms, &p.driven.block);
    let knocked = d.run.asked.launched;
    if let Some(k) = knockback {
        move_trace::knockback(knocked, k.launch);
    }

    // The block back into the body's state.
    let b = p.driven.block;
    let bf = b.flags;
    p.pos = p.driven.world_pos(decks);
    let plotted = wrap_pi(p.driven.world_facing(decks) - p.face_yaw);
    // The facing store wraps into one turn (`0x98c480`).
    p.face_yaw = wrap_pi(p.face_yaw + plotted);
    turn_delta += plotted;
    // A vehicle's key turn runs to its facing limit and stops there (`0x6f0f70`).
    if let Some(limit) = rig
        .vehicle_facing
        .and_then(|r| crate::units::vehicle::facing::clamp(p.face_yaw, r))
    {
        let past = wrap_pi(p.face_yaw - limit);
        p.face_yaw -= past;
        turn_delta -= past;
        let deck = p.driven.deck_facing(decks);
        p.driven.block.set_facing(p.face_yaw, deck);
    }
    p.driven.wrote = Some((p.pos, p.face_yaw));
    p.mover_pitch = b.pitch;
    // The launch took `CAN_FLY` (`0x6e9ff0`).
    if knocked {
        p.modes.can_fly = false;
    }
    p.walking = bf & benilla_movement::flags::WALKING != 0;
    p.swimming = bf & benilla_movement::flags::SWIMMING != 0;
    p.flying = bf & benilla_movement::flags::FLYING != 0;
    p.modes.rooted = bf & benilla_movement::flags::ROOT != 0;
    p.modes.pending_root = bf & benilla_movement::flags::PENDING_ROOT != 0;
    let falling = bf & benilla_movement::flags::FALLING != 0;
    p.airborne_since = falling.then(|| now - b.fall_time_ms as f32 / 1000.0);
    p.fall = crate::units::creature_anim::FallStart::of(d.run.asked.fall, &b);
    p.vel_y = if falling {
        -(benilla_movement::fall::fall_speed(&b) as f32)
    } else {
        0.0
    };
    // The move's speed along its ground direction, which the gait reads (`+0x8c`, `+0x70`).
    let travels = falling || bf & 0xf != 0;
    p.swim_stroke_speed = if travels { b.current_speed } else { 0.0 };
    p.horiz_vel = if travels {
        let v = b.move_dir_2d;
        benilla_assets::coords::wow_to_bevy([v.x * b.current_speed, v.y * b.current_speed, 0.0])
    } else {
        Vec3::ZERO
    };
    p.ride = decks
        .iter()
        .find(|d| d.guid == b.transport)
        .map(|d| PlayerRide {
            entity: d.entity,
            guid: d.guid,
            local_pos: benilla_assets::coords::wow_to_bevy([
                b.position.x,
                b.position.y,
                b.position.z,
            ]),
            boat_yaw: d.yaw,
        });
    let jump_tail = benilla_protocol::JumpInfo {
        zspeed: b.fall_velocity,
        cos_angle: b.move_dir_2d.x,
        sin_angle: b.move_dir_2d.y,
        xy_speed: b.current_speed,
    };
    // The landing predictor runs for the unit the client controls (`0x73d3e7`).
    let hard_landing_at = d.run.asked.landing.and_then(|(drop, soft)| {
        let flags = body
            .single()
            .ok()
            .and_then(|q| q.4)
            .map_or(0, |s| s.0.player_flags());
        // A ghost reads by `PLAYER_FLAGS` `0x10`.
        let dead_or_ghost = dead || flags & 0x10 != 0;
        crate::units::creature_anim::lands_hard(drop, soft, dead_or_ghost)
            .then_some((drop as f32, !dead && flags & 0x4000 == 0))
    });
    let afloat = p.swimming || p.flying;
    let airborne = falling;
    let swim_pitch = if afloat { b.pitch } else { 0.0 };
    let wire_fall_time = b.fall_time_ms;
    // The block's word with the transport's bit, which the status adds from the transport
    // (`0x9871ce`); the block's own `0x200` is the internal hold. The animation reads it as is.
    let mut move_flags_now = MoveFlags::from_bits(bf & !0x200);
    if b.transport != 0 || p.seat.is_some() {
        move_flags_now |= move_flags::ON_TRANSPORT;
    }
    let pose_flags = move_flags_now;
    // `0x73dab0` runs the facing chase only for a living model with a twist bone, outside
    // swimming/flying (`afloat`), a passenger's motion (states 2/5), and a fixed-facing vehicle.
    let twists = body.single().is_ok_and(|q| q.7.is_some());
    let anim_flags = gait::drive_body_heading(
        &mut player,
        pose_flags,
        dt,
        afloat,
        rig.vehicle_fixed_facing || dead || !twists,
        bf & 0xf != 0,
        airborne,
        bf & (benilla_movement::flags::LEFT | benilla_movement::flags::RIGHT) != 0 || mouselook,
        turn_rate,
    );
    player.swim_body_pitch = crate::units::creature_anim::ease_swim_pitch(
        player.swim_body_pitch,
        move_flags_now,
        swim_pitch,
        dt,
    );
    let facing_delta = wrap_pi(player.model_yaw - player.swim_smooth_facing);
    player.swim_smooth_facing = player.model_yaw;
    player.swim_body_roll = crate::units::creature_anim::ease_swim_roll(
        player.swim_body_roll,
        move_flags_now,
        facing_delta,
        dt,
        // With no forward or back the pitch targets level, so off level is still easing.
        player.swim_body_pitch != 0.0,
    );
    body_pose::drive(
        &mut player,
        &mut body,
        &mut landing,
        afloat,
        anim_flags,
        hard_landing_at,
    );

    // The spyglass lock (aura 76): re-parking each frame stands in for the reference's camera
    // flag `0x8`, which makes the camera's view set return early.
    if scoped.active() {
        rig.park_distance(0.0);
    }
    // Far sight moves only the picture: the seat orbits the object, all else runs.

    // `WOW_CAM_DUMP`: this frame's input beside `seat_camera`'s realized `[cam]` line.
    if crate::player::camera::cam_dump_enabled() {
        eprintln!(
            "[turn] t={:.6} dt={:.6} dx={:.3} dy={:.3} look={} face={:.6} model={:.6} \
             pos [{:.4},{:.4},{:.4}] pivot={:.4}->{:.4}",
            time.elapsed_secs_f64(),
            dt,
            mouse_motion.delta.x,
            mouse_motion.delta.y,
            match rig.look {
                Some(LookButton::Right) => "R",
                Some(LookButton::Left) => "L",
                None => "-",
            },
            player.face_yaw,
            player.model_yaw,
            player.pos.x,
            player.pos.y,
            player.pos.z,
            // The pivot channel's live height and its target.
            rig.pivot.probe().0,
            rig.pivot.probe().1,
        );
    }
    // `turn_delta` is our own turn; the deck's yaw reached `cam.yaw` in the ride carry.
    seat.0 = Some(SeatInput {
        dt,
        turn_delta,
        // From the pitch's word, so the two agree on the frame the water starts.
        swimming: move_flags_now.intersects(move_flags::SWIMMING),
        face_yaw: player.face_yaw,
        follow_command,
        subject: d.subject,
        moved: d.moved,
    });

    // Stream the movement: the update's sends in their order, the queued events each through
    // the move sender (`0x6ef860` at `0x6f0b58` -> `0x7413f0`) and the heartbeats, then the
    // step's landing, transport and medium edges.
    let wire_transport = movement_net::wire_transport(&player);
    // A held frame is simulation time skipped; the mover named is the one we drive.
    let skip = movement_net::SkipClock {
        dt: time.delta_secs(),
        skipped: d.run.asked.skipped as f32 / 1000.0,
        held: player.settling,
        mover: player.foreign_mover.or(self_guid),
        refused: {
            let b = &player.driven.block;
            b.spline.is_some_and(|s| s.flags & SPLINE_TIME_SKIP == 0)
                || b.flags & benilla_movement::flags::ON_TRANSPORT != 0
        },
    };
    let wire_pitch = player.wire_pitch();
    let job = movement_net::StreamJob {
        move_flags_now,
        pitch: wire_pitch,
        arc: movement_net::ArcEdges {
            landed: d.run.asked.fall_land,
            fall_time: wire_fall_time,
            jump: jump_tail,
            fall_reset: d.run.asked.fall_reset,
            change_transport: d.run.asked.transport.is_some(),
            ran: d.run.asked.ran,
            sent_early: d.run.asked.sent_early,
            jumped_early: d.run.asked.jumped_early,
        },
        now,
        now_ms,
        transport: wire_transport,
        skip,
    };
    Sends::Stream(job)
}

/// What the movement idle hands the camera update: its own step's clock, turn, swim bit, facing,
/// input word and subject state. The camera's settings (`cameraSmoothStyle`, its options), the
/// world's rect and the subject's position are read at the camera update itself (`0x607b00`, at
/// `0x4fa7bc`), after the frame's layer update.
#[derive(Clone, Copy)]
pub(super) struct SeatInput {
    dt: f32,
    /// This frame's own turn, which carries the camera rigidly.
    turn_delta: f32,
    /// The driven body's own SWIMMING bit, which picks its pivot height (`0x60469d`).
    swimming: bool,
    face_yaw: f32,
    follow_command: u32,
    subject: camera_dynamics::SubjectState,
    /// The driven body was put somewhere else ([`Player::put_elsewhere`]).
    moved: bool,
}

/// The follow settings as the camera reads them: far sight turns the auto-follow off, since our
/// facing is not "behind" for a body we only watch.
fn seat_follow_config(
    cfg: &camera::FollowConfig,
    view: &view_subject::ViewSubject,
) -> camera::FollowConfig {
    let never = view.remote.is_some();
    camera::FollowConfig {
        style: if never {
            camera::FollowStyle::Never
        } else {
            cfg.style
        },
        tracking_style: if never {
            camera::FollowStyle::Never
        } else {
            cfg.tracking_style
        },
        ..*cfg
    }
}

/// The camera's state the movement idle leaves for the world update's seat; `None` while free fly
/// or nothing drives it.
#[derive(Resource, Default)]
pub(crate) struct CameraSeat(Option<SeatInput>);

/// The aspect of the box that the arm's trace carries (`0x605c34`), from this frame's world rect: the
/// lens is fitted to that only behind the seat. An empty rect has none, and the lens's last stands.
fn box_aspect(rect: &benilla_world::camera_step::WorldViewRect, lens: &Projection) -> f32 {
    rect.0.and_then(|r| r.aspect()).unwrap_or(match lens {
        Projection::Perspective(p) => p.aspect_ratio,
        _ => 1.0,
    })
}

/// The camera update (`0x607b00`, called from the world update `0x4fa5f0` at `0x4fa7bc`): seat the
/// camera after the layer update, so a camera call an `OnUpdate` made shows in the same frame.
#[allow(clippy::too_many_arguments)]
pub(super) fn seat(
    mut pending: ResMut<CameraSeat>,
    player: Res<Player>,
    view: Res<view_subject::ViewSubject>,
    // The settings, live: a `SetCVar` this frame's press or `OnUpdate` made shows now.
    follow_cfg: Res<camera::FollowConfig>,
    views: Res<camera_view::CameraViews>,
    options: Res<camera_dynamics::CameraOptions>,
    rect: Res<benilla_world::camera_step::WorldViewRect>,
    mut rig: ResMut<CameraControl>,
    collide: benilla_world::collision::WorldCollision,
    facets: Option<Res<benilla_world::terrain_stream::FacetMap>>,
    followed: view_subject::FollowedUnit,
    mut cameras: Query<(&mut Transform, &mut FlyCam, &Projection), With<Camera>>,
) {
    let Some(s) = pending.0.take() else {
        return;
    };
    let Ok((mut cam_t, mut cam, projection)) = cameras.single_mut() else {
        return;
    };
    let lens = benilla_world::collision::CameraLens::new(
        facets.as_deref().map(|map| map as _),
        box_aspect(&rect, projection),
        benilla_world::view::NEAR_CLIP,
    );
    let target = followed.target(&view, s.moved);
    rig.dive_tilt.follow(target);
    // Held whatever the setting, which only decides whether it is asked (`0x6075d7`).
    let held = followed.keeps_view(&view, &player, &mut rig.held_transport, target, s.dt);
    let pivot = followed.pivot_height(&view, s.swimming, options.stoops(rig.wants_first_person()));
    // Asked of the views as they stand, so a `SaveView` or `ResetView` of this frame shows.
    rig.follow.holds_view = !follow_cfg.custom_view_smoothing && !views.current_is_default();
    camera::seat_on_subject(
        s.dt,
        s.turn_delta,
        player.pos,
        followed.collision_height(&view),
        pivot,
        &view,
        &mut rig,
        &mut cam,
        &mut cam_t,
        &collide,
        &lens,
        &camera::FollowInput {
            cfg: seat_follow_config(&follow_cfg, &view),
            face_yaw: s.face_yaw,
            command: s.follow_command,
        },
        &camera_dynamics::DynamicsInput {
            options: *options,
            smooth_style: follow_cfg.style,
            tracking_style: follow_cfg.tracking_style,
            subject: camera_dynamics::SubjectState {
                keeps_view: !options.water_collision && held,
                ..s.subject
            },
            // Of this frame's place: a teleport renews the unit's liquid (`0x7440f0`) before it makes
            // the camera's state anew (`0x741625`).
            water: followed.water(&view, player.pos),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::lua_api::calls::raise_step_tests::RaiseRig;
    use benilla_session::net::ClientCommand;

    /// Each pitch stop the executor ran clears the stored target, then reports the angle before
    /// the next one's (`0x5fb510`).
    #[test]
    fn a_pitch_stop_reports_inside_the_update() {
        let mut rig = RaiseRig::new(&["VEHICLE_ANGLE_UPDATE"], "(select(2, ...))");
        let me = rig.me;
        let world = rig.world();
        let mut cat = benilla_formats::VehicleCatalog::default();
        cat.vehicles.insert(36, Default::default());
        world.insert_resource(crate::units::vehicle::VehicleTables::of_catalog(cat));
        world.entity_mut(me).insert(crate::units::vehicle::Vehicle {
            id: 36,
            raw_facing: 0.0,
        });
        world.insert_resource(crate::units::vehicle::MoverGlobal(
            crate::frames::lua_api::calls::raise_step_tests::ME,
        ));
        let stops = |world: &mut World| {
            let mut asked = driven::Asked {
                angle_reports: vec![0.5, 0.25],
                ..Default::default()
            };
            report_pitch_stops(world, &mut asked);
        };
        assert_eq!(
            rig.frame(stops),
            ["VEHICLE_ANGLE_UPDATE 0.5 1", "VEHICLE_ANGLE_UPDATE 0.25 1"]
        );
    }

    /// In the frame of a resize the box has the new rect's aspect, with the lens still at the last
    /// one's; an empty rect leaves it the lens's.
    #[test]
    fn the_cameras_box_has_the_aspect_of_this_frames_rect() {
        use benilla_world::camera_step::{WorldRect, WorldViewRect};
        let rect = |w: u32, h: u32| {
            WorldViewRect(Some(WorldRect::whole(&bevy::camera::RenderTargetInfo {
                physical_size: UVec2::new(w, h),
                scale_factor: 1.0,
            })))
        };
        let last = Projection::from(PerspectiveProjection {
            aspect_ratio: 1.6,
            ..default()
        });
        assert_eq!(box_aspect(&rect(1000, 400), &last), 2.5);
        assert_eq!(box_aspect(&rect(1000, 0), &last), 1.6);
        assert_eq!(box_aspect(&WorldViewRect(None), &last), 1.6);
    }

    const ME: u64 = 0x45;
    /// The lake lies 10 yd round the origin, its surface this high; past it the ground is dry.
    const SURFACE: f32 = 5.0;
    const LAKE: f32 = 0.0;
    const LAND: f32 = 100.0;

    /// A human in our hands, `depth` under the height of the lake's surface, at `x`, with the
    /// camera behind it. Returned with it is what its messages go to.
    fn world_with_a_lake(
        x: f32,
        depth: f32,
        pitch: f32,
    ) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
        ))
        .init_asset::<Mesh>()
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_micros(16_667),
        ))
        .insert_resource(NetCommands(tx))
        .insert_resource(benilla_session::net::SelfGuid(Some(ME)))
        .insert_resource(MoveSpeed {
            value: 7.0,
            env_override: false,
        })
        .insert_resource(camera::FollowConfig {
            style: camera::FollowStyle::Never,
            tracking_style: camera::FollowStyle::Never,
            ..default()
        })
        .insert_resource(camera_dynamics::CameraOptions {
            water_collision: true,
            terrain_tilt: false,
            ..default()
        })
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<camera_zoom::ZoomLimit>()
        .init_resource::<camera_zoom::VehicleSeatZoom>()
        .init_resource::<benilla_world::camera_step::WorldViewRect>()
        .init_resource::<crate::ui_host::script::UiKeyboardCapture>()
        .init_resource::<crate::runtime::bindings::BindingsState>()
        .init_resource::<scoped_view::ScopedView>()
        .init_resource::<view_subject::ViewSubject>()
        .init_resource::<CameraSeat>()
        .init_resource::<camera_view::CameraViews>()
        .init_resource::<Player>()
        .add_message::<benilla_session::net::TeleportMessage>()
        .add_message::<benilla_session::net::SpeedChangeMessage>()
        .add_message::<benilla_session::net::MoveModeMessage>()
        .add_message::<benilla_session::net::KnockBackMessage>()
        .add_message::<benilla_session::net::SelfMoveMessage>()
        .add_message::<benilla_session::net::SelfCreateMover>()
        .add_message::<benilla_session::net::DrivenMove>()
        .add_message::<benilla_session::net::DrivenCreate>()
        .add_message::<WorldportMessage>()
        .add_message::<StandStateRequest>()
        .add_message::<super::super::ServerStandState>()
        .add_message::<crate::units::creature_anim::SheathRequest>()
        .add_message::<crate::units::creature_anim::HardLanding>();
        app.finish();
        app.cleanup();
        app.update();
        let world = app.world_mut();
        benilla_world::world_point::init_world_point_resources(world);
        let still = benilla_formats::LiquidKind::Still;
        benilla_world::world_point::lay_liquid_for_tests(world, still, SURFACE);
        world.insert_resource(CameraControl::at_distance_for_test(4.0));
        let mut cam = FlyCam::test_default();
        cam.park(0.0, pitch);
        world.spawn((
            Camera::default(),
            Projection::default(),
            Transform::default(),
            cam,
        ));
        world.spawn((Window::default(), PrimaryWindow));
        let height = crate::units::entities::CollisionHeight(2.031);
        let at = benilla_assets::coords::wow_to_bevy([x, 0.0, SURFACE - depth]);
        world.spawn((
            Embodied,
            benilla_session::net::SelfPlayer,
            benilla_session::net::Guid(ME),
            Transform::from_translation(at),
            benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Player,
                display_id: Some(1),
                scale: 1.0,
            },
            height,
            CameraPivot {
                height_local: 1.900_27,
                swim_drop_local: 0.4449,
                ..default()
            },
        ));
        let mut player = world.resource_mut::<Player>();
        player.active = true;
        player.pos = at;
        player.collision_height = height;
        (app, rx)
    }

    /// `n` frames of the movement and the camera: the pivot's live height over the feet, and the
    /// camera's pitch.
    fn frames(app: &mut App, n: usize) -> (f32, f32) {
        use bevy::ecs::system::RunSystemOnce;
        for _ in 0..n {
            app.update();
            control(app.world_mut());
            let seated = app.world().resource::<CameraSeat>().0.is_some();
            assert!(seated, "the movement hands the camera its inputs");
            app.world_mut().run_system_once(seat).unwrap();
        }
        let world = app.world_mut();
        let mut cams = world.query::<&FlyCam>();
        let pitch = cams.single(world).expect("one camera").pitch;
        (world.resource::<CameraControl>().pivot.probe().0, pitch)
    }

    /// The server's teleport to `x`, `depth` under the height of the lake's surface, at its receipt.
    fn teleport(app: &mut App, x: f32, depth: f32) {
        let world = app.world_mut();
        world.write_message(benilla_session::net::TeleportMessage {
            guid: ME,
            counter: 1,
            position: [x, 0.0, SURFACE - depth],
            orientation: 0.0,
            transport: None,
            arrival: 0,
        });
        super::super::receive_server_moves(world);
        assert!(world.resource::<Player>().teleported, "received");
    }

    /// The camera goes by the water of the place a teleport leads to from its first frame on
    /// (`0x7440f0`, ahead of `0x741625`): the water left behind holds no pivot down on dry land, and
    /// the new one does at once.
    #[test]
    fn a_teleport_brings_the_camera_the_water_of_its_place_at_once() {
        // Out of the lake, to where its surface would be 2 yd over the feet.
        let (mut app, _rx) = world_with_a_lake(LAKE, 1.65, 0.0);
        let (swimming, _) = frames(&mut app, 3);
        assert!((swimming - 1.4554).abs() < 2e-3, "swims: {swimming}");
        teleport(&mut app, LAND, 2.0);
        let (first, _) = frames(&mut app, 1);
        assert!(first >= swimming, "not held down: {first}");
        let (stood, _) = frames(&mut app, 60);
        assert!((stood - 1.8643).abs() < 2e-3, "stands: {stood}");

        // Into it, where the water holds the pivot 5/6 yd under the surface.
        let (mut app, _rx) = world_with_a_lake(LAND, 2.0, 0.0);
        let (standing, _) = frames(&mut app, 3);
        assert!((standing - 1.8643).abs() < 2e-3, "stands: {standing}");
        teleport(&mut app, LAKE, 2.3);
        let (first, _) = frames(&mut app, 1);
        let held = 2.3 - 5.0 / 6.0 + 1.0 / 9.0;
        assert!((first - held).abs() < 2e-3, "held down: {first}");
    }

    /// A camera beside the character stays there on a W press while the current view is saved off
    /// its default (`0x5fff40`), unless `cameraCustomViewSmoothing` is on or a reset took it back.
    #[test]
    fn a_view_saved_off_its_default_arms_no_return() {
        use benilla_ui::script::CameraViewRequest::{Reset, Save, Set};
        use bevy::ecs::system::RunSystemOnce;

        const SIDE: f32 = std::f32::consts::FRAC_PI_2;
        let (mut app, _rx) = world_with_a_lake(LAND, 2.0, 0.0);
        let world = app.world_mut();
        world.init_resource::<crate::runtime::cvars::Cvars>();
        world.insert_resource(camera::FollowConfig {
            style: camera::FollowStyle::Always,
            tracking_style: camera::FollowStyle::Always,
            ..default()
        });
        let camera = world
            .query_filtered::<Entity, With<FlyCam>>()
            .single(world)
            .expect("one camera");
        world
            .entity_mut(camera)
            .insert(benilla_world::view::WorldCamera);

        // `secs` of camera updates with `command` as the input word: the yaw it ends on.
        let seat_for = |world: &mut World, command: u32, secs: f32| {
            for _ in 0..(secs * 100.0).round() as u32 {
                world.resource_mut::<CameraSeat>().0 = Some(SeatInput {
                    dt: 0.01,
                    turn_delta: 0.0,
                    swimming: false,
                    face_yaw: 0.0,
                    follow_command: command,
                    subject: default(),
                    moved: false,
                });
                world.run_system_once(seat).unwrap();
            }
            world.get::<FlyCam>(camera).expect("the camera").yaw
        };
        let turn_to_side = |world: &mut World| {
            seat_for(world, 0, 3.0);
            let mut cam = world.get_mut::<FlyCam>(camera).expect("the camera");
            cam.yaw = SIDE;
        };
        let run_forward = |world: &mut World| seat_for(world, camera::follow_cmd::FORWARD, 3.0);
        let call = |world: &mut World, request| camera_view::run_request(world, request);

        call(world, Set(3));
        turn_to_side(world);
        assert!(
            run_forward(world).abs() < 1e-4,
            "a default view, the camera moved by hand"
        );

        turn_to_side(world);
        call(world, Save(3));
        call(world, Set(3));
        assert_eq!(run_forward(world), SIDE, "a saved view");

        world
            .resource_mut::<camera::FollowConfig>()
            .custom_view_smoothing = true;
        turn_to_side(world);
        assert!(run_forward(world).abs() < 1e-4, "the CVar at 1");
        world
            .resource_mut::<camera::FollowConfig>()
            .custom_view_smoothing = false;

        call(world, Reset(3));
        turn_to_side(world);
        assert!(run_forward(world).abs() < 1e-4, "the view reset");

        // A refusal arms nothing and stops nothing: the return under way lands.
        turn_to_side(world);
        let midway = seat_for(world, camera::follow_cmd::FORWARD, 0.2);
        assert!(midway > 0.1 && midway < SIDE, "under way: {midway}");
        call(world, Save(3));
        assert!(run_forward(world).abs() < 1e-4, "saved midway");

        call(world, Reset(3));
        turn_to_side(world);
        world.resource_mut::<CameraControl>().follow.sticky = true;
        assert_eq!(
            run_forward(world),
            SIDE,
            "the sticky bit, on a default view"
        );
    }

    /// The camera update returns a pitch from past 30 degrees down when the character runs, with
    /// the settings at their defaults.
    #[test]
    fn the_seat_returns_a_steep_camera_to_thirty_degrees() {
        use bevy::ecs::system::RunSystemOnce;

        let (mut app, _rx) = world_with_a_lake(LAND, 2.0, 0.0);
        let world = app.world_mut();
        // The rig's world has the follow off.
        world.insert_resource(camera::FollowConfig::default());
        let camera = world
            .query_filtered::<Entity, With<FlyCam>>()
            .single(world)
            .expect("one camera");
        world.get_mut::<FlyCam>(camera).expect("the camera").pitch = -60.0_f32.to_radians();

        let seat_for = |world: &mut World, command: u32, secs: f32| {
            for _ in 0..(secs * 100.0).round() as u32 {
                world.resource_mut::<CameraSeat>().0 = Some(SeatInput {
                    dt: 0.01,
                    turn_delta: 0.0,
                    swimming: false,
                    face_yaw: 0.0,
                    follow_command: command,
                    subject: default(),
                    moved: false,
                });
                world.run_system_once(seat).unwrap();
            }
            let cam = world.get::<FlyCam>(camera).expect("the camera");
            -cam.pitch.to_degrees()
        };
        assert!((seat_for(world, 0, 1.0) - 60.0).abs() < 1e-3, "standing");
        // 30 degrees at 45 a second, on the cosine step: 45 degrees after a third of a second.
        let midway = seat_for(world, camera::follow_cmd::FORWARD, 0.33);
        assert!((midway - 45.0).abs() < 1.0, "{midway}");
        let landed = seat_for(world, camera::follow_cmd::FORWARD, 1.0);
        assert!((landed - 30.0).abs() < 1e-3, "{landed}");
    }

    /// A map with no terrain tiles, so the mover's gather (`0x75ff90`) finds the world empty and
    /// the fall step (`0x7618b0`) runs its clock. The default map has every tile and none loaded:
    /// the active mover inside a tile not loaded meets the pending wall round its own chunk
    /// (`0x7a5a60`), the gather fails and the frame gives up its time (`0x762e00`), so the fall
    /// clock stands still, as 12340's does on terrain not streamed in.
    fn no_tiles(app: &mut App) {
        let map = benilla_world::terrain_stream::FacetMap::new(false, |_, _| false);
        app.world_mut().insert_resource(map);
    }

    /// A jump launched at `speed`, with the player as the launch frame's `control_after` leaves it:
    /// the block falling from 0 ms, airborne since now, and rising at the launch speed.
    fn launch(app: &mut App, speed: f32) {
        let now = app.world().resource::<Time>().elapsed_secs();
        let mut player = app.world_mut().resource_mut::<Player>();
        let p = &mut *player;
        let (pos, yaw) = (p.pos, p.face_yaw);
        p.driven.relocate(pos, yaw, 0, &[]);
        p.driven.wrote = Some((pos, yaw));
        assert!(p.driven.block.start_falling(speed), "the launch");
        p.airborne_since = Some(now);
        p.vel_y = -(benilla_movement::fall::fall_speed(&p.driven.block) as f32);
        assert!(p.vel_y > 0.0, "rising");
    }

    /// A jump into deep water starts to swim on the first decision whose block, as the last
    /// update left it, has fallen past the apex (`0x986ea0` at `0x730dd5`, the decision after the
    /// update at `0x6f0bba`): the fall's own ms count against `v·−1/g`, never a clock a frame on.
    #[test]
    fn a_jump_into_deep_water_swims_once_its_fall_time_passes_the_apex() {
        // The jump's launch speed, `−7.9555473` (`0xaa33dc`): it tops out at 412.39 ms, risen
        // 1.64 yd, still 3.36 yd under the surface.
        const JUMP: f32 = benilla_movement::block::JUMP_VELOCITY;
        let (mut app, _rx) = world_with_a_lake(LAKE, 5.0, 0.0);
        no_tiles(&mut app);
        launch(&mut app, JUMP);
        let mut read = Vec::new();
        for _ in 0..60 {
            let ms = app.world().resource::<Player>().driven.block.fall_time_ms;
            frames(&mut app, 1);
            let player = app.world().resource::<Player>();
            read.push(ms);
            if player.swimming {
                break;
            }
            assert_ne!(
                player.driven.block.flags & benilla_movement::flags::FALLING,
                0,
                "still falling at {ms} ms: {read:?}"
            );
        }
        let player = app.world().resource::<Player>();
        assert!(player.swimming, "it swims: {read:?}");
        let (&start, before) = read.split_last().unwrap();
        assert!(start >= 413, "not before the apex: {read:?}");
        assert!(before.iter().all(|&ms| ms <= 412), "nor after it: {read:?}");
    }

    /// A jump into deep water sets the swim status bit on its first decision, by the depth, while
    /// the launch still holds the swim start back (`0x730ed1`-`0x730ef5`, `0x730dd5`).
    #[test]
    fn a_jump_into_deep_water_sets_the_swim_status_before_the_swim_starts() {
        const JUMP: f32 = benilla_movement::block::JUMP_VELOCITY;
        let (mut app, _rx) = world_with_a_lake(LAKE, 5.0, 0.0);
        no_tiles(&mut app);
        launch(&mut app, JUMP);
        frames(&mut app, 1);
        let player = app.world().resource::<Player>();
        assert!(!player.swimming, "the start waits for the apex");
        assert!(player.swim_status, "the bit does not");
    }

    /// The usable update runs on the status bit's change (`0x730f00`-`0x730f1e`), not the latch's:
    /// a jump into deep water raises the bit by the depth on its first decision while the launch
    /// holds the start back (`0x730dd5`), and the update runs in that frame; the next, with the
    /// bit held, runs none.
    #[test]
    fn the_usable_update_runs_on_the_status_bit_s_edge_not_the_latch_s() {
        const JUMP: f32 = benilla_movement::block::JUMP_VELOCITY;
        let (mut app, _rx) = world_with_a_lake(LAKE, 5.0, 0.0);
        no_tiles(&mut app);
        app.world_mut().init_resource::<swim::UsableUpdates>();
        launch(&mut app, JUMP);
        frames(&mut app, 1);
        {
            let p = app.world().resource::<Player>();
            assert!(!p.swimming && p.swim_status, "the bit before the start");
        }
        assert_eq!(
            app.world().resource::<swim::UsableUpdates>().0,
            1,
            "the bit's edge runs it"
        );
        frames(&mut app, 1);
        assert_eq!(
            app.world().resource::<swim::UsableUpdates>().0,
            1,
            "a held bit runs none"
        );
    }

    /// What a frame of ours sent that a server path could carry: the swim messages, the path's
    /// done, and every other movement message as `Other`.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum PathSent {
        StartSwim,
        StopSwim,
        Done,
        Other,
    }

    /// One movement message a frame sent: its kind, and a move's word, place, time and tail.
    #[derive(Clone, Copy, Debug)]
    struct PathMsg {
        what: PathSent,
        flags: MoveFlags,
        pos: [f32; 3],
        time: Option<u32>,
        jump: bool,
    }

    /// What one frame sent of its movement messages, in order.
    fn path_sent(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<PathMsg> {
        use benilla_session::net::MoveKind;
        let other = PathMsg {
            what: PathSent::Other,
            flags: MoveFlags::empty(),
            pos: [0.0; 3],
            time: None,
            jump: false,
        };
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::Move {
                    kind,
                    flags,
                    pos,
                    time,
                    jump,
                    ..
                } => Some(PathMsg {
                    what: match kind {
                        MoveKind::StartSwim => PathSent::StartSwim,
                        MoveKind::StopSwim => PathSent::StopSwim,
                        _ => PathSent::Other,
                    },
                    flags,
                    pos,
                    time,
                    jump: jump.is_some(),
                }),
                ClientCommand::MoveSplineDone { .. } => Some(PathMsg {
                    what: PathSent::Done,
                    ..other
                }),
                ClientCommand::ForceSpeedAck { .. }
                | ClientCommand::MoveTimeSkipped { .. }
                | ClientCommand::TeleportAck { .. }
                | ClientCommand::SetActiveMover { .. }
                | ClientCommand::NotActiveMover { .. }
                | ClientCommand::Vehicle(_) => Some(other),
                _ => None,
            })
            .collect()
    }

    /// The server's path on our body from where it stands to `to` (WoW axes) over `ms`.
    fn drive_to(app: &mut App, to: [f32; 3], ms: u32) {
        ride_world(app);
        let start = benilla_assets::coords::bevy_to_wow(app.world().resource::<Player>().pos);
        app.world_mut()
            .write_message(benilla_session::net::DrivenMove {
                transport: None,
                start,
                spline_id: 9,
                stop: false,
                flags: 0,
                duration_ms: ms,
                waypoints: vec![to],
                facing: benilla_protocol::MonsterMoveFacing::None,
                target: None,
                arc: None,
            });
    }

    /// What the ride's steps read beyond the lake rig: the guid index a final facing's target is
    /// found by ([`server_ride`]'s ride world), which the rig itself never needs.
    fn ride_world(app: &mut App) {
        app.world_mut()
            .init_resource::<benilla_session::net::GuidIndex>();
    }

    /// The swim message's frame on a live path, as the frame left the player.
    #[derive(Debug)]
    struct SwimFrame {
        at: usize,
        msg: PathMsg,
        /// The block's place in the world (WoW axes) and the deadline the frame left.
        block_pos: [f32; 3],
        deadline: u32,
        /// The clock the frame ran on, ms.
        now_ms: u32,
    }

    /// What a ride of [`drive_to`] sent, frame by frame, up to its done: each message with its
    /// frame and whether the path still rode after it; and the swim message's frame.
    struct PathRide {
        sent: Vec<(usize, bool, PathMsg)>,
        swim: Option<SwimFrame>,
        /// The frame of the done, and our place (WoW axes) after it.
        done: Option<(usize, [f32; 3])>,
    }

    /// Runs up to `n` frames of a path begun with [`drive_to`], `each` after every frame, until
    /// the frame after its done.
    fn ride_path(
        app: &mut App,
        rx: &crossbeam_channel::Receiver<ClientCommand>,
        n: usize,
        each: impl FnMut(usize, &Player),
    ) -> PathRide {
        ride_path_with(app, rx, n, |_, _, _| {}, each)
    }

    /// [`ride_path`], with `before` on the player ahead of each frame, given the frame and the
    /// clock it starts on, ms.
    fn ride_path_with(
        app: &mut App,
        rx: &crossbeam_channel::Receiver<ClientCommand>,
        n: usize,
        mut before: impl FnMut(usize, u32, &mut Player),
        mut each: impl FnMut(usize, &Player),
    ) -> PathRide {
        let mut ride = PathRide {
            sent: Vec::new(),
            swim: None,
            done: None,
        };
        for i in 0..n {
            let now_ms = crate::runtime::async_clock::now(app.world());
            before(i, now_ms, &mut app.world_mut().resource_mut::<Player>());
            frames(app, 1);
            let now_ms = crate::runtime::async_clock::now(app.world());
            let p = app.world().resource::<Player>();
            for msg in path_sent(rx) {
                ride.sent.push((i, p.server_riding, msg));
                match msg.what {
                    PathSent::Done => {
                        ride.done = Some((i, benilla_assets::coords::bevy_to_wow(p.pos)));
                    }
                    PathSent::StartSwim | PathSent::StopSwim if ride.swim.is_none() => {
                        ride.swim = Some(SwimFrame {
                            at: i,
                            msg,
                            block_pos: benilla_assets::coords::bevy_to_wow(driven::world_of(
                                &p.driven.block,
                                &[],
                            )),
                            deadline: p.driven.deadline,
                            now_ms,
                        });
                    }
                    _ => {}
                }
            }
            each(i, p);
            if ride.done.is_some_and(|(at, _)| at < i) {
                break;
            }
        }
        ride
    }

    /// The swim message's contents on a live path: the block's status after the verb (`0x7164b0`
    /// -> `0x6e90e0`, `0x987140`) at the update's time, and the heartbeat's deadline at that time
    /// plus 500 ms (`0x6e9b70` at `0x71f1d7`, `0x6e9b95`).
    fn assert_swim_status(swim: &SwimFrame) {
        let m = swim.msg;
        let d = (0..3).map(|k| (m.pos[k] - swim.block_pos[k]).abs());
        assert!(
            d.fold(0.0, f32::max) < 1e-4,
            "at the block's place: {:?} {:?}",
            m.pos,
            swim.block_pos
        );
        assert!(m.time.is_some(), "at the update's time");
        assert_eq!(
            swim.deadline,
            swim.now_ms.wrapping_add(driven::HEARTBEAT_MS),
            "the heartbeat's deadline from the send"
        );
    }

    /// A server path that takes our body down under the swim line decides the swim in its own
    /// frames: 12340's walk over the moving units skips only a SPLINE_ENABLED block (`0x6f1421`),
    /// so the update reaches the decision (`0x6f0bba` -> `0x730d10`), and the start applies at once
    /// on the live path (`0x6ee957` -> `0x989689`) and sends `MSG_MOVE_START_SWIM` at once
    /// (`0x6ee9d7` -> `0x7413f0`), which the send's path gate lets through (`0x71ef4b`,
    /// `0x9904e0`), and no other message while the path rides (`0x71ef4b`). The message carries
    /// SWIMMING and no fall, at the block's place. The path then goes on to its end with the fall
    /// ended, and its end sends the start no more. Seen in 12340: a Charge onto a creature on a
    /// lake bed reads IsSwimming 1, IsFalling 0, three frames before the body stops.
    #[test]
    fn a_server_path_into_deep_water_swims_and_sends_its_start_before_it_ends() {
        use crate::units::creature_anim::move_flags as mf;
        use benilla_movement::flags::{FALLING, SWIMMING};
        let (mut app, rx) = world_with_a_lake(LAKE, 0.0, 0.0);
        no_tiles(&mut app);
        frames(&mut app, 1);
        assert!(
            !app.world().resource::<Player>().swim_status,
            "dry at the surface"
        );
        rx.try_iter().for_each(drop);
        let to = [LAKE + 2.0, 0.0, SURFACE - 4.0];
        drive_to(&mut app, to, 1000);
        let mut seen = None;
        // After the start, while the path still rides: the body's height and the block's fall.
        let mut on = Vec::new();
        let ride = ride_path(&mut app, &rx, 120, |i, p| {
            if p.swim_status && seen.is_none() {
                let swims = p.driven.block.flags & SWIMMING != 0;
                seen = Some((i, p.server_riding, swims, p.swimming));
            } else if seen.is_some() && p.server_riding {
                on.push((p.pos.y, p.driven.block.flags & FALLING != 0));
            }
        });
        let (at, riding, block_swims, swimming) = seen.expect("the bit rises");
        assert!(riding, "while the path still runs");
        assert!(block_swims && swimming, "the start applied at once");
        let (done, end) = ride.done.expect("the path ends");
        assert!(done > at, "after the start");
        let riding: Vec<_> = ride
            .sent
            .iter()
            .filter(|s| s.1 || s.0 < done)
            .map(|s| (s.0, s.2.what))
            .collect();
        assert_eq!(
            riding,
            [(at, PathSent::StartSwim)],
            "one START_SWIM, in the bit's frame on the live path, and nothing else while it rides"
        );
        assert!(
            !ride
                .sent
                .iter()
                .any(|s| s.0 >= done && s.2.what == PathSent::StartSwim),
            "none after it"
        );
        let swim = ride.swim.expect("the start's frame");
        assert!(
            swim.msg.flags.intersects(mf::SWIMMING) && !swim.msg.flags.intersects(mf::FALLING),
            "its word swims and does not fall: {:?}",
            swim.msg.flags
        );
        assert!(!swim.msg.jump, "with no fall's tail");
        assert_swim_status(&swim);
        assert!(!on.is_empty(), "the path rides on after the start");
        assert!(
            on.iter().all(|&(_, falling)| !falling),
            "with the fall ended"
        );
        assert!(
            on.windows(2).all(|w| w[1].0 < w[0].0),
            "and still takes the body down"
        );
        assert!((end[2] - to[2]).abs() < 0.05, "to its end: {end:?}");
    }

    /// The lake rig a frame into a server path from its surface 4 yd down over 1000 ms, as a
    /// full-speed turner (`FULL_SPEED_TURNING`, `0x7414f0`), its sends so far taken.
    fn turner_on_a_path_into_the_lake() -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (mut app, rx) = world_with_a_lake(LAKE, 0.0, 0.0);
        no_tiles(&mut app);
        frames(&mut app, 1);
        app.world_mut().resource_mut::<Player>().modes.flags2 = 0x8;
        drive_to(&mut app, [LAKE + 2.0, 0.0, SURFACE - 4.0], 1000);
        frames(&mut app, 1);
        {
            let p = app.world().resource::<Player>();
            assert!(p.server_riding && !p.swimming, "rides, still dry");
        }
        rx.try_iter().for_each(drop);
        (app, rx)
    }

    /// What a ride sent while the path rode, by frame and kind.
    fn riding_sends(ride: &PathRide) -> Vec<(usize, PathSent)> {
        let (done, _) = ride.done.expect("the path ends");
        ride.sent
            .iter()
            .filter(|s| s.1 || s.0 < done)
            .map(|s| (s.0, s.2.what))
            .collect()
    }

    /// A full-speed turner's turn start that waits as the swim's start goes out on a live path is
    /// dropped unsent: the deferred starts behind the message (`0x741557` -> `0x721c20` ->
    /// `0x71f0c0`) are refused by the send's path gate (`0x71ef20` at `0x71ef4b`; turn and pitch
    /// are not on `0x9904e0`), and their slots are cleared all the same (`0x721c55`, `0x721c8c`).
    /// The start is stored two frames (33 ms) ahead of the swim's, inside its 100 ms wait, so the
    /// tick's own drop (`0x721b90`) has not come to it.
    #[test]
    fn a_waiting_turn_start_is_dropped_unsent_behind_the_swim_start_on_a_path() {
        use benilla_session::net::MoveKind;
        // The same ride with nothing waiting: the frame of its swim start.
        let at = {
            let (mut app, rx) = turner_on_a_path_into_the_lake();
            let ride = ride_path(&mut app, &rx, 120, |_, _| {});
            ride.swim.expect("the start goes out").at
        };
        assert!(at >= 2, "the swim starts a few frames into the path: {at}");
        let (mut app, rx) = turner_on_a_path_into_the_lake();
        let mut stored = None;
        let mut waits = Vec::new();
        let ride = ride_path_with(
            &mut app,
            &rx,
            120,
            |i, now_ms, p| {
                if i + 1 == at {
                    p.deferred_turn =
                        movement_net::DeferredStart::waiting(MoveKind::StartTurnLeft, now_ms);
                    stored = Some(now_ms);
                }
            },
            |i, p| waits.push((i, p.deferred_turn.waits())),
        );
        let swim = ride.swim.as_ref().expect("the start goes out");
        assert_eq!(swim.at, at, "in the same frame");
        let stored = stored.expect("the start was stored");
        assert!(
            swim.now_ms.wrapping_sub(stored) <= 100,
            "inside its wait at the swim frame: {} ms",
            swim.now_ms.wrapping_sub(stored)
        );
        assert_eq!(
            riding_sends(&ride),
            [(at, PathSent::StartSwim)],
            "the swim's start alone, no turn start behind it"
        );
        assert!(
            waits
                .iter()
                .filter(|&&(i, _)| i + 1 >= at)
                .all(|&(i, w)| (w == Some(MoveKind::StartTurnLeft)) == (i < at)),
            "the turn start waits up to the swim's message and is gone from it: {waits:?}"
        );
    }

    /// A full-speed turner's turn start that waits on a live path is dropped unsent once its
    /// 100 ms wait is past, in the first frame past it: 12340's per-frame tick runs the wait under
    /// the path too (`0x6f14fd` -> `0x721b90`, `> 0x64` at `0x721bac`), and its send's path gate
    /// refuses the start (`0x71ef4b`) while its slot is cleared all the same (`0x721bcb`). The send
    /// stamps the facing before its gate (`0x71f0ee`), so the reported facing is the block's. The
    /// start never goes out, on the path or after it.
    #[test]
    fn a_waiting_turn_start_past_its_wait_is_dropped_unsent_on_a_path() {
        use benilla_session::net::MoveKind;
        let (mut app, rx) = turner_on_a_path_into_the_lake();
        // The clock ahead of each frame, which is the one the frame before it ran on.
        let mut clocks = Vec::new();
        // After each frame: the start waiting, and whether the reported facing is the block's.
        let mut seen = Vec::new();
        let ride = ride_path_with(
            &mut app,
            &rx,
            120,
            |i, now_ms, p| {
                clocks.push(now_ms);
                if i == 0 {
                    p.deferred_turn =
                        movement_net::DeferredStart::waiting(MoveKind::StartTurnLeft, now_ms);
                    p.reported_angles = Default::default();
                }
            },
            |_, p| {
                let facing = p.driven.block.facing.rem_euclid(std::f32::consts::TAU);
                seen.push((
                    p.deferred_turn.waits(),
                    p.reported_angles.within_step(facing, 0.0, false),
                ));
            },
        );
        let swim = ride.swim.as_ref().expect("the start goes out");
        let gone = seen
            .iter()
            .position(|&(w, _)| w.is_none())
            .expect("the start is dropped");
        assert!(
            gone > 0 && gone < swim.at,
            "on the path, before the swim's message: {gone} {}",
            swim.at
        );
        // How long the start had waited in frame `i`, by the clock that frame ran on.
        let waited = |i: usize| clocks[i + 1].wrapping_sub(clocks[0]);
        assert!(
            waited(gone) > 100 && waited(gone - 1) <= 100,
            "in the first frame past 100 ms: frame {gone}, {} ms, {seen:?}",
            waited(gone)
        );
        assert!(
            seen[..gone]
                .iter()
                .all(|&(w, stamped)| w == Some(MoveKind::StartTurnLeft) && !stamped),
            "it waits, nothing stamped, up to then: {seen:?}"
        );
        assert!(
            seen[gone].1,
            "the facing stamped from the block as it drops: {seen:?}"
        );
        assert_eq!(
            riding_sends(&ride),
            [(swim.at, PathSent::StartSwim)],
            "no turn start on the path"
        );
        assert_eq!(
            app.world().resource::<Player>().deferred_turn.waits(),
            None,
            "nor one waiting after it"
        );
    }

    /// A vehicle seat's path on our body, which the legacy walk moves, still ends each update with
    /// the swim decision and the tick: 12340 holds it on the block as any path, and its walk skips
    /// only a game object transport's passenger (`0x6f1421`, `0x711b1a`). A body still swimming
    /// on it (a seat taken without a transport change, which would have stopped it, `0x6ec717`)
    /// may not swim with a transport (`0x730d75`-`0x730d89`), so the stop applies at once
    /// (`0x730ea0`-`0x730ead`) and `MSG_MOVE_STOP_SWIM` goes through the path gate, on the seat,
    /// and never a start; the bit falls with it (`0x730ec5`). A full-speed turn start waiting on
    /// it is dropped unsent past its 100 ms (`0x6f14fd` -> `0x721b90`). The stop's message carries
    /// the word the stop left the block (`0x98bff0`), with the fall it starts on a body not rooted;
    /// the walk's word stays its own.
    #[test]
    fn a_swimming_body_on_a_seat_s_path_stops_at_once_and_drops_a_waiting_start() {
        use crate::units::creature_anim::move_flags as mf;
        use benilla_session::net::MoveKind;
        let (mut app, rx) = world_with_a_lake(LAKE, 4.0, 0.0);
        no_tiles(&mut app);
        frames(&mut app, 3);
        {
            let p = app.world().resource::<Player>();
            assert!(p.swimming && p.swim_status, "swims to begin with");
        }
        rx.try_iter().for_each(drop);
        ride_world(&mut app);
        let at = benilla_assets::coords::bevy_to_wow(app.world().resource::<Player>().pos);
        let body = {
            let world = app.world_mut();
            let mut q = world.query_filtered::<Entity, With<Embodied>>();
            q.single(world).expect("our body")
        };
        app.world_mut().entity_mut(body).insert(crate::net::Spline {
            deck: None,
            arc: None,
            facing_fixed: false,
            fall_from: None,
            points: vec![at, [at[0] + 1.0, at[1], at[2]]],
            start: std::time::Instant::now(),
            duration: std::time::Duration::from_secs(60),
            id: 7,
            grounded: true,
            catmull_rom: false,
            end_facing: benilla_protocol::MonsterMoveFacing::None,
            cycle: None,
            backward: false,
        });
        {
            let mut p = app.world_mut().resource_mut::<Player>();
            p.seat = Some(crate::player::SeatHold {
                pose: benilla_protocol::TransportPose {
                    guid: 0xF150_0000_0000_0001,
                    pos: benilla_protocol::wire::Vector3d {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    },
                    orientation: 0.0,
                    seat: 0,
                    time: Default::default(),
                },
                yaw: 0.0,
                fixed: false,
            });
            p.modes.flags2 = 0x8;
        }
        let mut sent = Vec::new();
        let mut waits = Vec::new();
        let mut stored = 0;
        for i in 0..13 {
            if i == 1 {
                // Behind the stop, which drops any start then waiting (`0x741557` -> `0x721c20`).
                stored = crate::runtime::async_clock::now(app.world());
                app.world_mut().resource_mut::<Player>().deferred_turn =
                    movement_net::DeferredStart::waiting(MoveKind::StartTurnLeft, stored);
            }
            frames(&mut app, 1);
            let now_ms = crate::runtime::async_clock::now(app.world());
            sent.extend(path_sent(&rx).into_iter().map(|m| (i, m)));
            let p = app.world().resource::<Player>();
            assert!(
                p.server_riding && p.driven.path.is_none(),
                "rides the legacy walk"
            );
            assert_eq!(p.move_flags, mf::FORWARD, "the walk's word");
            assert!(!p.swimming && !p.swim_status, "stopped, the bit down");
            assert_eq!(
                p.driven.block.flags & benilla_movement::flags::SWIMMING,
                0,
                "the block stopped at once"
            );
            if i >= 1 {
                waits.push((now_ms.wrapping_sub(stored), p.deferred_turn.waits()));
            }
        }
        let what: Vec<_> = sent.iter().map(|(i, m)| (*i, m.what)).collect();
        assert_eq!(
            what,
            [(0, PathSent::StopSwim)],
            "one STOP_SWIM in the first frame, nothing else"
        );
        let stop = sent[0].1;
        assert!(
            !stop.flags.intersects(mf::SWIMMING) && stop.flags.intersects(mf::ON_TRANSPORT),
            "on the seat, not swimming: {:?}",
            stop.flags
        );
        // The word the stop left the block, not rooted (`0x98c02a` -> `0x988370`): the fall it
        // started from rest, with its tail.
        assert!(
            stop.flags.intersects(mf::FALLING) && stop.jump,
            "the stop's fall: {:?}",
            stop.flags
        );
        assert!(stop.time.is_some(), "at the update's time");
        assert!(
            waits
                .iter()
                .all(|&(waited, w)| (w == Some(MoveKind::StartTurnLeft)) == (waited <= 100)),
            "the turn start waits its 100 ms and is dropped unsent: {waits:?}"
        );
        assert!(
            waits.iter().any(|&(_, w)| w.is_none()),
            "dropped: {waits:?}"
        );
    }

    /// A server path that takes a swimmer up out of deep water stops the swim in its own frames,
    /// at once on the live path (`0x6eea67` -> `0x98bff0`), which starts the block's fall
    /// (`0x988370` at `0x98c02a`), and sends `MSG_MOVE_STOP_SWIM` at once (`0x6eeb09` ->
    /// `0x7413f0`, through `0x9904e0`), with the fall and its tail and no SWIMMING. The status bit
    /// reads the stopped block and falls in the same decision (`0x730ec5`). The fall then takes
    /// the body's height from the path: a falling body keeps only the move's level part
    /// (`0x762e71` -> `0x75ee00`), its height the fall's (`0x7618b0`). Here, with no ground, it
    /// sinks from where it stopped back under the start's line and starts (which ends the fall),
    /// and the path lifts the swimmer out again in the next frame: each start is stopped in the
    /// frame after it, at once on the path, and nothing else goes out while it rides.
    #[test]
    fn a_server_path_out_of_deep_water_sends_its_stop_on_the_path() {
        use crate::units::creature_anim::move_flags as mf;
        use benilla_movement::flags::FALLING;
        let (mut app, rx) = world_with_a_lake(LAKE, 4.0, 0.0);
        no_tiles(&mut app);
        frames(&mut app, 3);
        {
            let p = app.world().resource::<Player>();
            assert!(p.swimming && p.swim_status, "swims to begin with");
        }
        rx.try_iter().for_each(drop);
        drive_to(&mut app, [LAKE + 2.0, 0.0, SURFACE + 1.0], 1000);
        let mut seen = None;
        // From the stop on, while the path rides: whether the body swims, and its height.
        let mut after = Vec::new();
        let ride = ride_path(&mut app, &rx, 90, |i, p| {
            if !p.swimming && seen.is_none() {
                let falls = p.driven.block.flags & FALLING != 0;
                seen = Some((i, p.server_riding, p.swim_status, falls));
            }
            if seen.is_some() && p.server_riding {
                after.push((p.swimming, p.pos.y));
            }
        });
        let (at, riding, status, falls) = seen.expect("the swim stops");
        assert!(riding, "while the path still runs");
        assert!(!status, "the bit falls with the stop");
        assert!(falls, "the stop starts the block's fall");
        let (done, _) = ride.done.expect("the path ends");
        assert!(done > at, "the path ends after it");
        // After the path a fall back into the lake swims again, through the queued arm.
        let riding: Vec<_> = ride
            .sent
            .iter()
            .filter(|s| s.1 || s.0 < done)
            .map(|s| (s.0, s.2.what))
            .collect();
        assert_eq!(
            riding.first(),
            Some(&(at, PathSent::StopSwim)),
            "the STOP_SWIM first, in the stop's frame on the live path: {riding:?}"
        );
        assert!(
            riding.len() > 1
                && riding[1..].len() % 2 == 0
                && riding[1..].chunks(2).all(|w| {
                    w[0].1 == PathSent::StartSwim && w[1] == (w[0].0 + 1, PathSent::StopSwim)
                }),
            "the fall takes the body back in, each start stopped the next frame, nothing else: \
             {riding:?}"
        );
        assert!(
            after
                .windows(2)
                .all(|w| w[0].0 || w[1].0 || w[1].1 <= w[0].1),
            "falling, the body never rises with the path: {after:?}"
        );
        let swim = ride.swim.expect("the stop's frame");
        assert!(
            swim.msg.flags.intersects(mf::FALLING) && !swim.msg.flags.intersects(mf::SWIMMING),
            "its word falls and does not swim: {:?}",
            swim.msg.flags
        );
        assert!(swim.msg.jump, "with the fall's tail");
        assert_swim_status(&swim);
    }

    /// A swimmer's status bit stays up through the decision that stops it, since the block it
    /// read still swam, and falls at the next one, on the stopped block (`0x730eb2`-`0x730ef5`).
    /// The swimmer is still, off the movers list: the pose put on its block lists it again, as a
    /// teleport's apply does (`0x6ed08b`), and the update after that ends in the stopping decision
    /// (`0x6f0bba`).
    #[test]
    fn a_swimmer_s_status_falls_the_decision_after_its_stop() {
        let (mut app, _rx) = world_with_a_lake(LAKE, 1.65, 0.0);
        frames(&mut app, 3);
        {
            let player = app.world().resource::<Player>();
            assert!(player.swimming && player.swim_status, "swims");
            assert!(player.driven.passed_over, "still, off the list");
        }
        // Out of the water, by a pose put from outside the move.
        app.world_mut().resource_mut::<Player>().pos =
            benilla_assets::coords::wow_to_bevy([LAND, 0.0, SURFACE - 1.65]);
        frames(&mut app, 1);
        assert!(
            app.world().resource::<Player>().swimming,
            "no update ran yet to decide it"
        );
        frames(&mut app, 1);
        {
            let player = app.world().resource::<Player>();
            assert!(!player.swimming, "stopped");
            assert!(player.swim_status, "kept by the block it read");
        }
        frames(&mut app, 1);
        assert!(!app.world().resource::<Player>().swim_status, "cleared");
    }

    /// A still swimmer leaves the movers list (`0x6f0b78` -> `0x6eaf50`), and the swim decision
    /// ends only a listed body's update (`0x6f147f` -> `0x6f0bba`): a height (`+0x854`) changed
    /// under it with no event leaves it swimming until an event lists it again; that event's
    /// update ends in the decision that stops it.
    #[test]
    fn a_still_swimmer_is_decided_again_only_once_an_event_lists_it() {
        use super::super::move_queue::{MoveEvent, Queued};
        let (mut app, _rx) = world_with_a_lake(LAKE, 5.0, 0.0);
        frames(&mut app, 10);
        {
            let p = app.world().resource::<Player>();
            assert!(p.swimming, "it swims");
            assert!(
                p.driven.unlisted && p.driven.passed_over,
                "still, off the list"
            );
        }
        // A model so tall that the stay line, `0.75·h − 1/36`, lies 2.47 yd over the depth.
        app.world_mut().resource_mut::<Player>().collision_height =
            crate::units::entities::CollisionHeight(10.0);
        frames(&mut app, 10);
        assert!(
            app.world().resource::<Player>().swimming,
            "no decision while off the list"
        );
        // The walk toggle's event (`0x6ecf10`) lists the body (`0x6ecf68`).
        {
            let mut player = app.world_mut().resource_mut::<Player>();
            let time = player.driven.last_ms.expect("updated");
            player.driven.queue.enqueue(Queued {
                time,
                event: MoveEvent::RunMode { run: true },
            });
        }
        frames(&mut app, 1);
        {
            let p = app.world().resource::<Player>();
            assert!(
                p.swimming,
                "its update ran in this frame; the decision ends it"
            );
            assert!(!p.driven.passed_over, "walked");
        }
        frames(&mut app, 1);
        assert!(
            !app.world().resource::<Player>().swimming,
            "the decision at that update's end stops it"
        );
    }

    /// The realm's time sync request is queued on our player's movement as an event (`0x6dc010`
    /// -> `0x6ef370`, event `0x31`), which lists the body like any other (`0x7b5020` at
    /// `0x6ef3be`). AzerothCore sends one every 10 s, so a still swimmer whose swim was changed
    /// under it is decided again at the latest by the next sync: its update ends in the decision.
    #[test]
    fn a_time_sync_lists_a_still_swimmer_for_the_decision() {
        use super::super::move_queue::{MoveEvent, Queued};
        use super::super::movement_net::OwedAck;
        let (mut app, _rx) = world_with_a_lake(LAKE, 5.0, 0.0);
        frames(&mut app, 10);
        {
            let p = app.world().resource::<Player>();
            assert!(p.swimming, "it swims");
            assert!(p.driven.passed_over, "still, off the list");
        }
        app.world_mut().resource_mut::<Player>().collision_height =
            crate::units::entities::CollisionHeight(10.0);
        frames(&mut app, 10);
        assert!(
            app.world().resource::<Player>().swimming,
            "no decision while off the list"
        );
        // What the request's handler queues on our active player (`0x6ef370` at `0x6dc059`).
        {
            let mut player = app.world_mut().resource_mut::<Player>();
            let time = player.driven.last_ms.expect("updated");
            player.driven.queue.enqueue(Queued {
                time,
                event: MoveEvent::Server(OwedAck::TimeSync {
                    counter: 3,
                    client_ms: time,
                    arrival: 0,
                }),
            });
        }
        frames(&mut app, 1);
        {
            let p = app.world().resource::<Player>();
            assert!(!p.driven.passed_over, "the sync's event listed it");
            assert!(p.driven.queue.is_empty(), "the sync was answered");
        }
        frames(&mut app, 1);
        assert!(
            !app.world().resource::<Player>().swimming,
            "the decision at that update's end stops it"
        );
    }

    /// A still body in shallow water starts no swim when its height shrinks under it, until an
    /// event lists it (`0x6f0b78`, `0x6f0bba`): the start leg is the listed body's too.
    #[test]
    fn a_still_wader_starts_to_swim_only_once_an_event_lists_it() {
        use super::super::move_queue::{MoveEvent, Queued};
        // 1.3 yd deep: under a human's 1.52 yd line, over a gnome's.
        let (mut app, _rx) = world_with_a_lake(LAKE, 1.3, 0.0);
        frames(&mut app, 10);
        {
            let p = app.world().resource::<Player>();
            assert!(!p.swimming, "it wades");
            assert!(p.driven.passed_over, "still, off the list");
        }
        app.world_mut().resource_mut::<Player>().collision_height =
            crate::units::entities::CollisionHeight(1.15);
        frames(&mut app, 10);
        assert!(
            !app.world().resource::<Player>().swimming,
            "no decision while off the list"
        );
        {
            let mut player = app.world_mut().resource_mut::<Player>();
            let time = player.driven.last_ms.expect("updated");
            player.driven.queue.enqueue(Queued {
                time,
                event: MoveEvent::RunMode { run: true },
            });
        }
        frames(&mut app, 2);
        assert!(
            app.world().resource::<Player>().swimming,
            "the decision at that update's end starts it"
        );
    }

    /// A create decides the body at once, still or not (`0x6e8397`), and lists it (`0x6f1658`):
    /// a still wader off the movers list, its height shrunk under it, swims in the frame its
    /// create arrives.
    #[test]
    fn a_create_decides_a_still_body_at_once() {
        let (mut app, _rx) = world_with_a_lake(LAKE, 1.3, 0.0);
        frames(&mut app, 10);
        assert!(
            app.world().resource::<Player>().driven.passed_over,
            "still, off the list"
        );
        app.world_mut().resource_mut::<Player>().collision_height =
            crate::units::entities::CollisionHeight(1.15);
        frames(&mut app, 2);
        assert!(
            !app.world().resource::<Player>().swimming,
            "no decision while off the list"
        );
        app.world_mut()
            .write_message(benilla_session::net::SelfCreateMover {
                flags: MoveFlags::empty(),
                transport: None,
                flags2: 0,
                pitch: 0.0,
            });
        frames(&mut app, 1);
        assert!(
            app.world().resource::<Player>().swimming,
            "the create's own decision starts it"
        );
    }

    /// A path put on a still body off the movers list lists it (`0x6eb650`, `0x6eb674`), so every
    /// update while it rides ends in the swim decision (`0x6f147f` -> `0x6f0bba`) with no event
    /// queued. A 10 ms path takes a wader from 1.3 yd down to 2 yd, past its 1.5 yd swim line:
    /// listed in each frame it rides, it starts to swim by the path's end.
    #[test]
    fn a_path_on_a_still_body_lists_it_for_the_decision_at_its_end() {
        let (mut app, _rx) = world_with_a_lake(LAKE, 1.3, 0.0);
        frames(&mut app, 10);
        {
            let p = app.world().resource::<Player>();
            assert!(!p.swimming, "it wades");
            assert!(p.driven.passed_over, "still, off the list");
        }
        drive_to(&mut app, [LAKE, 0.0, SURFACE - 2.0], 10);
        let mut seen = Vec::new();
        for _ in 0..6 {
            frames(&mut app, 1);
            let p = app.world().resource::<Player>();
            seen.push((p.server_riding, p.swimming, p.driven.passed_over));
            if !p.server_riding {
                break;
            }
        }
        let (&(riding, swimming, _), rode) = seen.split_last().expect("a frame ran");
        assert!(!riding, "the path ends: {seen:?}");
        assert!(
            !rode.is_empty() && rode.iter().all(|&(r, _, over)| r && !over),
            "while it rides, listed: {seen:?}"
        );
        assert!(
            swimming,
            "a decision while it rides or at its end starts it: {seen:?}"
        );
    }

    /// The flight status check ends a listed body's update alone, beside the swim decision
    /// (`0x6f147f` -> `0x6f0bba` -> `0x73ab20` -> `0x73a890`): a still flyer off the movers list
    /// (FLYING is not in `0xc010ff`), over ground within its clearance, does not land when its
    /// landing hold runs out, only at the end of the update that the next event lists it for.
    /// The lake's world has no ground, where the probe reads 2 yd, over the clearance: a floor is
    /// laid at the feet, so that the probe reads 1 yd.
    #[test]
    fn a_still_flyer_lands_only_once_an_event_lists_it() {
        use super::super::move_queue::{MoveEvent, Queued};
        let (mut app, _rx) = world_with_a_lake(LAND, 0.0, 0.0);
        let feet = benilla_assets::coords::wow_to_bevy([LAND, 0.0, SURFACE]);
        app.world_mut()
            .resource_mut::<benilla_world::terrain_stream::FacetMap>()
            .add_floor(feet, 10.0);
        frames(&mut app, 10);
        {
            let mut p = app.world_mut().resource_mut::<Player>();
            assert!(p.driven.passed_over, "still, off the list");
            p.modes.can_fly = true;
            let time = p.driven.last_ms.expect("updated");
            flight::queue_edge(&mut p, true, time);
        }
        frames(&mut app, 3);
        {
            let p = app.world().resource::<Player>();
            assert!(p.flying, "it takes off");
            assert!(p.driven.passed_over, "still, off the list again");
        }
        // Past the 2 s landing hold, on the ground: the check would land it.
        frames(&mut app, 150);
        assert!(
            app.world().resource::<Player>().flying,
            "no landing check while off the list"
        );
        {
            let mut player = app.world_mut().resource_mut::<Player>();
            let time = player.driven.last_ms.expect("updated");
            player.driven.queue.enqueue(Queued {
                time,
                event: MoveEvent::RunMode { run: true },
            });
        }
        frames(&mut app, 3);
        assert!(
            !app.world().resource::<Player>().flying,
            "the check at the end of that update lands it"
        );
    }

    /// A flyer's jump over open air takes off by itself on the first status check whose block, as
    /// the last update left it, has fallen past the apex (`0x986ea0` at `0x73aad0`): the same
    /// rising test as the swim start's, on the fall's own ms count.
    #[test]
    fn a_flyer_s_jump_takes_off_once_its_fall_time_passes_the_apex() {
        const JUMP: f32 = benilla_movement::block::JUMP_VELOCITY;
        // Dry, with nothing under it for the clearance probe to find.
        let (mut app, _rx) = world_with_a_lake(LAND, 0.0, 0.0);
        no_tiles(&mut app);
        launch(&mut app, JUMP);
        {
            let mut p = app.world_mut().resource_mut::<Player>();
            p.modes.can_fly = true;
            // The take-off stamps it with the update's time, which is never negative.
            p.flight_since = -1.0;
        }
        let mut read = Vec::new();
        for _ in 0..60 {
            let ms = app.world().resource::<Player>().driven.block.fall_time_ms;
            frames(&mut app, 1);
            read.push(ms);
            if app.world().resource::<Player>().flight_since != -1.0 {
                break;
            }
        }
        assert_ne!(
            app.world().resource::<Player>().flight_since,
            -1.0,
            "it takes off: {read:?}"
        );
        let (&start, before) = read.split_last().unwrap();
        assert!(start >= 413, "not before the apex: {read:?}");
        assert!(before.iter().all(|&ms| ms <= 412), "nor after it: {read:?}");
    }

    /// The take-off's rising test is the ms count against `v·−1/g` (`0x986ea0` at `0x73aad0`), not
    /// the sign of the speed the fall has reached. At `−8.8932` (`0xc10e4a8c`) they part at 461 ms:
    /// `0.461 < 0.46100003`, still rising, while `v + 0.461·g` is already `+3.1e-8`, no longer
    /// upward. So the flyer doesn't take off on a decision that reads 461 ms, only on a later one.
    #[test]
    fn a_flyer_still_rising_by_its_fall_time_waits_though_its_speed_is_spent() {
        const SPEED: f32 = f32::from_bits(0xc10e_4a8c);
        let (mut app, _rx) = world_with_a_lake(LAND, 0.0, 0.0);
        no_tiles(&mut app);
        launch(&mut app, SPEED);
        {
            // As the update that left the fall at 461 ms leaves the player (`control_after`).
            let now = app.world().resource::<Time>().elapsed_secs();
            let mut p = app.world_mut().resource_mut::<Player>();
            p.driven.block.fall_time_ms = 461;
            p.airborne_since = Some(now - 0.461);
            p.vel_y = -(benilla_movement::fall::fall_speed(&p.driven.block) as f32);
            assert!(p.vel_y <= 0.0, "the speed is spent: {}", p.vel_y);
            assert!(
                benilla_movement::fall::rising(&p.driven.block),
                "still rising"
            );
            p.modes.can_fly = true;
            p.flight_since = -1.0;
        }
        let mut read = Vec::new();
        for _ in 0..10 {
            let ms = app.world().resource::<Player>().driven.block.fall_time_ms;
            frames(&mut app, 1);
            read.push(ms);
            if app.world().resource::<Player>().flight_since != -1.0 {
                break;
            }
        }
        assert_ne!(
            app.world().resource::<Player>().flight_since,
            -1.0,
            "it takes off: {read:?}"
        );
        let (&start, before) = read.split_last().unwrap();
        assert!(before.contains(&461), "it read 461 ms: {read:?}");
        assert!(start >= 462, "not on 461 ms: {read:?}");
    }

    /// A teleport to another depth turns no camera, down or up, on the whole way from its receipt to
    /// the seat, and the next crossing without one does (`0x741625` -> `0x605394`).
    #[test]
    fn a_dive_turns_the_camera_and_a_teleport_does_not() {
        let from = -30_f32.to_radians();
        let near = |got: f32, want: f32, what| {
            assert!((got - want).abs() < 1e-4, "{what}: {got}, not {want}");
        };
        // A swimmer at the surface, and one well under it.
        for (old, new) in [(1.65, 3.0), (3.0, 1.65)] {
            let (mut app, _rx) = world_with_a_lake(LAKE, old, from);
            near(frames(&mut app, 3).1, from, "still");
            teleport(&mut app, LAKE + 5.0, new);
            near(frames(&mut app, 3).1, from, "in the hold");
            // The place is there: the body moves again.
            let mut player = app.world_mut().resource_mut::<Player>();
            player.end_settle(true, 0.0);
            near(frames(&mut app, 60).1, from, "after the teleport");
            let mut player = app.world_mut().resource_mut::<Player>();
            near(player.pos.y, SURFACE - new, "it swims where it was put");
            player.pos.y = SURFACE - old;
            near(frames(&mut app, 60).1, -5_f32.to_radians(), "a crossing");
        }
    }
}
