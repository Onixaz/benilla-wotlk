//! The per-frame player controller, [`control`]: this frame's input to the avatar's pose, its
//! animation state and the packets owed the server. The phases live in sibling modules; their order
//! here is the reference's frame order and is load-bearing (the swim latch before the mover, the
//! posture commit before the pose, the ack after the launch).

use super::*;
use crate::creature_anim::move_flags::MoveFlags;

/// The second word's `FULL_SPEED_PITCHING`, under which the vertical keys pitch (`0x5fad24`).
const FULL_SPEED_PITCHING: u16 = 0x10;
/// The spline flag under which the time-skipped send still goes (`0x717da9`).
const SPLINE_TIME_SKIP: u32 = 0x400;
/// The block's internal hold (`+0x44` `0x200`), under which the executor drops movement events
/// (`0x6ef927`).
const BLOCK_HOLD: u32 = 0x200;

/// Free-flies until the server places us, then drives the avatar and streams its movement as the
/// mover; the dev chord with `F` toggles free fly.
pub(super) fn control(world: &mut World) {
    crate::script_calls::raising_step(world, control_body);
}

/// [`control`]'s body: what it raises fires as the step returns.
#[allow(clippy::type_complexity)]
fn control_body(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    // Tupled parameters keep this system under Bevy's limit of 16.
    mut pointer: (
        Res<AccumulatedMouseMotion>,
        Res<camera::LookConfig>,
        ResMut<camera_zoom::ZoomLimit>,
        Res<camera::FollowConfig>,
        Res<camera_dynamics::CameraOptions>,
        // Only `nearclip` is read here, for the self-avatar fade.
        Res<benilla_world::view::ViewDistance>,
        Res<camera_zoom::VehicleSeatZoom>,
        // The mount model's still-jump flag; absent without game data.
        Option<Res<crate::entities::Creatures>>,
        // A driven vehicle's `Vehicle.dbc` flags, for its always-forward run (`0x74bb90`).
        Option<Res<crate::vehicle::VehicleTables>>,
        // The pitch keys, `PitchUpStart` and `PitchDownStart`'s `0x400` and `0x800`.
        Option<Res<crate::vehicle::VehicleAim>>,
        // The barber close's view restore (`0x52ea2f`).
        ResMut<crate::player::camera_view::CameraViews>,
    ),
    mut net: (
        Res<NetCommands>,
        MessageReader<TeleportMessage>,
        MessageReader<WorldportMessage>,
        MessageWriter<crate::creature_anim::SheathRequest>,
        MessageReader<crate::net::SpeedChangeMessage>,
        // Root, water walk, feather fall and hover on our mover, acked with the live pose.
        MessageReader<crate::net::MoveModeMessage>,
        // The hard-landing report (the wound vocal and the dust).
        MessageWriter<crate::creature_anim::HardLanding>,
        // The mounted Space flourish plays locally at send; the net drain drops its echo.
        MessageWriter<crate::creature_anim::MountFlourish>,
        // A `MSG_MOVE_*` for our own mover: a pose the server wrote, no ack owed.
        MessageReader<crate::net::SelfMoveMessage>,
        MessageReader<StandStateRequest>,
        // Control of a unit granted or revoked: the mover claim and parting pose are ours to give.
        MessageReader<crate::net::ClientControlMessage>,
        // A knockback on our mover: latched by `wire_in`, flown below, acked after the launch.
        MessageReader<crate::net::KnockBackMessage>,
        // The loot window's move-start close.
        ResMut<crate::ui_loot::LootMoveStart>,
        // `SMSG_STANDSTATE_UPDATE`, applied locally and ungated, with nothing sent back.
        MessageReader<super::ServerStandState>,
    ),
    mut speed_ui: (
        Res<MoveSpeed>,
        Res<InspectMode>,
        Res<crate::ui_script::UiKeyboardCapture>,
        Res<crate::ui_script::PlayerUiClickConsumed>,
        // Every rebindable input reads here; raw `keys` serve only free fly and its chord.
        Res<crate::bindings::BindingsState>,
        // The far-sight subject, resolved earlier since this system holds our `Transform` mutably.
        Res<view_subject::ViewSubject>,
        // Tells a revoked body from a granted creature in the control handoff.
        Res<crate::net::SelfGuid>,
        Res<scoped_view::ScopedView>,
        // The loading cover blanks input at the source; a gesture in flight is unwound below.
        Res<crate::loading_screen::LoadingScreen>,
        // Our body's create-block mover state, forced in as the reference's create does.
        MessageReader<crate::net::SelfCreateMover>,
        // The driven body's guid, own modes and second word, for the hand-over (`wire_in`).
        Query<
            (
                &crate::net::Guid,
                Option<&crate::net::UnitMoveModes>,
                Option<&crate::vehicle::MoveFlags2>,
                Has<crate::net::SwimFlyTransition>,
                Option<&crate::vehicle::Vehicle>,
            ),
            With<Embodied>,
        >,
        // The one auto-move cell, follow or a Click to Move walk, which a knockback clears.
        ResMut<super::follow::FollowState>,
        ResMut<super::approach::Approach>,
        // The stand-state setter's barber leg.
        crate::ui_barber::BarberStand,
    ),
    mut commands: Commands,
    mut player: ResMut<Player>,
    mut rig: ResMut<CameraControl>,
    collide: benilla_world::collision::WorldCollision,
    mut cameras: Query<(&mut Transform, &mut FlyCam), With<Camera>>,
    // The body we drive, a possessed creature's included ([`BodyQuery`]).
    mut body: BodyQuery,
    window: Single<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    // A press starts a look and arms a click test, which the input pass settles at the release.
    mut click_tests: ResMut<camera::WorldClickTests>,
    // This frame's camera inputs, which the camera update [`seat`] reads in the world update.
    mut seat: ResMut<CameraSeat>,
    // The liquid query, the transports, the world's facets and the body's collision radius.
    world_q: (
        benilla_world::world_point::WorldPoint,
        TransportQuery,
        benilla_world::terrain_stream::WorldFacets,
        Query<&crate::entities::CollisionRadius, With<Embodied>>,
        // Our own body while another unit is the mover, for the acks of its own mode changes.
        Query<
            (
                &Transform,
                Option<&crate::transport::TransportRider>,
                Option<&crate::vehicle::Passenger>,
            ),
            (
                With<crate::net::SelfPlayer>,
                Without<Embodied>,
                Without<Camera>,
            ),
        >,
    ),
) {
    let (world, transports, facets) = (&world_q.0, &world_q.1, &world_q.2);
    let camera::WorldClickTests {
        left: left_click,
        right: right_click,
    } = &mut *click_tests;
    let Ok((mut cam_t, mut cam)) = cameras.single_mut() else {
        return;
    };
    let (mut window, mut cursor_opts) = window.into_inner();
    let mouse_motion = &pointer.0;
    let look_cfg = *pointer.1;
    let (zoom_bounds, zoom_floor) = (pointer.2.bounds(&pointer.6), pointer.2.barber_floor);
    let vehicle_zoom = pointer.6.ask;
    let (move_speed, inspect, ui_capture, click_consumed) =
        (&speed_ui.0, &speed_ui.1, &speed_ui.2, &speed_ui.3);
    let binds = &speed_ui.4;
    let view_subject = &speed_ui.5;
    let self_guid = speed_ui.6 .0;
    let scoped = &speed_ui.7;
    let covered = speed_ui.8.covering();
    let dt = super::mover::move_step(&time).as_secs_f32();
    // Free fly reads no keys while an EditBox is `typing` (not the per-key `consumed`, a binding's
    // concern); `binds` applied that gate when it latched, and the dev chords ignore it.
    let typing = ui_capture.typing;

    // Every press below comes from `camera::latch_world_mouse`, so one the UI ate reaches none of
    // them; the raw buttons only hold and release a gesture the world already owns. Read before
    // the look session: the not-driving path seats its camera from this word and returns early.
    let input::LookInput {
        both_buttons,
        follow_command,
    } = input::look_input(binds, &player, &rig);

    // Last frame's word, as the reference's mouse-motion handler reads it: its caller precedes the
    // mover lookup.
    let dynamics = camera_dynamics::DynamicsInput {
        options: *pointer.4,
        nearclip: pointer.5.nearclip,
        // Last frame's cached surface, the reference's own lag.
        surface_y: player.liquid_surface,
        smooth_style: pointer.3.style,
        tracking_style: pointer.3.tracking_style,
        subject: camera_dynamics::SubjectState {
            move_flags: player.move_flags,
            // The driven body's descriptor: a possessed creature's taxi state, not ours.
            taxi: body
                .single()
                .ok()
                .and_then(|(_, _, _, _, _, store, ..)| store)
                .is_some_and(|s| s.0.unit_flags() & 0x0010_0000 != 0),
            track: player.server_riding || player.auto_forward || player.auto_turning,
            fear: player.control_lost,
            facing: player.face_yaw,
            mounted: body
                .single()
                .ok()
                .and_then(|(_, _, _, _, _, store, ..)| store)
                .is_some_and(|s| s.0.unit_mount_display_id() > 0),
            // The current speed off the mover's speeds and last frame's word.
            speed: body
                .single()
                .ok()
                .and_then(|(_, _, _, _, _, _, _, speeds, ..)| speeds)
                .map_or(0.0, |s| crate::net::current_speed(&s.0, player.move_flags)),
            command: follow_command,
            scoped: scoped.active(),
        },
    };

    // A shadow copy, written back only on change: a `Mut` each frame marks `CursorOptions` changed,
    // and bevy_winit then re-applies the cursor to the OS every frame, which can stall.
    let mut opts_shadow = cursor_opts.bypass_change_detection().clone();
    // The facing before the look session, restored below when the mouse may not turn the body.
    let yaw_before_look = player.face_yaw;
    // Off the driven body's descriptor. Stunned is `UNIT_FIELD_FLAGS & 0x40000`, which skips the
    // turn and pitch emitters. Dead fails the shared precondition (health above zero), so a corpse
    // is stunned to the input tick; a ghost has health 1. The stand state gates the mouse alone:
    // the reference wants the predicted stand state at 0 (`stand_pending` is `[player+0x1d68]`).
    let (stunned, dead, stand_byte) = body
        .single()
        .ok()
        .and_then(|(.., store, _, _, _, _, _, _)| {
            store.map(|s| {
                (
                    s.0.unit_flags() & UNIT_FLAG_STUNNED != 0,
                    s.0.unit_is_dead(),
                    s.0.unit_stand_state(),
                )
            })
        })
        .unwrap_or((false, false, 0));
    let stand_state = player.stand_pending.unwrap_or(stand_byte);
    // The shared precondition, once per tick. Its far-sight conjunct, refusing an active-player
    // mover with `[mover+0x1c70] & 1`, reads the resolved subject (the reference latches only once
    // resolved) and spares a possessed mover, which sets the same field.
    let mover = state::MoverInput {
        dead,
        view_is_out: state::view_is_out(
            player.foreign_mover.is_none(),
            view_subject.remote.is_some(),
        ),
    };
    // The stun test now, for the mouse turn; its translate sibling waits for this frame's root
    // edge.
    let may_turn = mover.may_turn(stunned);
    // `may_turn` and standing; a turn key stands a seated body up instead.
    let mouse_turns_body = mover.mouse_may_turn_body(stunned, stand_state);
    // The drunk wobble, for the veer and the swim porpoise; zero when turning is refused, as the
    // reference's sits behind the stun test.
    let drunk_wobble = {
        let f = body
            .single()
            .ok()
            .and_then(|(.., store, _, _, _, _, _, _)| store.and_then(|s| s.0.player_drunk_byte()))
            .map_or(0.0, drunk::fraction);
        if !may_turn {
            0.0
        } else {
            drunk::wobble(time.elapsed().as_millis() as u32, f)
        }
    };
    // A loading cover cancels a gesture in flight: ending the look session would settle its click
    // test and click the world we just left, so the tests are dropped first.
    if covered {
        *left_click = None;
        *right_click = None;
    }
    let focused = window.focused;
    let was_looking = rig.look.is_some();
    run_look_session(
        mouse_motion,
        both_buttons,
        &mut rig,
        &mut cam,
        &mut player.face_yaw,
        &mut window,
        &mut opts_shadow,
        inspect.enabled,
        click_consumed.0,
        left_click,
        right_click,
        look_cfg,
        &dynamics,
        time.elapsed_secs(),
        focused,
    );
    // The look's end is the freelook disable with its keep flag (`0x604850`): the sticky stop keeps
    // the camera where the drag left it, any other end lets it return.
    if was_looking && rig.look.is_none() {
        rig.follow.sticky = binds.keep_smoothing();
    }
    // The mouse turns the view, but the body hand-off skips a body that is stunned, dead or seated
    // or not ours to drive (`control_lost`, `reseat`), while the camera rotate still runs. The
    // reference never writes the facing; writing and restoring is the same downstream. Standing up
    // hands the camera's yaw back at the next motion sample, a snap, as the reference's hand-off
    // commits the camera's facing rather than a delta.
    if !mouse_turns_body || player.control_lost || player.reseat {
        player.face_yaw = yaw_before_look;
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

    // A rebound zoom key steps 1.0 per press, the stock `CameraZoomIn(1.0)` (`Bindings.xml:707`).
    let zoom = binds.amount(crate::bindings::Input::CameraZoomIn)
        - binds.amount(crate::bindings::Input::CameraZoomOut);
    // A vehicle seat's zoom (`0x74c0e0`): its preferred distance within its range on the enter,
    // the distance before it on the exit.
    if let Some(z) = vehicle_zoom {
        rig.apply_vehicle_zoom(z, zoom_bounds);
    }
    apply_zoom_scroll(zoom, dt, &mut rig, zoom_bounds, zoom_floor);

    // Free fly is a dev tool on the dev chord: a bare `F` is the player's to bind.
    if crate::run_mode::dev_chord(&keys, KeyCode::KeyF) {
        player.detached = !player.detached;
    }

    // The server's movement edges and their acks. Speed changes come back unacked while we drive,
    // for the movement stream to ack with the live pose.
    let acks = wire_in::apply_server_moves(
        &time,
        &mut commands,
        &mut player,
        &mut cam,
        &net.0,
        &mut net.1,
        &mut net.2,
        &mut net.4,
        &mut net.5,
        &mut net.11,
        &mut net.8,
        &mut net.10,
        &mut speed_ui.9,
        self_guid,
        transports,
        body.single()
            .ok()
            .map(|(_, t, ..)| (t.translation, server_ride::yaw_of(t.rotation))),
        // The second word: the create block's, with the swim-to-fly bit its own grants keep.
        speed_ui.10.single().ok().map(|(g, m, m2, swim_fly, _)| {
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
            .4
            .single()
            .ok()
            .map(|(t, rider, seat)| wire_in::OwnBody {
                pos: t.translation,
                yaw: server_ride::yaw_of(t.rotation),
                // Its seat's tail, as the vehicle follow writes a seated driven body's.
                tail: rider
                    .filter(|_| seat.is_some_and(|p| p.state == crate::vehicle::SEATED))
                    .map(|r| benilla_protocol::TransportPose {
                        guid: r.transport_guid,
                        pos: benilla_protocol::wire::Vector3d {
                            x: r.local_pos[0],
                            y: r.local_pos[1],
                            z: r.local_pos[2],
                        },
                        orientation: r.local_orientation,
                        seat: r.seat,
                    }),
            }),
    );

    // A teleport ends the auto-move and closes the loot (`0x72d2d0` calls `0x72aec0(1, 0)`).
    let teleported = std::mem::take(&mut player.teleported);
    if teleported {
        let ended = speed_ui.11.stop();
        if ended {
            crate::ui_follow::announce_end(&mut commands);
        }
        if ended || speed_ui.12.active() {
            move_trace::auto_move("teleport", player.pos, player.pos);
        }
        speed_ui.12.stop();
        net.12 .0 = true;
    }

    // A pose written from outside the move (the server's, a snap) goes into the block before the
    // deck carries it; a teleport is the block's own (`0x98ba90`).
    let decks = driven::decks(transports);
    {
        let p = &mut *player;
        let transport = p.ride.as_ref().map_or(0, |r| r.guid);
        if p.driven.wrote.is_none_or(|(pos, _)| pos != p.pos) {
            p.driven.relocate(p.pos, p.face_yaw, transport, &decks);
            if teleported {
                // The teleport, then a fall from rest unless free (`0x6ed038`, `0x6ed06c`); under the
                // settle hold the fall waits for its release ([`PostSnapRelease`]), so no ack carries it.
                let b = &mut p.driven.block;
                b.teleport(b.position, b.facing);
                if !p.settling {
                    b.start_falling_unless_free();
                }
                // The teleport's mask ends flight, the climb and the pitch (`0x98bac8`, `0x98bab0`).
                p.flying = false;
                p.mover_pitch = 0.0;
                p.vertical.end();
            } else if p.airborne_since.is_none() {
                p.driven.block.stop_falling();
            }
            p.driven.wrote = Some((p.pos, p.face_yaw));
        }
    }
    // On a transport, recompose the rider from the deck's pose this frame, before input integrates.
    ride::carry(&mut player, &mut cam, transports);
    // The deck's carry is the block's own frame moving, not a write from elsewhere.
    if player.ride.is_some() {
        let carried = (player.pos, player.face_yaw);
        if let Some(w) = player.driven.wrote.as_mut() {
            *w = carried;
        }
    }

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
            // The moving body's transform is the truth; without this the camera stays behind
            // during a fear. Not while reseating, when `Player` still holds the body let go.
            if player.control_lost && !player.reseat {
                if let Ok((_, t, ..)) = body.single() {
                    let yaw = server_ride::yaw_of(t.rotation);
                    player.pos = t.translation;
                    player.face_yaw = yaw;
                    player.model_yaw = yaw;
                }
            }
            // Far sight outlives all three (Sentry Totem has no interrupt flags), and the
            // auto-follow runs through the reference's `Track` and `Fear` states.
            seat.0 = Some(SeatInput {
                dt,
                turn_delta: 0.0,
                body_pivot: body
                    .single()
                    .ok()
                    .and_then(|(_, _, _, pivot, .., net, height)| {
                        // The pivot preset follows the body's own SWIMMING, here the last streamed
                        // word, which `wire_in` merges from the server's poses.
                        body_pose::pivot_target(
                            pivot,
                            net,
                            height,
                            player
                                .move_flags()
                                .intersects(crate::creature_anim::move_flags::SWIMMING),
                        )
                    }),
                face_yaw: player.face_yaw,
                follow_command,
                subject: dynamics.subject,
                surface_y: dynamics.surface_y,
            });
            // Flush a stale run once, but never under a ride, whose FORWARD is deliberate, nor across
            // a hand-over: the flags and pose are the body let go, and the stop would carry them
            // under the new mover's guid. The take-control edge clears them.
            if !player.server_riding && !player.reseat {
                movement_net::park_mover(&net.0 .0, &mut player);
            }
            // After the park, so a fear's ack carries the stopped word.
            movement_net::ack_undriven(&net.0 .0, &mut player, &acks);
            return;
        }
        // After `apply_server_moves`, so this frame's root edge is already in `modes`.
        let may_translate = mover.may_translate(player.modes.rooted);
        // The mover's second word refuses strafes, and turns the turn keys under mouselook.
        let no_strafe = player.move_flags2() & input::NO_STRAFE != 0;
        let vehicle_flags = speed_ui.10.single().ok().and_then(|q| q.4).and_then(|v| {
            let tables = pointer.8.as_deref()?;
            Some(tables.vehicle(v.id)?.flags)
        });
        let forced_forward = input::forced_forward(
            body.single()
                .ok()
                .and_then(|q| q.5)
                .map_or(0, |s| s.0.unit_flags2()),
            vehicle_flags,
            player.swimming || player.flying,
        );
        let axes = input::move_axes(
            binds,
            &buttons,
            &mut player,
            &rig,
            both_buttons,
            may_translate,
            may_turn,
            no_strafe,
            forced_forward,
        );
        let input::MoveAxes {
            fwd: fwd_axis,
            side: side_axis,
            mouselook,
            turning,
            translating,
            turn_left,
            turn_right,
            ..
        } = axes;
        // The driven unit's own speeds: the reference's input path never reads ours for another
        // mover, so a possessed creature moves and turns at its own.
        let mover_speeds = body.single().ok().and_then(|q| q.7).map(|s| s.0);
        // Zero is the ctor state, not a rate: a unit whose create block has not landed falls back.
        let turn_rate = mover_speeds
            .map(|s| s.turn_rate)
            .filter(|r| *r > 0.0)
            .unwrap_or(TURN_RATE);
        // This frame's own turn; `seat_camera` carries the camera by it, the two turning as one.
        // The keyboard turn is a verb (`0x988df0`), which the block's plot turns (`0x987770`).
        let mut turn_delta = 0.0;
        let key_turn: i8 = if turning {
            i8::from(turn_left) - i8::from(turn_right)
        } else {
            0
        };
        // The drunk veer: while moving, the wobble adds to the facing every frame and commits
        // through the facing setter, so it streams like a turn; a held keyboard turn skips it. Both
        // yaw conventions grow leftward, and it joins `turn_delta`, so the camera follows the
        // meander.
        if drunk_wobble != 0.0 && translating && !turning {
            player.face_yaw += drunk_wobble;
            turn_delta = drunk_wobble;
            // Every facing write on a limited vehicle clamps into its range (`0x6ee3a0`).
            if let Some(limit) = rig
                .vehicle_facing
                .and_then(|r| crate::vehicle::facing::clamp(player.face_yaw, r))
            {
                let past = wrap_pi(player.face_yaw - limit);
                player.face_yaw -= past;
                turn_delta -= past;
            }
        }
        // Translation dies here, but a root leaves turning live: the reference's allow-list permits
        // the turn, pitch, run/walk and SetFacing commands. A stun, which vmangos applies with a
        // root (`SpellAuras.cpp:3502`), or death stops the turn as well.
        let moving = may_translate && (fwd_axis != 0 || side_axis != 0);
        // A keyboard turn or the veer stands a seated body; a mouse turn does not, since the facing
        // commit refuses a seated player and the turn emitter skips its stand arm while the right
        // button is held. A right-click stands you instead (`camera::PressGesture::is_click`;
        // `crate::target::click`).
        let turned = turn_delta != 0.0 || key_turn != 0;
        // `TOGGLERUN` before the speed select, which reads the bit this frame's press left: the
        // mover reads its `+0x40` word after the input phase.
        walk::update(&mut player, &body, binds);
        // The stand state and the sheath toggle, which interlock; returns the committed stand.
        let mut barber_view = crate::ui_barber::BarberViewRefs {
            views: Some(&mut pointer.10),
            rig: Some(&mut rig),
            cam: Some(&mut cam),
            zoom: Some(&mut pointer.2),
            capture: false,
        };
        let stand_now = posture::update(
            &mut player,
            &body,
            binds,
            &net.0,
            &mut net.3,
            &mut net.9,
            &mut net.13,
            &mut speed_ui.13,
            &mut barber_view,
            moving,
            turned,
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
        // `JumpOrAscendStart`'s ground arm, refused to a mover swimming or flying at the call
        // (`0x5fbfed`), whose press is the ascent alone; its predicate `0x5fa9e0` is `may_translate`
        // term for term: health, root and stand state 7. Hover's refusal is the movement handler's
        // (`0x9883f0`), which keeps the mounted flourish reachable while hovering. Under `CAN_FLY`
        // the press takes flight instead, airborne or not (`0x5fc070`).
        let was_swimming = player.swimming;
        let was_afloat = was_swimming || player.flying;
        let jump_press = binds.fired(crate::bindings::Input::Jump) && may_translate && !was_afloat;
        let fly_press = jump_press && player.modes.can_fly;
        let mut want_jump = jump_press && !fly_press;
        let (ascend, descend) = (
            binds.pressed(crate::bindings::Input::Ascend),
            binds.pressed(crate::bindings::Input::Descend),
        );
        // A held bit's change resyncs the vertical channel (`0x5fbbc0`) against the flags the
        // mover had at the call; under `FULL_SPEED_PITCHING` its keys pitch instead (`0x5fad24`).
        let full_speed_pitching = player.move_flags2() & FULL_SPEED_PITCHING != 0;
        let pitching = {
            let f = player.driven.block.flags;
            (
                f & benilla_movement::flags::PITCH_UP != 0,
                f & benilla_movement::flags::PITCH_DOWN != 0,
            )
        };
        let mut pitch_cmd = None;
        if binds.control_changed() {
            if full_speed_pitching {
                pitch_cmd = player.vertical.resync_full_speed(
                    ascend,
                    descend,
                    was_afloat,
                    may_translate,
                    pitching,
                );
            } else {
                player
                    .vertical
                    .resync(ascend, descend, was_afloat, may_translate, no_strafe);
            }
        }
        // The pitch keys resync with the rest of the word (`0x5fc904`): the pitch step for a mover
        // that may turn and swims, flies or always pitches, else a latched pitch stops
        // (`0x5fbd3e`). A vehicle takes them in its aim ([`crate::vehicle::VehicleAim`]).
        let pitch_keys = pointer.9.as_deref().map_or([false; 2], |a| a.keys);
        let always_pitches =
            player.move_flags2() & benilla_protocol::messages::FLAG2_ALWAYS_ALLOW_PITCHING != 0;
        let key_resync = |player: &mut Player, afloat: bool| {
            // A record with `0x40` pitches to its own limits (`0x6f1310`); any other, the block.
            if vehicle_flags.is_some_and(|f| f & 0x40 != 0) {
                None
            } else if !may_turn {
                player.key_pitch.halt(pitch_keys, afloat)
            } else if afloat || always_pitches {
                player.key_pitch.step(pitch_keys, mouselook)
            } else {
                player.key_pitch.note(pitch_keys);
                None
            }
        };
        if binds.control_changed() || player.key_pitch.changed(pitch_keys) {
            pitch_cmd = key_resync(&mut player, was_afloat).or(pitch_cmd);
        }

        // The flight status check, run beside the swim decision and ahead of it (`0x73ab20`); a
        // press is the same take-off. Each edge reports and then resyncs (`0x7413f0`).
        let now = time.elapsed_secs();
        let feet = player.pos;
        // The auto-move's take-off for a steep goal is the same edge (`0x731e0f`).
        let auto_take_off = std::mem::take(&mut player.auto_take_off);
        let edge = if fly_press || auto_take_off {
            Some(flight::Edge::TakeOff)
        } else {
            flight::status(
                player.modes.can_fly,
                player.flying,
                player.airborne_since.is_some(),
                player.airborne_since.is_some() && player.vel_y > 0.0,
                player.flight_since,
                now,
                || flight::height_above_ground(&collide, feet),
            )
        };
        // The landing is a movement event, which the executor drops while rooted, while a root
        // waits or under the block's hold (`0x6ef924`-`0x6ef9ad`); the status check asks again
        // each frame (`0x73aa59`), so it lands the frame the root ends.
        let land_dropped = player.modes.rooted
            || player.modes.pending_root
            || player.driven.block.flags & BLOCK_HOLD != 0;
        let flew = match edge {
            Some(flight::Edge::TakeOff) => flight::take_off(&mut player, now),
            Some(flight::Edge::Land) if !land_dropped => {
                flight::land(&mut player);
                true
            }
            Some(flight::Edge::Land) | None => false,
        };
        if flew {
            player.set_fly_owed = true;
            let afloat = player.flying;
            player
                .vertical
                .resync(ascend, descend, afloat, may_translate, no_strafe);
            // The flight edge's report resyncs the pitch keys too (`0x7415ce`).
            pitch_cmd = key_resync(&mut player, afloat).or(pitch_cmd);
            move_trace::flight(player.flying, feet);
        }

        // Swim or walk, latched with hysteresis at the swim decision's boundary against flicker.
        let surface_y = swim::surface_over_feet(world, player.pos);
        // For the camera's water corridor, which reads it a frame late, as the reference's does.
        player.liquid_surface = surface_y;
        if benilla_assets::trace::enabled() {
            let claim = world.claim(benilla_world::world_point::Subject::Player);
            let wow = benilla_assets::coords::bevy_to_wow(player.pos);
            move_trace::liquid_claim(&format!("{claim:?}"), wow, surface_y);
        }
        // The mover's `UNIT_FIELD_FLAGS` for the swim gate (`0x730d6c`); a body whose fields have
        // not landed is our own, and a player always carries `0x8`.
        let unit_flags = body
            .single()
            .ok()
            .and_then(|q| q.5)
            .map_or(0x8, |s| s.0.unit_flags());
        let swimming = swim::decide(
            &mut player,
            surface_y,
            now,
            unit_flags,
            was_swimming,
            &mut commands,
        );
        if let Some(surface) = surface_y {
            move_trace::swim(player.pos.y, surface, swimming, player.collision_height.0);
        }
        // Into the water a flyer swims: the swim start clears FLYING (`0x989660`).
        if swimming {
            player.flying = false;
        }
        // A swimmer leaves through the top by a jump, which clears SWIMMING before the mover (the
        // fall start, `0x988370`), so this frame's mover, flags and wire see a jump. The swim
        // decision jumps an ascent within a third of a yard of the swim depth (`0x730e52`), reading
        // the latch it enters with; a root refuses it, as every jump (`0x9883f0`). It goes through
        // the jump-key core, which eats a mounted, still swimmer's press in deep water.
        let mount_display = body
            .single()
            .ok()
            .map_or(0, |(.., store, _, _, _, _, _, _)| {
                store.map_or(0, |s| s.0.unit_mount_display_id())
            });
        let press = vertical::jump_press(vertical::JumpInputs {
            mount_display,
            mount_jumps_when_still: pointer
                .7
                .as_ref()
                .is_some_and(|c| c.mount_jumps_when_still(mount_display)),
            can_fly: player.modes.can_fly,
            moving,
            turning,
            deep: surface_y.is_some_and(|s| s - player.pos.y > player.collision_height.0 * 0.5),
        });
        let hop = was_swimming
            && press == vertical::JumpPress::Jump
            && !player.modes.rooted
            && surface_y.is_some_and(|s| {
                player
                    .vertical
                    .surface_hop(s - player.pos.y, player.collision_height.0)
            });
        // The knockback: horizontal `(cos, sin) · xy_speed` in absolute world XY, vertical
        // `−zspeed`, since the wire's take-off speed is down-positive, as in the jump tail.
        let knockbacks = player.take_knockbacks();
        let knockback = knockbacks.last().copied();
        // A knockback opens with the movement-start teardown (`0x72d1be`-`0x72d236`): the auto-move
        // ends (AUTOFOLLOW_END for a follow) and the loot window closes as on a step,
        // `CloseLoot(1, 1, 0)`.
        if knockback.is_some() {
            if speed_ui.11.stop() {
                info!("follow: ended by a knockback");
                crate::ui_follow::announce_end(&mut commands);
            }
            speed_ui.12.stop();
            net.12 .0 = true;
        }
        let knock_launch = knockback.map(|k| {
            let (c, sn, xy) = (k.launch.cos_angle, k.launch.sin_angle, k.launch.xy_speed);
            wow_to_bevy([c * xy, sn * xy, -k.launch.zspeed])
        });

        // A knockback sets FALLING, which excludes SWIMMING; it brings its own launch, so the land
        // mover flies it, not `breach_step`.
        let breach = hop;
        let knock_breach = swimming && knock_launch.is_some();
        if breach || knock_breach {
            player.swimming = false;
        }
        let swimming = swimming && !breach && !knock_breach;
        swim::status_edge(&mut commands, was_swimming, swimming);
        // A knockback ends a flight and takes `CAN_FLY` with it (the knockback launch, `0x6e9ff0`),
        // sending no `CMSG_MOVE_SET_FLY`; the land mover flies it.
        if player.flying && knock_launch.is_some() {
            flight::land(&mut player);
            player.modes.can_fly = false;
        }
        let flying = player.flying;
        // Out of the water by depth or by a jump, or rooted, the vertical flags end with no packet
        // of their own.
        if !(swimming || flying) || player.modes.rooted {
            player.vertical.end();
        }

        // The ground press through the same core (`0x72eb80`): a still rider plays MountSpecial
        // (94) locally, then sends `CMSG_MOUNTSPECIAL_ANIM`; a jumper queues its jump (`0x6ecc20`);
        // a turn or deep water eats it. Airborne, the press falls through and the mover drops it
        // (the airborne arc stands in).
        if want_jump && !swimming && player.airborne_since.is_none() {
            match press {
                vertical::JumpPress::Jump => {}
                vertical::JumpPress::Eaten => want_jump = false,
                vertical::JumpPress::Flourish => {
                    want_jump = false;
                    if let Ok((e, ..)) = body.single() {
                        let _ = net.0 .0.send(ClientCommand::MountSpecial);
                        net.7.write(crate::creature_anim::MountFlourish { unit: e });
                    }
                }
            }
        }

        // The mover pitch (the movement block's `+0x20`), in every mode: held when unsteered and
        // set by mouse look to the aim through the pitch setter, an unconditional store clamped
        // ±89° (the ±π/2 clamp is the pitch keys'), whose write precedes its SWIMMING test. A
        // left-drag orbit steers nothing. It is written per mouse motion (event `0x400500cb`), not
        // per frame, so other writers survive a still mouse. The aim includes the pivot bias, as
        // the reference passes `[cam+0x104] + [cam+0xf4]`.
        let aim_pitch = cam.pitch + rig.smart_pivot.bias();
        if mouselook && aim_pitch != player.aim_pitch_seen {
            player.aim_pitch_seen = aim_pitch;
            if rig.vehicle_pitch.is_none() {
                player.mover_pitch = aim_pitch.clamp(-MOUSELOOK_PITCH_CLAMP, MOUSELOOK_PITCH_CLAMP);
            }
        }
        if let Some(pitch) = rig.vehicle_pitch {
            player.mover_pitch = pitch;
        }
        // The body on 12340's movement layer: this frame's verbs, then the update (`0x6f09f0`).
        let held = player.settling;
        let now_ms = time.elapsed().as_millis() as u32;
        let (radius, scale, ghost, hover_height) = {
            let r = world_q.3.single().map_or(1.0 / 3.0, |r| r.0);
            let q = body.single().ok();
            let scale = q.and_then(|q| q.10).map_or(1.0, |n| n.scale.max(1.0));
            let store = q.and_then(|q| q.5);
            let ghost = store.is_some_and(|s| s.0.player_flags() & 0x10 != 0);
            // The hover height is the descriptor's `UNIT_FIELD_HOVERHEIGHT` as is (`0x71ca3f`).
            let hover = store.map_or(0.0, |s| s.0.unit_hover_height());
            (r, scale, ghost, hover)
        };
        let knock = knockback.map(|k| {
            let l = k.launch;
            (
                benilla_movement::math::Vec2::new(l.cos_angle, l.sin_angle),
                l.xy_speed,
                l.zspeed,
            )
        });
        let p = &mut *player;
        let wrote_facing = p.driven.wrote.map_or(p.face_yaw, |(_, f)| f);
        let intent = driven::Intent {
            fwd: if may_translate && !held {
                fwd_axis.signum() as i8
            } else {
                0
            },
            side: if may_translate && !held {
                side_axis.signum() as i8
            } else {
                0
            },
            turn: if may_turn && !held { key_turn } else { 0 },
            walking: p.walking,
            facing: (p.face_yaw != wrote_facing).then_some(p.face_yaw),
            pitch: (p.mover_pitch != p.driven.block.pitch).then_some(p.mover_pitch),
            // A jump out of the water is the swimmer's own (`0x9883f0`); a knockback stops the
            // swim in its launch (`0x6e9ff0`).
            swim: swimming || breach || knock_breach,
            fly: flying,
            vertical: if may_translate && (swimming || flying) {
                p.vertical.direction() as i8
            } else {
                0
            },
            jump: !held && (want_jump || hop),
            knock: if held { None } else { knock },
            rooted: p.modes.rooted || p.modes.pending_root,
            water_walking: p.modes.water_walking,
            feather_fall: p.modes.feather_fall,
            hover: p.modes.hover,
            levitating: p.modes.levitating,
            can_fly: p.modes.can_fly,
            flags2: p.modes.flags2,
            pitch_cmd,
        };
        {
            let b = &mut p.driven.block;
            b.collision_height = p.collision_height.0;
            b.collision_radius = radius;
            b.step_height = scale;
            b.hover_height = hover_height;
            p.driven.set_speeds(&speeds);
        }
        let before = p.driven.block.flags;
        // The status ahead of a knockback's launch, which the acks the server sent before it carry.
        let pre_launch = intent.knock.map(|_| {
            use benilla_movement::flags as bf;
            let b = &p.driven.block;
            let transport = movement_net::wire_transport(p);
            movement_net::AckStatus {
                flags: movement_net::outbound_flags(
                    b.flags,
                    b.transport != 0 || p.seat_tail.is_some(),
                ),
                pose: movement_net::AckPose::of(
                    p.pos,
                    p.face_yaw,
                    if b.flags & (bf::SWIMMING | bf::FLYING) != 0
                        || p.modes.flags2 & benilla_protocol::messages::FLAG2_ALWAYS_ALLOW_PITCHING
                            != 0
                    {
                        b.pitch
                    } else {
                        0.0
                    },
                    b.fall_time_ms,
                    (b.flags & bf::FALLING != 0).then_some(benilla_protocol::JumpInfo {
                        zspeed: b.fall_velocity,
                        cos_angle: b.move_dir_2d.x,
                        sin_angle: b.move_dir_2d.y,
                        xy_speed: b.current_speed,
                    }),
                    transport,
                ),
            }
        });
        // The pitch before this frame's set, which the facing report ahead of it carries.
        let pitch_set = intent.pitch.map(|_| p.driven.block.pitch);
        let jumped = p.driven.verbs(&intent, &decks);
        let facing_set = intent.facing.is_some();
        // The status the input's commands left, which their reports carry: each runs ahead of the
        // span the update then moves (`0x6f09f0`), so a turn's start goes out unturned.
        let verb_status = {
            use benilla_movement::flags as bf;
            let b = &p.driven.block;
            let flags =
                movement_net::outbound_flags(b.flags, b.transport != 0 || p.seat_tail.is_some());
            movement_net::WireStatus {
                flags,
                pos: benilla_assets::coords::bevy_to_wow(p.pos),
                facing: p.face_yaw.rem_euclid(std::f32::consts::TAU),
                pitch: if movement_net::pitches(flags, p.modes.flags2) {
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
                transport: movement_net::wire_transport(p),
            }
        };
        let knocked = intent.knock.is_some();
        let after = p.driven.block.flags;
        // The standstill air nudge: a move started in a fall with none (`0x988a20`).
        let air_nudged = !knocked
            && before & benilla_movement::flags::FALLING != 0
            && before & 0xf == 0
            && after & 0xf != 0;
        // A verb's own send goes out before the update, as the input drain runs ahead of it, and
        // sets the heartbeat's deadline (`0x6e9b70`): a start, stop, turn, mode, medium, jump or
        // facing change.
        const SENDS: u32 = 0x02e0_113f;
        if (before ^ after) & SENDS != 0 || intent.facing.is_some() {
            p.driven.deadline = now_ms.wrapping_add(driven::HEARTBEAT_MS);
        }
        let mut asked = driven::Asked::default();
        move_trace::block("in", now_ms, &p.driven.block);
        if held {
            // The settle hold: the clock runs on and nothing moves.
            p.driven.last_ms = Some(now_ms);
        } else {
            let mover = benilla_movement::query::Mover {
                locally_controlled: true,
                active_mover: true,
                ghost,
            };
            let mut source = facets.source();
            p.driven
                .update(now_ms, &mut source, mover, &decks, &mut asked, &|_| None);
        }
        move_trace::block("out", now_ms, &p.driven.block);
        if let Some(k) = knockback {
            move_trace::knockback(knocked, k.launch);
        }

        // The block back into the body's state.
        let b = p.driven.block;
        let bf = b.flags;
        p.pos = p.driven.world_pos(&decks);
        let plotted = wrap_pi(p.driven.world_facing(&decks) - p.face_yaw);
        p.face_yaw += plotted;
        turn_delta += plotted;
        // A vehicle's key turn runs to its facing limit and stops there (`0x6f0f70`).
        if let Some(limit) = rig
            .vehicle_facing
            .and_then(|r| crate::vehicle::facing::clamp(p.face_yaw, r))
        {
            let past = wrap_pi(p.face_yaw - limit);
            p.face_yaw -= past;
            turn_delta -= past;
            let deck = p.driven.deck_facing(&decks);
            p.driven.block.set_facing(p.face_yaw, deck);
        }
        p.driven.wrote = Some((p.pos, p.face_yaw));
        p.mover_pitch = b.pitch;
        p.swimming = bf & benilla_movement::flags::SWIMMING != 0;
        p.flying = bf & benilla_movement::flags::FLYING != 0;
        p.modes.rooted = bf & benilla_movement::flags::ROOT != 0;
        p.modes.pending_root = bf & benilla_movement::flags::PENDING_ROOT != 0;
        let falling = bf & benilla_movement::flags::FALLING != 0;
        p.airborne_since = falling.then(|| now - b.fall_time_ms as f32 / 1000.0);
        p.jump_zspeed = -b.fall_velocity;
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
        let heartbeat_pose = asked.heartbeat.map(|hb| {
            let w = driven::world_of(&hb, &decks);
            let deck = decks
                .iter()
                .find(|d| d.guid == hb.transport)
                .map_or(0.0, |d| d.matrix.rows[0][1].atan2(d.matrix.rows[0][0]));
            (
                benilla_assets::coords::bevy_to_wow(w),
                (hb.facing + deck).rem_euclid(std::f32::consts::TAU),
            )
        });
        // The landing predictor runs for the unit the client controls (`0x73d3e7`).
        let hard_landing_at = asked.landing.and_then(|(drop, soft)| {
            let flags = body
                .single()
                .ok()
                .and_then(|q| q.5)
                .map_or(0, |s| s.0.player_flags());
            // A ghost reads by `PLAYER_FLAGS` `0x10`.
            let dead_or_ghost = dead || flags & 0x10 != 0;
            crate::creature_anim::lands_hard(drop, soft, dead_or_ghost)
                .then_some((drop as f32, !dead && flags & 0x4000 == 0))
        });
        let afloat = p.swimming || p.flying;
        let airborne = falling;
        let swim_pitch = if afloat { b.pitch } else { 0.0 };
        let wire_fall_time = b.fall_time_ms;
        // The block's word with the transport's bit, which the status adds from the transport
        // (`0x9871ce`); the block's own `0x200` is the internal hold. The animation reads it as is.
        let mut move_flags_now = MoveFlags::from_bits(bf & !0x200);
        if b.transport != 0 || p.seat_tail.is_some() {
            move_flags_now |= move_flags::ON_TRANSPORT;
        }
        let pose_flags = move_flags_now;
        // `0x73dab0` runs the facing chase only for a living model with a twist bone, outside
        // swimming/flying (`afloat`), a passenger's motion (states 2/5), and a fixed-facing vehicle.
        let twists = body.single().is_ok_and(|q| q.8.is_some());
        let anim_flags = gait::drive_body_heading(
            &mut player,
            pose_flags,
            dt,
            afloat,
            rig.vehicle_fixed_facing || dead || !twists,
            moving,
            airborne,
            turning || mouselook,
            turn_rate,
        );
        player.swim_body_pitch = crate::creature_anim::ease_swim_pitch(
            player.swim_body_pitch,
            move_flags_now,
            swim_pitch,
            dt,
        );
        let facing_delta = wrap_pi(player.model_yaw - player.swim_smooth_facing);
        player.swim_smooth_facing = player.model_yaw;
        player.swim_body_roll = crate::creature_anim::ease_swim_roll(
            player.swim_body_roll,
            move_flags_now,
            facing_delta,
            dt,
            // With no forward or back the pitch targets level, so off level is still easing.
            player.swim_body_pitch != 0.0,
        );
        let cam_pivot_target = body_pose::drive(
            &player,
            &mut body,
            &mut net.6,
            afloat,
            move_flags_now,
            anim_flags,
            hard_landing_at,
            stand_now,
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
            body_pivot: cam_pivot_target,
            face_yaw: player.face_yaw,
            follow_command,
            subject: dynamics.subject,
            surface_y: dynamics.surface_y,
        });

        // The cast a move start ends is the move verb's own (`0x5faa40`, in the input pass); only
        // our own character's moves close the loot window below.
        let steering_ourselves = player.foreign_mover.is_none();
        // The loot window's walk-away, the movement-start guard: forward, back, strafe, keyboard
        // turn, pitch and jump close it, mouse-look facing does not, and only for our own
        // character.
        if steering_ourselves
            && (move_flags_now
                .difference(player.move_flags)
                .intersects(move_flags::ANY_MOVE | move_flags::LEFT | move_flags::RIGHT)
                || jumped)
        {
            net.12 .0 = true;
        }

        // Stream the movement: a `MSG_MOVE_*` per axis transition, the jump and fall edges and a
        // 500 ms heartbeat. A verb's move start leaves here, not in its mover sync (`0x5fc234`,
        // #1694).
        let wire_transport = movement_net::wire_transport(&player);
        // A held frame is simulation time skipped; the mover named is the one we drive.
        let skip = movement_net::SkipClock {
            dt: time.delta_secs(),
            skipped: asked.skipped as f32 / 1000.0,
            held: player.settling,
            mover: player.foreign_mover.or(self_guid),
            refused: {
                let b = &player.driven.block;
                b.spline.is_some_and(|s| s.flags & SPLINE_TIME_SKIP == 0)
                    || b.flags & benilla_movement::flags::ON_TRANSPORT != 0
            },
        };
        // Each launched knockback takes its place among the frame's acks in wire order
        // (`0x6ed84e` drains one event at a time).
        let mut owed = acks;
        if knocked {
            owed.extend(knockbacks.iter().copied().map(movement_net::OwedAck::Knock));
            owed.sort_by_key(movement_net::OwedAck::arrival);
        }
        let wire_pitch = player.wire_pitch();
        let sent = movement_net::stream_self_movement(
            &net.0 .0,
            &mut player,
            move_flags_now,
            wire_pitch,
            movement_net::ArcEdges {
                jumped,
                // A knockback sends its ack instead of `MSG_MOVE_JUMP`.
                wire_launch: knocked,
                air_nudged,
                landed: asked.fall_land,
                fall_time: wire_fall_time,
                jump: jump_tail,
                heartbeat: heartbeat_pose,
                fall_reset: asked.fall_reset,
                change_transport: asked.transport.is_some(),
                facing_set,
                pitch_set,
                pitch_key: intent.pitch_cmd.map(vertical::PitchCmd::kind),
                verb: Some(verb_status),
            },
            now,
            &owed,
            pre_launch,
            wire_transport,
            skip,
        );
        // Every movement send sets the heartbeat's deadline (`0x6e9b70`).
        if sent {
            player.driven.deadline = now_ms.wrapping_add(driven::HEARTBEAT_MS);
        }
    } else {
        // Free fly. Park the mover first, so a detach mid-move leaves no stale flags for observers
        // to extrapolate; a no-op once stopped.
        movement_net::park_mover(&net.0 .0, &mut player);
        seat.0 = None;
        camera::fly_free(dt, &keys, typing, &mut rig, &mut cam, &mut cam_t);
    }
}

/// What the movement idle hands the camera update: its own step's clock, turn, pivot, facing,
/// input word and subject state. The camera's settings (`cameraSmoothStyle`, its options,
/// `nearclip`) and the subject's position are read at the camera update itself (`0x607b00`, at
/// `0x4fa7bc`), after the frame's layer update.
#[derive(Clone, Copy)]
pub(super) struct SeatInput {
    dt: f32,
    /// This frame's own turn, which carries the camera rigidly.
    turn_delta: f32,
    body_pivot: Option<f32>,
    face_yaw: f32,
    follow_command: u32,
    subject: camera_dynamics::SubjectState,
    surface_y: Option<f32>,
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

/// The camera update (`0x607b00`, called from the world update `0x4fa5f0` at `0x4fa7bc`): seat the
/// camera after the layer update, so a camera call an `OnUpdate` made shows in the same frame.
#[allow(clippy::too_many_arguments)]
pub(super) fn seat(
    mut pending: ResMut<CameraSeat>,
    player: Res<Player>,
    view: Res<view_subject::ViewSubject>,
    // The settings, live: a `SetCVar` this frame's press or `OnUpdate` made shows now.
    follow_cfg: Res<camera::FollowConfig>,
    options: Res<camera_dynamics::CameraOptions>,
    distance: Res<benilla_world::view::ViewDistance>,
    mut rig: ResMut<CameraControl>,
    collide: benilla_world::collision::WorldCollision,
    mut cameras: Query<(&mut Transform, &mut FlyCam), With<Camera>>,
) {
    let Some(s) = pending.0.take() else {
        return;
    };
    let Ok((mut cam_t, mut cam)) = cameras.single_mut() else {
        return;
    };
    camera::seat_on_subject(
        s.dt,
        s.turn_delta,
        player.pos,
        // The camera sweep's root: the capsule's top hemisphere centre, not the framing pivot.
        player.pos + Vec3::Y * (CAPSULE_HEIGHT - CAPSULE_RADIUS),
        s.body_pivot,
        &view,
        &mut rig,
        &mut cam,
        &mut cam_t,
        &collide,
        &camera::FollowInput {
            cfg: seat_follow_config(&follow_cfg, &view),
            face_yaw: s.face_yaw,
            command: s.follow_command,
        },
        &camera_dynamics::DynamicsInput {
            options: *options,
            smooth_style: follow_cfg.style,
            tracking_style: follow_cfg.tracking_style,
            subject: s.subject,
            nearclip: distance.nearclip,
            surface_y: s.surface_y,
        },
    );
}
