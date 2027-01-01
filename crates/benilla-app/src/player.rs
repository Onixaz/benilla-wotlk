//! The avatar, the camera and their input: free-fly until the server places us, then third-person
//! control of our body, streamed to the server as the active mover. The cursor is
//! [`crate::ui_host::cursor`]'s; this module only hides it for mouselook.
//!
//! As in 1.12, right-drag turns the character, left-drag orbits the camera, both buttons run
//! forward steering like a right-drag, and the wheel zooms within `cameraDistanceMax`; the
//! auto-follow (`cameraSmoothStyle`, [`camera::FollowStyle`]) reels a left-drag orbit back in. The
//! dev chord with `F` toggles free-fly, and with `G` lands the avatar at the camera ([`land`]).
//!
//! This file holds the plugin and its ordering edges, the types the modules beside it share
//! ([`Player`], [`BodyQuery`], [`TransportQuery`], [`StandStateRequest`]) and the
//! `UNIT_FIELD_FLAGS` bits with several readers; the per-frame system is [`controller::control`].

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::window::{CursorOptions, PrimaryWindow};

use crate::units::creature_anim::{move_flags, wrap_pi, BodyTwist, MovementState};
use benilla_assets::AssetSet;
use benilla_session::net::{Embodied, NetCommands, WorldportMessage};
use benilla_world::schedule::WorldStage;

mod approach;
#[cfg(test)]
pub(crate) mod camera_characterization_tests;
pub(crate) mod camera_shake;
pub(crate) mod death;
pub(crate) mod far_sight;
mod net;
// Writes the frame onto the body we drive: pose, `MovementState`, the counter-twist gap.
mod body_pose;
pub(crate) mod camera;
mod camera_channel;
pub(crate) mod camera_dynamics;
pub(crate) mod camera_zoom;
pub(crate) mod cast_track;
mod controller;
mod world_focus;
// The remembered camera pose, inside `player/` to read the rig's `pub(super)` fields.
mod camera_saved;
mod camera_water;
// The five named camera views, inside `player/` to write the rig's `pub(super)` fields.
pub(crate) mod camera_view;
mod driven;
mod drunk;
#[cfg(test)]
pub(crate) use drunk::wobble_mover;
mod embody;
mod facet_probe;
mod flight;
mod follow;

mod gait;
mod input;
// `pub(crate)` for its `LandHere` message, which the debug panel writes.
pub(crate) mod land;
mod move_trace;
pub(crate) use move_trace::{path_json, status_json, unit_applies_on, unit_apply};
pub(crate) mod move_queue;
mod movement_net;
pub(crate) mod mover_sync;
mod posture;
// `pub(crate)`: a remote mover's dead-reckon (`crate::net::motion::remote`) steps through the same
// walk resolve, as the reference runs every mover through one controller.
pub(crate) mod mover;
mod scoped_view;
// Riding a transport: the deck carry and attach.
mod ride;
mod server_ride;
mod setup;
mod state;
mod swim;
mod vertical;
pub(crate) mod view_subject;
mod walk;
mod wire_in;

// The last writer of a self body part's render alpha: `entities::apply_unit_mat_alpha` orders
// itself before it.
pub(crate) use camera::apply_self_model_fade;
pub(crate) use camera_saved::{
    restore_from_cvars as restore_camera_from_cvars, save_to_cvars as save_camera_to_cvars,
};
use controller::control;
pub(crate) use controller::take_relative_move;

// The private camera and `state` items are re-imported for the modules beside this one, which
// name them `super::X`.
pub(crate) use camera::{
    head_height, CameraControl, CameraPivot, FlyCam, VehicleChase, VehicleFade,
};
use camera::{run_look_session, CollisionArm, LookButton};
use camera_zoom::{apply_zoom_scroll, CAM_DIST_DEFAULT};
// The area-trigger check's heartbeat ahead of `CMSG_AREATRIGGER`.
pub(crate) use driven::deck_matrix;
#[cfg(test)]
pub(crate) use driven::{idle_update, stand_at};
pub(crate) use movement_net::{heartbeat_now, transport_changed};
pub(crate) use posture::{set_stand, sit_or_stand, stand_for_cast, toggle_sheath};
pub(crate) use server_ride::{
    build_ride_at_receipt, our_body_move_at_receipt, seat_ride_at_receipt,
};
#[cfg(test)]
pub(crate) use wire_in::LocalControl;
pub(crate) use wire_in::{body_acks_before_the_return, movement_destroyed, receive_server_moves};
pub(crate) use wire_in::{
    clear_deferred_control, control_update, flush_for_move, hand_back_control_at_create,
    in_local_control, mover_activated, mover_outgoing, mover_stored, queue_fall,
    replay_deferred_control,
};
// `/follow`: chat sends the request, `crate::target` resolves the subject into the state, and
// `follow` owns the motion.
pub(crate) use follow::{FollowState, LEASH_SQ as FOLLOW_LEASH_SQ};
// Click to Move: `crate::target`'s dispatchers start it and run the verb it owes on arrival.
pub(crate) use approach::{
    can_auto_interact, sky_arm_pitch, talk_stop, Approach, ApproachVerb, AutoMove, Refused,
    Subject, RANGE_STOP_FRACTION,
};
use state::{
    MoveSpeed, PlayerRide, RUN_BACK_RATIO, STATIONARY_CHASE_GAP_SECS, STATIONARY_CHASE_RATE,
    TURN_RATE, WALK_RATIO,
};
pub(crate) use state::{
    Player, SeatHold, DEFAULT_COLLISION_HEIGHT, FEATHER_TERMINAL_VELOCITY, GRAVITY,
    MOUSELOOK_PITCH_CLAMP, SETTLE_TIMEOUT, TERMINAL_VELOCITY,
};
/// The mover's hand-off to the splash, for the splash's tests.
#[cfg(test)]
pub(crate) use swim::hand_mover_decisions_on;
/// The swim decision's depth tests against `0.75·h` and its stay line, for the creature swim
/// marker, which has no `Player`.
pub(crate) use swim::{deep_enough_to_start, deep_enough_to_stay, may_swim, SKIPS_SWIM_DECISION};
/// The splash line every dry decision runs, and the decisions handed to the splash.
pub(crate) use swim::{splash_line, Decided, DryDecision, DryDecisions, MoverDryDecisions};
/// The two lines themselves, for the creature marker's tests.
#[cfg(test)]
pub(crate) use swim::{swim_enter_depth, swim_exit_depth};
/// The camera's followed unit when not our body; [`crate::player::camera_shake`] takes its body
/// frame and two suspend gates from it, as the reference does from `[cam+0x88]`.
#[cfg(test)]
pub(crate) use view_subject::CameraPose;
pub(crate) use view_subject::{RemoteView, VehicleFocus, ViewSubject};

/// The camera subject's publish, which the vehicle camera's feed precedes.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ViewSubjectPublish;

/// `UNIT_FLAG_STUNNED`, the `UNIT_FIELD_FLAGS` bit that stops turning. The reference reads it off
/// the descriptor (`[[unit+0x110]+0xa0]`, an inverted `not/shr/and` test), which skips the turn and
/// pitch emitters and stops either in flight. The turn start and the pitch start, the only two of
/// the twelve relayed `MSG_MOVE_*` wrappers with a stun test, refuse on it, and it suppresses the
/// auto-face smoothing. No reader touches animation: its sites are in `ToggleSheath` and the
/// loot-now check.
///
/// vmangos's stun aura sets it (`SpellAuras.cpp:3523`) and roots (`SpellAuras.cpp:3542`), where a
/// root aura only roots (`SpellAuras.cpp:3772`): a rooted player can still turn, a stunned one
/// cannot.
pub(crate) const UNIT_FLAG_STUNNED: u32 = 0x0004_0000;

/// The reference's self-control test (`test eax, 0xc00004`): false while `DISABLE_MOVE` (`0x4`),
/// `CONFUSED` (`0x400000`) or `FLEEING` (`0x800000`) is set; the stun and taxi bits are not in the
/// mask. It is true for an ordinary player, so a gate on it fires in the normal case and is
/// suppressed while feared. Its readers are the movement and collision layer and `DoEmote`.
///
/// `POSSESSED` (`0x1000000`) is not handled: the reference recurses on the charmer's guid and
/// answers with the charmer's flags, which needs the charmer's descriptor.
pub(crate) fn self_controlled(unit_flags: u32) -> bool {
    /// `DISABLE_MOVE | CONFUSED | FLEEING`, the reference's literal `0xc00004`.
    const NOT_SELF_CONTROLLED: u32 = 0x0000_0004 | 0x0040_0000 | 0x0080_0000;
    unit_flags & NOT_SELF_CONTROLLED == 0
}

/// `UNIT_FLAG_IN_COMBAT`, bit 19 of `UNIT_FIELD_FLAGS` (vmangos `UnitDefines.h:564`), read by the
/// client as `shr reg,0x13; test rl,1`. The local player has no separate combat latch: its two
/// hardcoded readers and `UnitAffectingCombat("player")` read this bit.
pub(crate) const UNIT_FLAG_IN_COMBAT: u32 = 0x0008_0000;

/// `UNIT_FLAG_TAXI_FLIGHT`, bit 20 of `UNIT_FIELD_FLAGS` (vmangos `UnitDefines.h:565`), read by the
/// client as `shr reg,0x14; test rl,1` at 20 sites with no shared gate, among them the stand-state
/// setter's third guard, the idle auto-AFK gate and `UnitOnTaxi`.
pub(crate) const UNIT_FLAG_TAXI_FLIGHT: u32 = 0x0010_0000;

/// A stand-state request for [`posture`]'s one setter, the client's stand-state setter (send
/// `CMSG_STANDSTATECHANGE` and apply locally). The posture emotes (`/sit`, `/sleep`, `/kneel`,
/// `/stand`, `/lay`) send it, as `DoEmote`'s `EmoteSpecProc == 1` branch calls the setter the `X`
/// key does; the server sets no posture for a state text emote (`ChatHandler.cpp:729-733`). States
/// are `UnitStandStateType`: 0 stand, 1 sit, 3 sleep, 8 kneel.
#[derive(bevy::ecs::message::Message, Clone, Copy, Debug)]
pub(crate) struct StandStateRequest {
    pub(crate) state: u8,
}

/// `SMSG_STANDSTATE_UPDATE` for our body (the eat and drink sit, the stand on damage), applied by
/// [`posture`] through the same local setter with no refusal and no packet back.
#[derive(bevy::ecs::message::Message, Clone, Copy, Debug)]
pub(crate) struct ServerStandState {
    pub(crate) state: u8,
}

/// The body we drive: our own avatar, or a possessed creature. Everything reads its pivot, speeds,
/// scale and descriptor off the entity, so a creature needs nothing special.
pub(super) type BodyQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Transform,
        Option<&'static mut MovementState>,
        Option<&'static crate::units::creature_anim::AnimDriver>,
        Option<&'static benilla_session::net::ObjectStore>,
        Has<crate::units::creature_anim::Engaged>,
        Option<&'static benilla_session::net::UnitSpeeds>,
        Option<&'static mut BodyTwist>,
        // Both hands and the ranged slot, for the `Z` toggle's cycle (the reference reads each
        // through the weapon getter).
        Option<&'static crate::units::creature_anim::Wielded>,
        // The raw `OBJECT_FIELD_SCALE_X`, not the transform's 2 s-eased scale.
        Option<&'static benilla_session::net::NetEntity>,
        // Its move events' stamp, for the base re-pick.
        Option<&'static mut crate::net::MoveEventCue>,
    ),
    (With<Embodied>, Without<FlyCam>),
>;

/// The streamed objects a ride, the board and the deck carry ([`ride`]) resolve by guid or
/// entity; [`is_transport`] picks the ones the board and the deck list take.
pub(super) type TransportQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        &'static benilla_session::net::Guid,
        Option<&'static crate::game_world::transport::TransportHull>,
        Entity,
        &'static benilla_session::net::ObjectStore,
    ),
    (Without<Embodied>, Without<FlyCam>),
>;

/// An object the board takes (`0x74b3f0` at `0x6ec43d`): a game object whose `GAMEOBJECT_FLAGS`
/// carries `0x8` (`0x712f20`), from its create, whatever its template or arm.
pub(super) fn is_transport(store: &benilla_session::net::ObjectStore) -> bool {
    use benilla_protocol::messages::ObjectType;
    store.0.object_type() == Some(ObjectType::GameObject) && store.0.gameobject_flags() & 0x8 != 0
}

/// A game object's descriptor with `GAMEOBJECT_FLAGS` set to `flags`, for the board's tests.
#[cfg(test)]
pub(crate) fn go_store(flags: u32) -> benilla_session::net::ObjectStore {
    use benilla_protocol::field::{FIELD_GAMEOBJECT_FLAGS, FIELD_OBJECT_TYPE};
    use benilla_protocol::messages::{ObjectFields, ObjectType};
    benilla_session::net::ObjectStore(
        ObjectFields::from_pairs(&[(FIELD_OBJECT_TYPE, 0x21), (FIELD_GAMEOBJECT_FLAGS, flags)])
            .into_created(ObjectType::GameObject),
    )
}

/// The controller's ordering handle, for anything that writes the aim or the camera rig before
/// `control` reads them (`capture::probe_look`, `capture::probe_cam`).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PlayerControlSet;

/// The camera update (`0x607b00`, at `0x4fa7bc` in the world update `0x4fa5f0`): the views the
/// frame asked for, the seat, then the shake and a cinematic's pose over it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CameraSeatSet;

/// The settle hold's one release, after the stream that lands the ground under it: the world
/// entry's, a teleport's and a cinematic's hold all end here, with the teleport's deferred fall.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PostSnapRelease;

/// The player and camera: spawns the camera and avatar resources, and runs the controller.
pub(crate) struct PlayerPlugin;

impl Plugin for PlayerPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        follow::plugin(app);
        approach::plugin(app);
        camera_view::plugin(app);
        // The stream focus is published ahead of the stream stage, and the settle hold
        // released after it, in the world's update at the camera, whose area of interest is the
        // stream (`0x780860` at `0x783209`); the movement idle's snap ran before the paint.
        app.add_systems(
            Update,
            // The viewer, then the focus the area of interest streams from (`0x780860` at
            // `0x783209`), which may put the body the viewer read on the settle hold.
            (world_focus::publish_viewer, world_focus::publish_view_focus)
                .chain()
                .in_set(crate::game_loop::StreamStep::Interest)
                .before(benilla_world::schedule::WorldStage::Stream),
        )
        .add_systems(
            Update,
            world_focus::release_post_snap_hold
                .in_set(PostSnapRelease)
                .in_set(crate::game_loop::StreamStep::Interest)
                .after(benilla_world::schedule::WorldStage::Stream),
        );
        // `WOW_FACET_PROBE`: the map's facet query asked about our feet, after our move.
        if let Some(probe) = facet_probe::from_env() {
            app.insert_resource(probe).add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
                facet_probe::probe_facets
                    .after(control)
                    .in_set(benilla_session::char_select::InWorldGated),
            );
        }
        app.add_observer(camera::on_cvar);
        app.add_observer(camera_dynamics::on_cvar);
        app.init_resource::<camera::LookConfig>();
        app.init_resource::<camera::WorldClickTests>();
        app.init_resource::<camera_zoom::ZoomLimit>();
        app.init_resource::<camera_zoom::VehicleSeatZoom>();
        app.init_resource::<camera::FollowConfig>();
        app.init_resource::<camera_dynamics::CameraOptions>();
        // Far sight resolves `PLAYER_FARSIGHT` to a pose before the camera is seated: a
        // separate system, as `control` holds our `Transform` mutably and cannot read another's.
        view_subject::register(app);
        app.init_resource::<view_subject::ViewSubject>()
            .init_resource::<view_subject::FarSightClear>()
            .init_resource::<view_subject::VehicleFocus>()
            .init_resource::<scoped_view::ScopedView>()
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
                (
                    view_subject::publish_view_subject.in_set(ViewSubjectPublish),
                    // The spyglass zoom (aura 76), before `control`, which reads it to hold the
                    // rig in first person.
                    scoped_view::apply_scoped_view,
                )
                    .in_set(WorldStage::Input)
                    .before(control)
                    .in_set(benilla_session::char_select::InWorldGated),
            );
        app.add_systems(
            Startup,
            // After the config load: the camera reads `gxMultisample` once, at spawn.
            setup::setup_player
                .after(AssetSet::Open)
                .after(crate::host::cvars::CvarLoad),
        )
        // The world camera renders only in world or under the loading screen, whose covered
        // render compiles the world's pipelines before the first visible frame: benilla's switch
        // for the render that follows the frame, after the layers decided the cover.
        .add_systems(
            PostUpdate,
            setup::gate_world_camera
                .in_set(crate::game_loop::RenderStep::Layers)
                .after(crate::game_world::cinematic::FadeLayer),
        )
        // Off in capture mode, where the harness pins the camera, and in world only, so the glue
        // screens keep the cursor and send no movement.
        .add_systems(
            crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
            control
                .in_set(PlayerControlSet)
                .in_set(WorldStage::Input)
                .run_if(not(resource_exists::<crate::run_mode::CaptureMode>))
                .in_set(benilla_session::char_select::InWorldGated),
        )
        // The camera's seat, in the world update after every `OnUpdate`; off where `control` is.
        .init_resource::<controller::CameraSeat>()
        .add_systems(
            Update,
            controller::seat
                .in_set(CameraSeatSet)
                .run_if(not(resource_exists::<crate::run_mode::CaptureMode>))
                .in_set(benilla_session::char_select::InWorldGated),
        )
        // The posture queue (the `/sit` family), which `control` alone executes.
        .add_message::<StandStateRequest>()
        .add_message::<ServerStandState>()
        // Land-here, before `control`, so the frame that applies the teleport takes control back.
        .add_message::<land::LandHere>()
        .add_systems(
            crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
            land::land_here
                .in_set(WorldStage::Input)
                .before(control)
                .in_set(benilla_session::char_select::InWorldGated),
        )
        // A session end (a `/logout` or a lost session) drops `active`, re-arming the take-control
        // latch for the next login: the game's destroy drops the movement's state (`0x4065e6` in
        // `0x406510`), here off the session's end in the poll, with the handlers' data ahead of
        // the passes that raise; ungated, as the message lands while the state flips.
        .add_systems(
            Update,
            wire_in::release_on_session_end
                .in_set(crate::game_loop::NetStep::Handlers)
                .before(crate::glue::char_select::debug_logout_smoke),
        )
        // Embodiment, before every reader of the marker.
        .add_systems(
            crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
            embody::maintain_embodiment
                .in_set(WorldStage::Input)
                .before(control)
                .before(mirror_mover_collision_height),
        )
        // Before `control`, which evaluates the swim depth lines.
        .add_systems(
            crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
            mirror_mover_collision_height
                .in_set(WorldStage::Input)
                .before(control),
        )
        // The shake adds its offset after the camera is seated, so its distance falloff measures
        // the unshaken eye.
        .add_systems(
            Update,
            crate::player::camera_shake::apply_camera_shake
                .in_set(CameraSeatSet)
                .after(controller::seat)
                // Off in capture mode, where the camera is pinned.
                .run_if(not(resource_exists::<crate::run_mode::CaptureMode>)),
        )
        // The world frame's idle's display update (`0x6deb30`): with no walk on, the drunk
        // wobble's sets; with one, `/follow` and Click to Move walk instead (`0x7317a0` at
        // `0x6deb8c`), behind every 0.0 handler. The next frame's `control` reads both.
        .add_systems(
            crate::game_loop::IdleWork(crate::game_loop::IdleHandler::WorldFrame),
            (
                drunk::wobble_mover,
                follow::steer_follow,
                approach::steer_approach,
                mover_sync::sync_tracking_bits,
            )
                .chain()
                .in_set(benilla_session::char_select::InWorldGated),
        )
        // The self-avatar fade shares the `MeshTag` and material channel with the interior
        // classifier and the appear and despawn fades, and writes `Visibility` for the
        // first-person hide, so in the scene's animate it runs after the batch-alpha writers and
        // ahead of the model-visibility authority, which skips the composed product; off in
        // capture mode, like the `control` whose alpha it reads.
        .add_systems(
            PostUpdate,
            apply_self_model_fade
                .in_set(benilla_world::schedule::ModelAlphaComposeSet)
                .after(crate::spell::aura_visual::apply_aura_alpha)
                .run_if(not(resource_exists::<crate::run_mode::CaptureMode>)),
        );
        #[cfg(target_os = "macos")]
        app.insert_resource(crate::host::bindings::RelativeMoves::Polled)
            .add_systems(
                PreUpdate,
                camera::poll_macos_mouse_delta
                    .after(bevy::input::InputSystems)
                    .before(crate::glue::loading_screen::CoverInput)
                    .run_if(resource_equals(
                        crate::host::bindings::RelativeMoves::Polled,
                    ))
                    .run_if(not(resource_exists::<crate::run_mode::CaptureMode>)),
            );
    }
}

/// Mirror the driven body's [`crate::units::entities::CollisionHeight`] onto [`Player`], whose swim
/// depth lines are fractions of it; continuous, since a worldport re-streams the body and a
/// possession swaps it.
fn mirror_mover_collision_height(
    mut player: ResMut<Player>,
    mover: Query<&crate::units::entities::CollisionHeight, With<Embodied>>,
) {
    if let Ok(&h) = mover.single() {
        if player.collision_height != h {
            player.collision_height = h;
        }
    }
}
