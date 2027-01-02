//! `/follow`, the auto-follow movement mode, on the auto-move's own input bit (`0x72ecf0`), so the
//! controller moves the body and nothing goes on the wire (vmangos has no follow opcode). It
//! beelines with no path, ignores the followee's speed, and does not end on arrival.
//!
//! A player's movement start cancels it on the key-down edge: the start emitters call the
//! movement-start guard, which cancels unless bit 0 of a global auto-move word is set, and only
//! follow's own emitters set it; ours is a flag, [`Player::auto_forward`], so it never reaches the
//! cancel. Our swing, a teleport, a knockback or a followee past 30 yd, dead or flying end it.
//!
//! Jump survives on the ground, as do key releases, sitting, the walk toggle, damage and casting.
//! The reference's turn-away cancel (160°-220°) runs only while drunk, gated on the drunk fraction,
//! armed as the turn converges and disarmed at random; it is not built. The start gate (who may be
//! followed) is [`crate::target::by_name`]'s.

use std::f32::consts::PI;

use bevy::prelude::*;

use benilla_session::net::{Embodied, GuidIndex, ObjectStore, UnitSpeeds};

use super::approach::{self, Approach};
use super::camera::CameraControl;
use super::state::{MoveSpeed, Player};

/// Inside this many radians of the bearing, an auto-move stops turning.
pub(super) const TURN_DEADZONE: f32 = 0.001;

/// The speed the thresholds scale, the base run speed.
pub(super) const SPEED_NORM: f32 = 7.0;

/// The stop distance, flat at any speed (`0xadaaa0`; `0x731cee` scales the ground walk alone).
const STOP_DISTANCE: f32 = 3.0;

/// The band's far edge at base speed, scaled by run or walk speed over 7 (`0x731ec2`).
const RESUME_DISTANCE: f32 = 4.5;

/// Follow's row: a follow neither starts nor lasts at 30 yd or more.
pub(crate) const LEASH_SQ: f32 = 900.0;

/// Who we follow; the reference's followee guid (`0xca11f8`), set when follow arms and cleared
/// when it ends. Every stop of an armed follow fires `AUTOFOLLOW_END` at its step
/// ([`crate::frames::follow`]).
#[derive(Resource, Default)]
pub(crate) struct FollowState {
    pub(crate) guid: Option<u64>,
    /// The band's latch: the synthesized forward input is held.
    moving: bool,
    /// The first turn's latched rate.
    turn_rate: Option<f32>,
    /// `0xca11f0`: the clock at the arm (`0x7274b4`) or the last walk (`0x731a41`).
    walked_at: u32,
    /// `WOW_FOLLOW_TRACE` bookkeeping: the last trace line's time and position.
    traced_at: f64,
    traced_pos: Option<Vec3>,
}

impl FollowState {
    /// Begin following `guid`, from a clean band, at the clock the arm read (`0x7274b4`).
    pub(crate) fn start(&mut self, guid: u64, now: u32) {
        self.guid = Some(guid);
        self.walked_at = now;
        self.moving = false;
        self.turn_rate = None;
        self.traced_at = 0.0;
        self.traced_pos = None;
    }

    /// Stop following; `true` if we were.
    pub(crate) fn stop(&mut self) -> bool {
        self.moving = false;
        self.guid.take().is_some()
    }
}

/// A stopped follow resumes at this distance or beyond, off the 3D distance.
fn resume_distance(speed: f32) -> f32 {
    RESUME_DISTANCE * (speed / SPEED_NORM).max(1.0)
}

/// Whether forward is held this tick: the stop reads `d2`, the resume the true distance `d3`.
fn should_move(was_moving: bool, d2: f32, d3: f32, speed: f32) -> bool {
    if d2.sqrt() <= STOP_DISTANCE {
        false
    } else {
        was_moving || d3 >= resume_distance(speed)
    }
}

/// `move_start` and `autorun_engaged` are key-down edges (the stop emitters and autorun's off edge
/// have no guard call); `mouse_look` is a level, re-entering the guard every frame.
fn follow_cancelled(
    move_start: bool,
    autorun_engaged: bool,
    both_engaged: bool,
    mouse_look: bool,
    lost_mover: bool,
) -> bool {
    move_start || autorun_engaged || both_engaged || mouse_look || lost_mover
}

/// Wrap an angle into `[-π, π)`.
pub(super) fn wrap_pi(a: f32) -> f32 {
    let t = std::f32::consts::TAU;
    let x = (a + PI).rem_euclid(t);
    x - PI
}

/// The `face_yaw` pointing at a horizontal Bevy-space delta, matching `control`'s forward
/// `from_rotation_y(y) * NEG_Z = (-sin y, 0, -cos y)`: `y = atan2(-dx, -dz)`.
pub(super) fn bearing_to(delta: Vec3) -> f32 {
    (-delta.x).atan2(-delta.z)
}

/// Turn toward `bearing` by at most `rate × dt`, not inside the deadzone.
pub(super) fn steer(face: f32, bearing: f32, rate: f32, dt: f32) -> f32 {
    let remaining = wrap_pi(bearing - face);
    if remaining.abs() <= TURN_DEADZONE {
        return face;
    }
    let budget = rate * dt;
    face + remaining.clamp(-budget, budget)
}

/// Everything the cancel set reads.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct FollowInput<'w, 's> {
    /// The world's mouse buttons and the turn channel, current.
    rig: Res<'w, CameraControl>,
    /// The mover's descriptor block, for the cancel terms that are state: health and stun.
    mover: Query<
        'w,
        's,
        &'static benilla_session::net::ObjectStore,
        With<benilla_session::net::Embodied>,
    >,
    /// The active player's mode word, for the far-sight term.
    mode: Option<Res<'w, crate::spell::auto_combat::CombatModeFlags>>,
    /// What the mover's vehicle refuses it.
    hold: crate::units::vehicle::MoverHold<'w, 's>,
}

impl FollowInput<'_, '_> {
    /// The cancel terms that are levels, which re-enter the guard every frame and so hold when the
    /// walk reads them after `control`.
    pub(super) fn level_cancels(&self, player: &Player) -> bool {
        follow_cancelled(
            false,
            false,
            false,
            // The turn channel's bit, current: a right click's release clears it (`0x5fa524`)
            // before its default action walks (`0x5fa68d`), so the walk it arms stands.
            self.rig.world_mouse.turn(),
            // The teardown leg, or the body handed to a server spline; the ride term is not one of
            // the reference's conjuncts, and its reference side is untraced.
            self.input_torn_down(player) || player.server_riding(),
        )
    }

    /// The input tick's teardown leg ([`super::state::MoverInput::torn_down`]), which the reference
    /// takes only with both predicates down: death, far sight, a change of seats, or a root with a
    /// stun or a seat that stops turning end a follow, a root alone does not.
    fn input_torn_down(&self, player: &Player) -> bool {
        self.mover.single().is_ok_and(|s| {
            super::state::MoverInput {
                dead: s.0.unit_is_dead(),
                // The active player's far-sight bit (`0x5fa0ad`).
                view_is_out: super::state::view_is_out(
                    player.foreign_mover.is_none(),
                    self.mode
                        .as_ref()
                        .is_some_and(|m| m.0 & crate::spell::auto_combat::MODE_FAR_SIGHT != 0),
                ),
                vehicle: self.hold.gates(player),
            }
            .torn_down(
                player.modes.rooted,
                s.0.unit_flags() & super::UNIT_FLAG_STUNNED != 0,
            )
        })
    }
}

/// Re-resolve the followee, steer, and set [`Player::auto_forward`] for the next frame's
/// `control`, in the world frame's idle (`0x4f8730` -> `0x6deb30` at `0x4f875a`, which walks at
/// `0x6deb8c` -> `0x7317a0`).
pub(super) fn steer_follow(world: &mut World) {
    let ends = crate::ui_host::script_calls::step_ran(world.run_system_cached(steer_follow_body));
    if ends == Some(true) {
        crate::frames::follow::end_follow(world);
    }
}

/// [`steer_follow`]'s body, its commands applied as it returns; whether the follow ends here
/// (`0x731963`), which nothing of the walk runs after.
fn steer_follow_body(
    mut commands: Commands,
    clock: crate::runtime::async_clock::AsyncClock,
    mut follow: ResMut<FollowState>,
    mut player: ResMut<Player>,
    approach: Res<Approach>,
    speed: Res<MoveSpeed>,
    mover: Query<&UnitSpeeds, With<Embodied>>,
    index: Res<GuidIndex>,
    targets: Query<(&Transform, Option<&ObjectStore>)>,
    input: FollowInput,
    rig: Option<Res<super::CameraControl>>,
) -> bool {
    player.auto_forward = false;
    player.auto_turning = false;
    player.auto_as_move = false;
    let Some(guid) = follow.guid else {
        return false;
    };
    // A key's move start ended it inside its call ([`super::mover_sync::resync_mover`]).
    if input.level_cancels(&player) {
        info!("follow: cancelled by the player's own movement input");
        return true;
    }
    // A followee that streams out ends the follow.
    let Some((target, store)) = index.0.get(&guid).and_then(|e| targets.get(*e).ok()) else {
        info!("follow: the followee is gone — follow ends");
        return true;
    };
    // A followee on a taxi or dead ends it (`0x731857`, `0x73185d`).
    if store.is_some_and(|s| {
        s.0.unit_flags() & super::UNIT_FLAG_TAXI_FLIGHT != 0 || s.0.unit_health() == Some(0)
    }) {
        info!("follow: the followee left on a taxi or died — follow ends");
        return true;
    }
    let delta = target.translation - player.pos;
    let d2 = approach::goal_distance_sq(delta, approach::reads_height(&player));
    // The row's leash (`0x731949`), on the distance the stop reads.
    if d2 >= LEASH_SQ {
        super::move_trace::auto_move("follow-leash", player.pos, target.translation);
        info!("follow: the followee is past 30 yd — follow ends");
        return true;
    }
    let (now, dt) = approach::walk_step(&clock, &mut follow.walked_at);
    let bearing = approach::bearing_or(player.face_yaw, delta);
    let turning = approach::steer_turn(
        &mut player,
        bearing,
        &mut follow.turn_rate,
        dt,
        rig.as_deref().and_then(|r| r.vehicle_facing),
        now,
    );
    let pitch = approach::steer_pitch(&mut player, delta, dt, now);
    if pitch.set {
        commands.queue(|world: &mut World| {
            crate::ui_host::script_calls::in_call_step(
                world,
                crate::frames::loot::close_on_move_start_now,
            )
        });
    }
    player.auto_turning = turning || pitch.pitching;
    player.auto_as_move = !approach.enabled;
    // Past the stop and not pitching, a mover that may fly takes flight for a steep goal.
    if d2.sqrt() > STOP_DISTANCE && !pitch.pitching && approach::takes_flight(&player, delta) {
        super::move_trace::auto_move("take-off", player.pos, target.translation);
        info!("follow: taking flight for a steep followee");
        // The auto-move queues the flight start at the clock it read (`0x86ae20` at `0x731a17`)
        // and stamps it (`0x6ef230` at `0x731e0f`, `0x731e15`).
        super::flight::queue_edge(&mut player, true, now);
        player.auto_forward = follow.moving;
        return false;
    }
    // Walk or run speed by the walk flag, whatever the medium (`0x731e23`).
    let band_speed =
        mover.single().map_or(
            speed.value,
            |s| {
                if player.walking {
                    s.0.walk
                } else {
                    s.0.run
                }
            },
        );
    let d3 = delta.length();
    let can_move = !player.modes.rooted && !(pitch.pitching && pitch.overshoot);
    let moving = can_move && should_move(follow.moving, d2, d3, band_speed);
    if moving != follow.moving {
        info!(
            "follow: {} at {:.1} yd (arrive {STOP_DISTANCE:.1}, resume {:.1}, speed {band_speed:.1})",
            if moving { "running" } else { "arrived" },
            d2.sqrt(),
            resume_distance(band_speed),
        );
        super::move_trace::auto_move(
            if moving { "follow-run" } else { "follow-stop" },
            player.pos,
            target.translation,
        );
    }
    // `WOW_FOLLOW_TRACE=1`: once a second, the distance left and the ground covered.
    if follow_trace_on() {
        let now = clock.frame().elapsed_secs_f64();
        if now - follow.traced_at >= 1.0 {
            // Silent until a first tick seeds the start point.
            if let Some(from) = follow.traced_pos {
                let elapsed = now - follow.traced_at;
                let moved = player.pos.distance(from);
                info!(
                    "follow-trace: {:.1} yd to go, covered {moved:.1} yd in {elapsed:.2} s \
                     ({:.1} yd/s), moving={moving}",
                    d2.sqrt(),
                    moved / elapsed as f32,
                );
            }
            follow.traced_at = now;
            follow.traced_pos = Some(player.pos);
        }
    }
    // The walk's start (`0x72ecf0` at `0x731edc`) or stop (`0x71aee0` at `0x731f06`) syncs in
    // [`super::mover_sync::sync_tracking_bits`].
    follow.moving = moving;
    player.auto_forward = moving;
    false
}

/// Whether `WOW_FOLLOW_TRACE` is set, read once.
fn follow_trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_FOLLOW_TRACE").is_some())
}

/// Register the follow state.
pub(super) fn plugin(app: &mut App) {
    app.init_resource::<FollowState>();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_band_is_three_and_four_point_five_yards_at_normal_speed() {
        assert_eq!(STOP_DISTANCE, 3.0);
        assert_eq!(resume_distance(7.0), 4.5);
    }

    /// Only the resume scales: the stop is 3 yd at any speed (`0x731cee` is the ground walk's).
    #[test]
    fn resume_scales_with_speed_but_never_below_the_base_band() {
        assert_eq!(resume_distance(14.0), 9.0);
        assert_eq!(resume_distance(3.5), 4.5);
        assert!(should_move(true, 3.001 * 3.001, 3.001, 14.0));
        assert!(
            !should_move(true, 9.0, 3.0, 14.0),
            "a flat 3 yd at speed 14"
        );
    }

    #[test]
    fn the_hysteresis_band_latches_on_both_edges() {
        assert!(should_move(true, 3.001 * 3.001, 3.001, 7.0));
        assert!(!should_move(true, 9.0, 3.0, 7.0), "arrive is inclusive");
        assert!(!should_move(false, 16.0, 4.0, 7.0));
        assert!(should_move(false, 4.5 * 4.5, 4.5, 7.0));
    }

    /// The resume reads the true distance, where the stop reads the flat one.
    #[test]
    fn the_resume_reads_the_height_the_stop_ignores() {
        let flat_sq = 3.5 * 3.5;
        let d3 = (flat_sq + 16.0_f32).sqrt();
        assert!(should_move(false, flat_sq, d3, 7.0), "5.3 yd apart in 3D");
        assert!(
            !should_move(false, flat_sq, 3.5, 7.0),
            "the same flat level"
        );
    }

    #[test]
    fn bearing_agrees_with_the_controllers_own_forward_vector() {
        for (dx, dz) in [
            (0.0, -1.0),
            (1.0, 0.0),
            (0.0, 1.0),
            (-1.0, 0.0),
            (3.0, -4.0),
        ] {
            let delta = Vec3::new(dx, 0.0, dz);
            let yaw = bearing_to(delta);
            let fwd = Quat::from_rotation_y(yaw) * Vec3::NEG_Z;
            let want = delta.normalize();
            assert!(
                (fwd.x - want.x).abs() < 1e-5 && (fwd.z - want.z).abs() < 1e-5,
                "yaw {yaw} should point at ({dx}, {dz}), got ({}, {})",
                fwd.x,
                fwd.z
            );
        }
    }

    #[test]
    fn the_turn_is_rate_limited_and_has_a_deadzone() {
        // 180°/s for a 0.1 s tick is 18° of the 90°.
        let after = steer(0.0, PI / 2.0, PI, 0.1);
        assert!((after - PI * 0.1).abs() < 1e-6, "clamped to the budget");
        assert!((steer(0.0, 0.05, PI, 1.0) - 0.05).abs() < 1e-6);
        assert_eq!(steer(1.0, 1.0 + TURN_DEADZONE / 2.0, PI, 1.0), 1.0);
    }

    #[test]
    fn steering_takes_the_short_way_round() {
        let after = steer(PI - 0.05, -PI + 0.05, PI, 1.0);
        assert!(
            wrap_pi(after - (PI - 0.05)) > 0.0,
            "should wrap forward across ±π"
        );
    }

    /// The teardown leg's far-sight term is the active player's far-sight bit (`0x5fa0ad`, through
    /// `0x5fa110`), not what the camera orbits: the bit alone ends a follow, a remote subject alone
    /// does not.
    #[test]
    fn the_follow_teardown_reads_the_far_sight_bit_not_the_view_subject() {
        use bevy::ecs::system::RunSystemOnce;
        let mut seen = Vec::new();
        for (engaged, remote) in [(false, true), (true, false)] {
            let mut w = World::new();
            w.init_resource::<CameraControl>();
            w.insert_resource(crate::spell::auto_combat::CombatModeFlags(
                u32::from(engaged) * crate::spell::auto_combat::MODE_FAR_SIGHT,
            ));
            let subject = w.spawn_empty().id();
            w.insert_resource(super::super::view_subject::ViewSubject {
                remote: remote.then_some(super::super::view_subject::RemoteView {
                    entity: subject,
                    feet: Vec3::ZERO,
                    facing: 0.0,
                }),
                ..Default::default()
            });
            w.spawn((
                benilla_session::net::Embodied,
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_HEALTH,
                    100,
                )])),
            ));
            let player = Player::default();
            seen.push(
                w.run_system_once(move |input: FollowInput| input.level_cancels(&player))
                    .unwrap(),
            );
        }
        assert_eq!(seen, [false, true]);
    }

    /// Jump and key releases survive: they reach the guard with `realStart = 0` or never reach it.
    #[test]
    fn any_movement_start_cancels_but_jump_and_releases_do_not() {
        assert!(!follow_cancelled(false, false, false, false, false));
        assert!(follow_cancelled(true, false, false, false, false));
        assert!(follow_cancelled(false, true, false, false, false));
        assert!(follow_cancelled(false, false, true, false, false));
        assert!(follow_cancelled(false, false, false, true, false));
        assert!(follow_cancelled(false, false, false, false, true));
        assert!(
            !follow_cancelled(false, false, false, false, false),
            "a jump leaves every cancel input false"
        );
    }

    /// The walk ends a follow whose followee is gone inside its own step (`0x731832`): the
    /// listener runs before any later system.
    #[test]
    fn a_lost_followee_ends_the_follow_inside_the_walk() {
        let mut rig =
            crate::frames::lua_api::calls::raise_step_tests::RaiseRig::new(&["AUTOFOLLOW_END"], "");
        rig.world().insert_resource(MoveSpeed {
            value: SPEED_NORM,
            env_override: false,
        });
        rig.world().init_resource::<CameraControl>();
        rig.world().resource_mut::<FollowState>().start(0x99, 0);
        assert_eq!(rig.frame(steer_follow), ["AUTOFOLLOW_END 1"]);
        assert!(rig.frame(steer_follow).is_empty(), "ended once");
    }
}
