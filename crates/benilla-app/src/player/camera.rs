//! The third-person camera rig: the two mouse-look modes, the collision-swept boom on the
//! framing pivot, and the self-avatar fade into first person. The zoom is [`super::camera_zoom`].

use bevy::ecs::entity::EntityHashSet;
use bevy::mesh::MeshTag;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use super::camera_channel::{Arm, SmoothChannel};
use super::camera_dynamics::{DynamicsInput, HeadBob, SmartPivot, TerrainTilt};
use super::camera_water::DiveTilt;
use super::camera_zoom::{ZoomLimit, CAM_DISTANCE_MAX_RANGE};
use crate::creature_anim::{move_flags as mf, wrap_pi};
use crate::cvars::camera_tuning::SmoothRows;
use crate::net::Embodied;
use crate::target::WorldDropClick;
use benilla_assets::materials::WowModelMaterial;
use benilla_world::interact::{WorldClick, WorldRightClick};
use benilla_world::model_fade::{
    floor_self_fade, self_model_fade_alpha, FadeMaterials, PendingAppearFade, RenderFade,
    SELF_FADE_WINDOW,
};
use benilla_world::view::NEAR_CLIP;

/// The drag test's windows (`0x5f9609`, `0x5f963e`): a click is a release within 200 ms, or within
/// 800 ms with less than [`CLICK_TRAVEL`] on each axis. The travel gates only the click; the orbit
/// engages on the down edge.
const CLICK_HOLD_CEILING: u32 = 800;
const CLICK_FREE_WINDOW: u32 = 200;
/// The drag test's travel limit per axis (`0xa1de4c`, read at `0x5f961c`), in the scaled pointer
/// pixels that [`charge_click_tests`] sums.
const CLICK_TRAVEL: f32 = 8.0;

/// An undecided primary press: the reference's world-input state, press time at `+0x14`,
/// accumulators (`+0x8`, `+0xc`) zeroed.
#[derive(Clone, Copy)]
pub(super) struct PressGesture {
    /// The press's input event time in ms (`0xb499a4`, read at `0x5fc62a`, `0x5fc6da`).
    at: u32,
    /// Summed |Δx| and |Δy| since the press, in the drag test's units ([`CLICK_TRAVEL`]).
    travel: Vec2,
    /// The UI claimed the press for a payload drop: the click settles as a [`WorldDropClick`].
    drop: bool,
}

impl PressGesture {
    pub(super) fn new(now: u32) -> Self {
        Self {
            at: now,
            travel: Vec2::ZERO,
            drop: false,
        }
    }

    /// The drag test (`0x5f9600`) at the release's input event time, negated.
    fn is_click(&self, now: u32) -> bool {
        // The gap is signed, each window's test on its difference's sign (`0x5f9609`-`0x5f9611`,
        // `0x5f963e`-`0x5f9648`): a press stamped after the release is no drag.
        let elapsed = now.wrapping_sub(self.at) as i32;
        let past = |window: u32| elapsed.wrapping_sub(window as i32) >= 0;
        !past(CLICK_HOLD_CEILING)
            && (!past(CLICK_FREE_WINDOW)
                || (self.travel.x < CLICK_TRAVEL && self.travel.y < CLICK_TRAVEL))
    }
}

/// The two primaries' undecided presses: armed by [`arm_click_in_call`] at the press, settled by
/// [`default_action_in_call`] in the release's Stop.
#[derive(Resource, Default)]
pub(crate) struct WorldClickTests {
    pub(super) left: Option<PressGesture>,
    pub(super) right: Option<PressGesture>,
}

/// `mousespeed`'s slider, MOUSE_SENSITIVITY (0.5 to 1.5 by 0.05, `UIOptionsFrame.lua:87`).
pub(crate) const MOUSE_SPEED_RANGE: std::ops::RangeInclusive<f32> = 0.5..=1.5;

/// The camera rows' change callback: the look, zoom and follow knobs.
pub(crate) fn on_cvar(
    ev: On<crate::cvars::CvarChanged>,
    mut look: ResMut<LookConfig>,
    mut zoom: ResMut<ZoomLimit>,
    mut follow: ResMut<FollowConfig>,
) {
    let v = ev.num();
    match ev.key().as_str() {
        "mouseinvertpitch" => look.invert_pitch = v != 0.0,
        "mouseinvertyaw" => look.invert_yaw = v != 0.0,
        "mousespeed" => {
            look.sensitivity = v.clamp(*MOUSE_SPEED_RANGE.start(), *MOUSE_SPEED_RANGE.end());
        }
        "camerayawmovespeed" | "camerapitchmovespeed" => {
            if !CAMERA_SPEED_RANGE.contains(&v) {
                warn!(
                    "cvar {}: value out of range ({} - {}) — ignored",
                    ev.name,
                    CAMERA_SPEED_RANGE.start(),
                    CAMERA_SPEED_RANGE.end()
                );
                return;
            }
            if ev.is("cameraYawMoveSpeed") {
                look.yaw_speed = v;
            } else {
                look.pitch_speed = v;
            }
        }
        "cameradistancemax" => {
            if !zoom.set_distance_max(v) {
                warn!(
                    "cvar {}: value out of range ({} - {}) — ignored",
                    ev.name,
                    CAM_DISTANCE_MAX_RANGE.start(),
                    CAM_DISTANCE_MAX_RANGE.end()
                );
            }
        }
        "cameradistancemaxfactor" => zoom.set_factor(v),
        "cameradistancemovespeed" => {
            if !zoom.set_move_speed(v) {
                warn!("cvar {}: value out of range — ignored", ev.name);
            }
        }
        // The stock dropdown writes 1 Smart, 4 Smarter, 2 Always, 0 Never.
        "camerasmoothstyle" => follow.style = FollowStyle::from_cvar(v),
        "camerasmoothtrackingstyle" => follow.tracking_style = FollowStyle::from_cvar(v),
        "camerayawsmoothspeed" => {
            follow.yaw_speed = v.clamp(*FOLLOW_SPEED_RANGE.start(), *FOLLOW_SPEED_RANGE.end());
        }
        "cameracustomviewsmoothing" => follow.custom_view_smoothing = ev.flag(),
        "camerasmoothpitch" => follow.smooth_pitch = ev.flag(),
        "camerasmoothyaw" => follow.smooth_yaw = ev.flag(),
        "camerapitchsmoothmin" => follow.pitch_min = v,
        "camerapitchsmoothmax" => follow.pitch_max = v,
        "camerasmoothtimemin" => follow.time_min = v,
        "camerasmoothtimemax" => follow.time_max = v,
        key => follow.rows.set(key, v),
    }
}

/// The mouse-look rate law (`0x6020b0`): `Δyaw° = cameraYawMoveSpeed × Δx / 800` (`0xa1e904`, read
/// at `0x6021a2`) and `Δpitch° = cameraPitchMoveSpeed × Δy / 600` (`0xa1e900`, read at `0x6021b5`)
/// of pointer pixels, whatever the window's size: the aspect scale of `0x480e2a` is divided out at
/// `0x602182`.
/// Deviation: the reference's pixels are the OS pointer's, after its speed and acceleration
/// (`0x86a627`); ours are raw device units, the same count at the Windows default pointer speed
/// with no acceleration.
const LOOK_YAW_PER_SPEED: f32 = std::f32::consts::PI / 180.0 / 800.0;
const LOOK_PITCH_PER_SPEED: f32 = std::f32::consts::PI / 180.0 / 600.0;

/// The reference's validator range for the `camera*MoveSpeed`/`SmoothSpeed` CVars: an out-of-range
/// value prints "Value out of range" and the old one stands.
pub(crate) const CAMERA_SPEED_RANGE: std::ops::RangeInclusive<f32> = 0.1..=360.0;

/// The mouse-look knobs. `invert_pitch` is 1.12's `mouseInvertPitch` checkbox
/// (`UIOptionsFrame.lua:4`); `sensitivity` is `mousespeed`, scaling both the rotation and the click
/// travel budget, as the reference's OS pointer speed scales the delta upstream of both.
#[derive(Resource, Clone, Copy)]
pub(crate) struct LookConfig {
    pub(crate) invert_pitch: bool,
    /// `mouseInvertYaw`: reverses the mouse-look's yaw step (`0x6021d0`, `0x6023a1`).
    pub(crate) invert_yaw: bool,
    pub(crate) sensitivity: f32,
    /// `cameraYawMoveSpeed`, the MOUSE_LOOK_SPEED slider (90 to 270 by 10).
    pub(crate) yaw_speed: f32,
    /// `cameraPitchMoveSpeed`: no slider; `UIOptionsFrame_Save` writes it as half the yaw speed
    /// (`UIOptionsFrame.lua:356`).
    pub(crate) pitch_speed: f32,
}

impl Default for LookConfig {
    fn default() -> Self {
        Self {
            invert_pitch: false,
            invert_yaw: false,
            sensitivity: 1.0,
            // The reference's defaults: 0.225° of yaw and 0.15° of pitch a pixel.
            yaw_speed: 180.0,
            pitch_speed: 90.0,
        }
    }
}

impl LookConfig {
    /// Radians of yaw per raw mouse unit.
    pub(super) fn yaw_rate(self) -> f32 {
        self.yaw_speed * LOOK_YAW_PER_SPEED * self.sensitivity
    }

    /// Radians of pitch per raw mouse unit: its own CVar and the law's divisor 600.
    pub(super) fn pitch_rate(self) -> f32 {
        self.pitch_speed * LOOK_PITCH_PER_SPEED * self.sensitivity
    }
}
/// `cameraYawSmoothSpeed`, default 180°/s: a duration divisor, as a return lasts
/// `|Δyaw| / rate × factor`. The AUTO_FOLLOW_SPEED slider, greyed under Never.
pub(crate) const FOLLOW_SPEED_DEFAULT: f32 = 180.0;
/// The 1.12 slider's own range for [`FollowConfig::yaw_speed`].
pub(crate) const FOLLOW_SPEED_RANGE: std::ops::RangeInclusive<f32> = 90.0..=270.0;
/// The reference's 0.001 already-there and same-arm epsilon.
const FOLLOW_EPS: f32 = 1.0e-3;

/// Camera Following Style, `cameraSmoothStyle`: which rows of the smoothing tables the auto-return
/// arms with. The values are the reference's row indices (`0xad1b94`); the stock dropdown writes 0,
/// 1, 2 and 4.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum FollowStyle {
    /// Nothing returns. The keyboard-turn carry is a separate mechanism (the reference's camera yaw
    /// is relative to the unit's facing) and keeps running.
    Never = 0,
    /// The yaw returns while the character is driven; the pitch stays.
    Smart = 1,
    /// Yaw and pitch return on every input edge, standing still included.
    Always = 2,
    /// As Always, slower when standing; only `/console` picks it.
    Spline = 3,
    /// Yaw and pitch return while the character is driven; the reference's default.
    #[default]
    Smarter = 4,
}

impl FollowStyle {
    /// From the CVar. The validator takes `[0, 5]` (`0x5fd8c0`); 5 is past the tables and reads as
    /// Never, anything it refuses as the default.
    pub(crate) fn from_cvar(v: f32) -> Self {
        match v as i32 {
            0 | 5 => Self::Never,
            1 => Self::Smart,
            2 => Self::Always,
            3 => Self::Spline,
            _ => Self::Smarter,
        }
    }

    /// The CVar string, the inverse of [`Self::from_cvar`], for the round-trip test.
    #[cfg(test)]
    pub(crate) fn cvar(self) -> String {
        (self as u8).to_string()
    }
}

/// The pitch and yaw rows of `cameraSmoothViewData<Style>`.
const VIEW_PITCH: usize = 1;
const VIEW_YAW: usize = 2;

impl SmoothRows {
    /// The `(delay, factor)` a channel arms with: the state's row, its delay plus the view field's,
    /// its factor times the view field's (`0x6028e6`-`0x6029ee`); factor 0 cancels.
    fn armed(&self, style: FollowStyle, state: FollowState, field: usize) -> (f32, f32) {
        let clamp = |v: f32| v.clamp(0.0, 100.0);
        let [delay, factor] = self.state[style as usize][state.row()].map(clamp);
        let [view_delay, view_factor] = self.view[style as usize][field].map(clamp);
        (delay + view_delay, factor * view_factor)
    }
}

/// The seven arming states of 1.12's auto-return classifier, highest priority first, read off the
/// camera's input command word, not the character's velocity.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FollowState {
    /// External control that is not a spline: the reference's `[cam+0x90] & 0x1000`.
    Fear,
    Turn,
    Strafe,
    Move,
    /// Externally driven movement (a taxi, a server spline): `[cam+0x90] & 0x100`.
    Track,
    /// This edge released a movement input (the reference's `stopping` argument). Its rows equal
    /// `Idle`'s at every style; the reference's matrix keeps the two apart.
    Stop,
    Idle,
}

impl FollowState {
    /// The state's row in the smoothing table (`0xad1c10`).
    fn row(self) -> usize {
        match self {
            Self::Idle => 0,
            Self::Stop => 1,
            Self::Track => 2,
            Self::Move => 3,
            Self::Strafe => 4,
            Self::Turn => 5,
            Self::Fear => 6,
        }
    }
}

/// The camera's input command word, 1.12's input-control `[input+0x4]` bit for bit.
/// PitchUp and PitchDown are not built, so their bits are never set.
pub(super) mod follow_cmd {
    /// `TurnOrAction`: right mouse, mouselook.
    pub(in crate::player) const RIGHT_MOUSE: u32 = 0x1;
    /// `CameraOrSelectOrMove`: left mouse.
    pub(in crate::player) const LEFT_MOUSE: u32 = 0x2;
    pub(in crate::player) const FORWARD: u32 = 0x10;
    pub(in crate::player) const BACKWARD: u32 = 0x20;
    pub(in crate::player) const STRAFE_LEFT: u32 = 0x40;
    pub(in crate::player) const STRAFE_RIGHT: u32 = 0x80;
    pub(in crate::player) const TURN_LEFT: u32 = 0x100;
    pub(in crate::player) const TURN_RIGHT: u32 = 0x200;
    pub(in crate::player) const AUTORUN: u32 = 0x1000;
    /// The union of bits 20, 21 and 23, which the reference folds into the camera's `Track` flag.
    pub(in crate::player) const TRACK: u32 = 0x100000;
    /// The auto-move's turn and pitch bits: `Track` to the camera, but outside the head bob's mask.
    pub(in crate::player) const TRACK_TURN: u32 = 0x0100_0000;
    /// A `/follow` with `autoInteract` off: its `Track` reads as `Move` (`0x602760`); no input bit.
    pub(in crate::player) const TRACK_AS_MOVE: u32 = 0x4000_0000;
    /// External control, the reference's `[cam+0x90] & 0x1000`: not an input-control bit, carried
    /// so one word holds every edge that arms.
    pub(in crate::player) const FEAR: u32 = 0x2000_0000;

    pub(in crate::player) const MOVE_BITS: u32 = FORWARD | BACKWARD | AUTORUN;
    pub(in crate::player) const STRAFE_BITS: u32 = STRAFE_LEFT | STRAFE_RIGHT;
    pub(in crate::player) const TURN_BITS: u32 = TURN_LEFT | TURN_RIGHT;
}

/// The auto-follow's knobs: its CVars at the reference's defaults.
#[derive(Resource, Clone, Copy, PartialEq, Debug)]
pub(crate) struct FollowConfig {
    /// `cameraSmoothStyle`.
    pub(crate) style: FollowStyle,
    /// `cameraSmoothTrackingStyle`: the style the reference uses whenever the mask contains `Track`
    /// or `Fear`, even when another state wins.
    pub(crate) tracking_style: FollowStyle,
    /// `cameraYawSmoothSpeed`, °/s.
    pub(crate) yaw_speed: f32,
    /// `cameraCustomViewSmoothing`, default 0: whether a return arms on a view saved off its
    /// default (`0x5fff50`).
    pub(crate) custom_view_smoothing: bool,
    /// `cameraSmoothPitch` and `cameraSmoothYaw`: off, no return arms on that channel (`0x5ffee5`,
    /// `0x6026c1`).
    pub(crate) smooth_pitch: bool,
    pub(crate) smooth_yaw: bool,
    /// `cameraPitchSmoothMin` and `Max`, degrees down: a pitch between them stays (`0x5fff00`).
    pub(crate) pitch_min: f32,
    pub(crate) pitch_max: f32,
    /// `cameraSmoothTimeMin` and `Max`, seconds: what a return takes at least and at most
    /// (`0x602bb5`-`0x602d80`).
    pub(crate) time_min: f32,
    pub(crate) time_max: f32,
    pub(crate) rows: SmoothRows,
}

impl FollowConfig {
    /// `secs` within the two limits; the maximum wins where they cross.
    fn time(&self, secs: f32) -> f32 {
        secs.max(self.time_min).min(self.time_max)
    }
}

impl Default for FollowConfig {
    fn default() -> Self {
        Self {
            style: FollowStyle::default(),
            tracking_style: FollowStyle::default(),
            yaw_speed: FOLLOW_SPEED_DEFAULT,
            custom_view_smoothing: false,
            smooth_pitch: true,
            smooth_yaw: true,
            pitch_min: 0.0,
            pitch_max: 30.0,
            time_min: 0.1,
            time_max: 2.0,
            rows: SmoothRows::default(),
        }
    }
}

/// What [`seat_camera`] needs for the auto-follow: the knobs, the facing, and the input word.
#[derive(Clone, Copy)]
pub(super) struct FollowInput {
    pub(super) cfg: FollowConfig,
    /// The character's facing ([`FlyCam::yaw`]'s convention); the offset is `cam.yaw − face_yaw`.
    pub(super) face_yaw: f32,
    /// This frame's [`follow_cmd`] word.
    pub(super) command: u32,
}

impl FollowInput {
    /// The winning state: the reference's priority scan, highest first.
    fn state(&self, stopping: bool) -> FollowState {
        let mf = self.command;
        let held = |bits: u32| mf & bits != 0;
        let tracked = held(follow_cmd::TRACK | follow_cmd::TRACK_TURN);
        if held(follow_cmd::FEAR) {
            FollowState::Fear
        } else if held(follow_cmd::TURN_BITS) || held(follow_cmd::RIGHT_MOUSE) {
            FollowState::Turn
        } else if held(follow_cmd::STRAFE_BITS)
            || (held(follow_cmd::RIGHT_MOUSE) && held(follow_cmd::TURN_BITS))
        {
            FollowState::Strafe
        } else if held(follow_cmd::MOVE_BITS)
            || (held(follow_cmd::RIGHT_MOUSE) && held(follow_cmd::LEFT_MOUSE))
            || (tracked && held(follow_cmd::TRACK_AS_MOVE))
        {
            FollowState::Move
        } else if tracked {
            FollowState::Track
        } else if stopping {
            FollowState::Stop
        } else {
            FollowState::Idle
        }
    }

    /// The tracking style whenever the word holds `Track` or `Fear`, even if another state wins.
    fn style(&self) -> FollowStyle {
        let tracked = self.command & (follow_cmd::TRACK | follow_cmd::TRACK_TURN) != 0
            && self.command & follow_cmd::TRACK_AS_MOVE == 0;
        if tracked || self.command & follow_cmd::FEAR != 0 {
            self.cfg.tracking_style
        } else {
            self.cfg.style
        }
    }
}

/// The armed yaw transition: the reference's descriptor `[+0x208 startMs, +0x20c dur,
/// +0x210 target, +0x214 start]`, in seconds and offset space.
#[derive(Clone, Copy, Debug)]
struct FollowArm {
    /// The offset the transition started from, radians (camera yaw minus character facing).
    from: f32,
    /// The target offset: 0, directly behind, at the defaults, since `cameraYawSmoothMin`/`Max`
    /// are both 0 and the reference substitutes the crossed bound when the offset is outside them.
    to: f32,
    /// Seconds the move takes, already within `cameraSmoothTimeMin`/`Max`.
    dur: f32,
    /// Seconds of dead time before it starts (`Track`/`Fear` under Smart: 0.4).
    delay: f32,
    elapsed: f32,
    /// The `(delay, factor)` it was armed with, the reference's re-arm memo (`[+0x218, +0x21c]`).
    armed_with: (f32, f32),
}

/// The camera's pitch as the auto-return takes it. It eases on the channel of the dive's turn, as
/// both write the reference's one pitch tween (`[cam+0x228..0x23c]`).
pub(super) struct PitchReturn<'a> {
    pub(super) turn: &'a mut DiveTilt,
    /// [`FlyCam::pitch`], up-positive.
    pub(super) pitch: &'a mut f32,
    /// `cameraPitchSmoothSpeed`, radians a second (`0x60125a`).
    pub(super) rate: f32,
    /// The followed unit swims or flies (move flags `0x2200000`, `0x5ffef7`).
    pub(super) afloat: bool,
}

impl PitchReturn<'_> {
    /// `0x5ffeb0` and `0x602ac7`-`0x602b3d`: a pitch outside the limits eases to the one it crossed,
    /// or with factor 0 stops where it is. The duration of the ease it armed, and whether that one
    /// is new.
    fn arm(&mut self, cfg: &FollowConfig, (delay, factor): (f32, f32)) -> Option<(f32, bool)> {
        if !cfg.smooth_pitch || self.afloat {
            return None;
        }
        let (low, high) = (-cfg.pitch_max.to_radians(), -cfg.pitch_min.to_radians());
        let target = if *self.pitch < low {
            low
        } else if *self.pitch > high {
            high
        } else {
            return None;
        };
        if factor == 0.0 {
            self.turn.stop();
            return None;
        }
        self.turn.ease(
            *self.pitch,
            &Arm {
                target,
                delay,
                factor,
                rate: self.rate,
                bound: None,
            },
        )
    }
}

/// The auto-follow's state: the last input word (edges arm a return) and the transition in flight.
#[derive(Default)]
pub(super) struct FollowRig {
    last_command: Option<u32>,
    arm: Option<FollowArm>,
    /// The camera's `0x20`, set by a look ended with the sticky flag: no return arms until a look
    /// ends without it (`0x5fff40`, read by `0x602760`).
    pub(super) sticky: bool,
    /// The current view is saved off its default and `cameraCustomViewSmoothing` is 0: no return
    /// arms, and one under way plays out (`0x5fff50`-`0x5fff6c`). The camera update writes it.
    pub(super) holds_view: bool,
}

impl FollowRig {
    /// Run the auto-follow for a frame; returns the camera yaw it wants, if any. As in the
    /// reference, a return is armed on an input edge from a snapshot and then plays out unattended,
    /// not a per-frame chase: holding W changes nothing. A `pitch` return arms with it; the dive
    /// channel steps that one on the later frames.
    fn advance(
        &mut self,
        input: &FollowInput,
        cam_yaw: f32,
        pitch: Option<PitchReturn>,
        dt: f32,
        look_held: bool,
    ) -> Option<f32> {
        let word = input.command;
        let previous = self.last_command.replace(word);
        // A held drag owns the camera: the yaw channel is frozen, arming is gated
        // (`!([cam+0x90] & 1)`), and entering mouse-look cancels the transition in flight, so a
        // return starts at the next edge, usually the release itself.
        if look_held {
            self.arm = None;
            return None;
        }
        // Any change of the word re-evaluates, as the reference does on every binding call.
        if let Some(p) = previous.filter(|p| *p != word) {
            // `stopping`, the reference's second argument: a movement bit went away.
            let stopping = (p & !word)
                & (follow_cmd::MOVE_BITS | follow_cmd::STRAFE_BITS | follow_cmd::TURN_BITS)
                != 0;
            self.arm(input, cam_yaw, pitch, stopping, dt);
        }
        let arm = self.arm.as_mut()?;
        arm.elapsed += dt;
        let t = arm.elapsed - arm.delay;
        if t < 0.0 {
            return None; // still inside the delay window
        }
        let s = t / arm.dur;
        let offset = if s >= 1.0 {
            let to = arm.to;
            self.arm = None;
            to
        } else {
            // The reference's cosine smoothstep: `a + (b − a)·(1 − cos(πs))/2`.
            let e = (1.0 - (std::f32::consts::PI * s).cos()) * 0.5;
            arm.from + (arm.to - arm.from) * e
        };
        Some(wrap_pi(input.face_yaw + offset))
    }

    /// Move the armed return's goal by `by`; `false` with none armed.
    fn move_goal(&mut self, by: f32) -> bool {
        self.arm.as_mut().map(|arm| arm.to += by).is_some()
    }

    /// A rig with a second's return from `from` to behind, both offsets from the facing.
    #[cfg(test)]
    pub(super) fn returning_for_test(from: f32) -> Self {
        Self {
            arm: Some(FollowArm {
                from,
                to: 0.0,
                dur: 1.0,
                delay: 0.0,
                elapsed: 0.0,
                armed_with: (0.0, 1.0),
            }),
            ..default()
        }
    }

    /// Where the armed return heads.
    #[cfg(test)]
    pub(super) fn goal_for_test(&self) -> Option<f32> {
        self.arm.map(|a| a.to)
    }

    /// `(elapsed, delay, duration)` of the armed transition in seconds, for `WOW_CAM_DUMP`.
    fn probe(&self) -> Option<(f32, f32, f32)> {
        self.arm.map(|a| (a.elapsed, a.delay, a.dur))
    }

    /// The arming half: cancel or snapshot a return on each channel. The channels armed then share
    /// the longest duration, within `cameraSmoothTimeMin`/`Max` (`0x602bb5`-`0x602d9d`).
    fn arm(
        &mut self,
        input: &FollowInput,
        cam_yaw: f32,
        mut pitch: Option<PitchReturn>,
        stopping: bool,
        dt: f32,
    ) {
        if self.sticky || self.holds_view {
            return;
        }
        let (style, state) = (input.style(), input.state(stopping));
        let rows = &input.cfg.rows;
        let pitched = pitch
            .as_mut()
            .and_then(|p| p.arm(&input.cfg, rows.armed(style, state, VIEW_PITCH)));
        let yawed = input
            .cfg
            .smooth_yaw
            .then(|| self.arm_yaw(input, cam_yaw, rows.armed(style, state, VIEW_YAW)))
            .flatten();
        let longest = pitched.map_or(0.0, |p| p.0).max(yawed.unwrap_or(0.0));
        let shared = input.cfg.time(longest);
        if let Some(arm) = self.arm.as_mut().filter(|_| yawed.is_some()) {
            arm.dur = shared;
        }
        if let (Some(p), Some((_, started))) = (pitch, pitched) {
            p.turn.lasting(shared);
            // A new ease takes this frame's step, as the yaw's does.
            if started {
                *p.pitch = p.turn.step(dt);
            }
        }
    }

    /// The yaw's half (`0x602680`, `0x601410`): the duration of the return it armed or left running.
    fn arm_yaw(
        &mut self,
        input: &FollowInput,
        cam_yaw: f32,
        (delay, factor): (f32, f32),
    ) -> Option<f32> {
        if factor == 0.0 {
            // Factor 0 cancels, keeping the offset (standing still, and all of Never).
            self.arm = None;
            return None;
        }
        // Directly behind, at the defaults ([`FollowArm::to`]).
        let to = 0.0;
        let from = wrap_pi(cam_yaw - input.face_yaw);
        let gap = (to - from).abs();
        if gap < FOLLOW_EPS {
            return None; // already there: the reference does not arm
        }
        // The re-arm memo: an edge asking for the transition in flight does not restart it.
        if let Some(a) = self.arm.filter(|a| {
            a.to == to
                && (a.armed_with.0 - delay).abs() < FOLLOW_EPS
                && (a.armed_with.1 - factor).abs() < FOLLOW_EPS
        }) {
            return Some(a.dur);
        }
        let rate = input.cfg.yaw_speed.to_radians().max(FOLLOW_EPS);
        let dur = input.cfg.time(gap / rate * factor);
        self.arm = Some(FollowArm {
            from,
            to,
            dur,
            delay,
            elapsed: 0.0,
            armed_with: (delay, factor),
        });
        Some(dur)
    }
}

/// Camera pitch clamp, ±89° (1.5533430576 rad), the same at every zoom: the reference has no
/// separate first-person limit.
pub(super) const CAM_PITCH_LIMIT: f32 = 89.0 * std::f32::consts::PI / 180.0;
/// The first-person test's distance, yd (`[0xa1e308]`).
const FIRST_PERSON_DISTANCE: f32 = 1.8315;
/// Seconds the arm takes back out after a pull-in, `[0xa4040c]`: a fixed span, whatever the length.
const CAM_RETURN_SECS: f32 = 2.0;
/// How far a hit must come inside the arm to start a return, 1/9 yd (`[0xa1e354]`).
const CAM_RETURN_SLACK: f32 = 0.111_111_11;
/// Where a return starts past the hit, `[0xa1ea80]`: the slack and a little more.
const CAM_RETURN_LEAD: f32 = 0.111_112_07;
/// Floor on the world pivot height, 5/6 yd (the reference's pivot clamp and corridor bound).
pub(super) const CAM_PIVOT_FLOOR: f32 = 5.0 / 6.0;
/// Ceiling on the world framing-pivot height, 15 yd.
pub(super) const CAM_PIVOT_CEIL: f32 = 15.0;
/// Head height before a model has attached: about a human's neck height.
pub(super) const CAM_PIVOT_FALLBACK: f32 = 1.8;

/// A modeled unit's world framing-pivot height: [`CameraPivot`] × `scale`, clamped to
/// `[CAM_PIVOT_FLOOR, CAM_PIVOT_CEIL]`. A unit the camera follows has its own rule
/// ([`super::view_subject::FollowedUnit::pivot_height`]).
fn model_pivot_height(pivot: &CameraPivot, scale: f32) -> f32 {
    (pivot.height_local * scale).clamp(CAM_PIVOT_FLOOR, CAM_PIVOT_CEIL)
}

/// The ceiling on a camera target's pivot height (`0x718080`, read at `0x605287`): the unit's
/// collision height less 1/6 yd, for any but a player at most `2.0278 − 1/6` yd, so a tall vehicle
/// such as the Demolisher frames like a man-sized unit. A ceiling at or under 0 is the 15 yd
/// default. The collision height is the native display's, so a morphed player keeps the ceiling of
/// its own body, and a mounted one's rides the mount.
pub(super) fn pivot_ceiling(collision_height: Option<f32>, player: bool) -> f32 {
    let ceiling = max_camera_height(collision_height, player);
    if ceiling <= 0.0 {
        CAM_PIVOT_CEIL
    } else {
        ceiling
    }
}

/// The greatest height the camera takes over a unit (`0x718080`).
pub(crate) fn max_camera_height(collision_height: Option<f32>, player: bool) -> f32 {
    const UNIT_CAP: f32 = 2.027_777_7;
    const MARGIN: f32 = 1.0 / 6.0;
    let h = collision_height.unwrap_or(crate::player::DEFAULT_COLLISION_HEIGHT);
    if player || h <= UNIT_CAP {
        h - MARGIN
    } else {
        UNIT_CAP - MARGIN
    }
}

/// A pivot height under `0x604e00`'s clamp: the 5/6 yd floor first, then the ceiling.
pub(super) fn clamp_pivot(height: f32, ceiling: f32) -> f32 {
    if height < CAM_PIVOT_FLOOR {
        CAM_PIVOT_FLOOR
    } else if height >= ceiling {
        ceiling
    } else {
        height
    }
}

/// World head height above a unit's feet: the standing preset, or [`CAM_PIVOT_FALLBACK`] with no
/// model. For the 3D-audio listener (`Sound_ListenerAtCharacter=1`), by the rendered scale.
pub(crate) fn head_height(pivot: Option<&CameraPivot>, scale: f32) -> f32 {
    pivot.map_or(CAM_PIVOT_FALLBACK, |p| model_pivot_height(p, scale))
}

/// A return in flight: the length it started from and the seconds since.
#[derive(Clone, Copy, Debug)]
struct ArmReturn {
    from: f32,
    elapsed: f32,
}

/// The arm's length from the head after world collision, kept apart from the zoom so the chosen
/// distance survives an obstruction. The reference (`0x606f90`, stepped at `0x603d30`) pulls in at
/// once and comes back over [`CAM_RETURN_SECS`] on the cosine smoothstep, aimed at the live zoom;
/// with no return in flight the arm is the zoom.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CollisionArm {
    /// The return's value, or the full length: what a clear cast would seat the camera at.
    length: f32,
    arm_return: Option<ArmReturn>,
}

impl CollisionArm {
    /// An arm at `length` with no return in flight.
    pub(super) fn at(length: f32) -> Self {
        Self {
            length,
            arm_return: None,
        }
    }

    /// One frame: `open` is how far the cast reached and `full` the unobstructed length. Returns
    /// the length the camera sits at. A hit keeps restarting the return, so it runs whole from the
    /// frame the arm comes clear.
    fn step(&mut self, open: f32, full: f32, dt: f32) -> f32 {
        self.length = match &mut self.arm_return {
            Some(ret) => {
                ret.elapsed += dt;
                let s = ret.elapsed / CAM_RETURN_SECS;
                if s < 1.0 {
                    let e = (1.0 - (std::f32::consts::PI * s).cos()) * 0.5;
                    ret.from + (full - ret.from) * e
                } else {
                    self.arm_return = None;
                    full
                }
            }
            None => full,
        };
        let seated = open.min(self.length);
        if self.length - seated > CAM_RETURN_SLACK {
            self.length = seated + CAM_RETURN_LEAD;
            self.arm_return = Some(ArmReturn {
                from: self.length,
                elapsed: 0.0,
            });
        }
        seated
    }
}

/// `cameraHeightSmoothSpeed`, default 1.2 yd/s: a move lasts `|Δh| / this`, an average rate, with
/// no duration clamp.
const CAM_PIVOT_SMOOTH_SPEED: f32 = 1.2;
/// The framing pivot's height channel, a [`SmoothChannel`]: the reference's live `cam+0xfc` chasing
/// `cam+0x1c8`, armed and stepped each frame. It glides both ways: `max(target, live)` only seeds
/// the collision corridor, and the far chain clamps back to the live value. Only the first arm
/// snaps, and an unresolved model holds it.
#[derive(Default)]
pub(super) struct PivotGlide {
    /// Linear, not angular: the live value is yards, so the armer's `2π` rewrap must not run on it.
    channel: SmoothChannel,
    /// The reference's latch bit `0x80`, never cleared: false until the first height, which snaps.
    seeded: bool,
}

impl PivotGlide {
    /// Arm with this frame's target (`None` holds), step, and return the height. Called every
    /// frame, as the reference's pivot pick is from the camera driver's tail; the armer's epsilon
    /// makes a steady target a no-op.
    pub(super) fn advance(&mut self, target: Option<f32>, dt: f32) -> f32 {
        if let Some(target) = target {
            if self.seeded {
                self.channel.arm(&Arm::at(target, CAM_PIVOT_SMOOTH_SPEED));
            } else {
                self.seeded = true;
                self.channel.snap(target);
            }
        }
        self.channel.advance(dt)
    }

    /// After the frame's pivot is `solved`: a live height more than 1/9 yd over it is put just over it
    /// and takes two seconds back to its target, as the arm does (`0x607714`-`0x60775e`). It keeps
    /// restarting while something holds the pivot down.
    pub(super) fn hold_down(&mut self, solved: f32) {
        if self.channel.live() - solved > CAM_RETURN_SLACK {
            self.channel
                .restart(solved + CAM_RETURN_LEAD, CAM_RETURN_SECS);
        }
    }

    /// `(live, target)`, for `WOW_CAM_DUMP`.
    pub(super) fn probe(&self) -> (f32, f32) {
        self.channel.probe()
    }
}

/// A vehicle's camera fade window ([`CameraControl::vehicle_fade`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VehicleFade {
    pub(crate) vehicle: Entity,
    /// The model's world position.
    pub(crate) at: Vec3,
    /// Fully faded at or inside this distance past the near plane.
    pub(crate) gone: f32,
    /// Opaque at or past this one.
    pub(crate) whole: f32,
}

/// The facing a vehicle passenger's camera is relative to while its seat's camera transition runs
/// ([`CameraControl::vehicle_chase`]): it turns from `start` to `target` (the mover's facing when
/// `None`) by the cosine ease of `progress` (`0x75a1c0`, `0x5fffd0`), all radians but `progress`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VehicleChase {
    pub(crate) start: f32,
    pub(crate) target: Option<f32>,
    pub(crate) progress: f32,
}

impl VehicleChase {
    /// The facing the camera is relative to, given the mover's.
    pub(crate) fn facing(&self, mover: f32) -> f32 {
        let target = self.target.unwrap_or(mover);
        let eased = 0.5 - (self.progress.clamp(0.0, 1.0) * std::f32::consts::PI).cos() * 0.5;
        self.start + eased * wrap_pi(target - self.start)
    }

    /// How far that facing trails the mover's: the camera's yaw, kept on the mover's, turns by it.
    pub(crate) fn lag(&self, mover: f32) -> f32 {
        wrap_pi(self.facing(mover) - mover)
    }
}

/// `0x606f90`'s vehicle fade: the cosine ramp from gone to whole over the
/// camera's distance to the model past the near plane.
pub(crate) fn vehicle_fade_alpha(fade: &VehicleFade, eye: Vec3, near_clip: f32) -> f32 {
    let near = eye.distance(fade.at) - near_clip;
    if near >= fade.whole {
        return 1.0;
    }
    if fade.gone >= near {
        return 0.0;
    }
    let t = (near - fade.gone) / (fade.whole - fade.gone);
    (1.0 - (t * std::f32::consts::PI).cos()) * 0.5
}

/// The camera rig's state: the zoom, the collided arm, the mouse-look session and the pose
/// channels. `pub(crate)` so [`crate::cursor`] can hide the cursor while looking.
#[derive(Resource, Default)]
pub(crate) struct CameraControl {
    /// Third-person orbit distance (yd), gliding toward `target_distance`.
    pub(super) distance: f32,
    pub(super) target_distance: f32,
    pub(super) collision_arm: CollisionArm,
    pub(super) look: Option<LookButton>,
    /// The driven vehicle's legal facings, in world yaw ([`crate::vehicle::facing`]): a key turn
    /// stops at a limit and a synced mouse-look holds the camera's yaw there. Set each frame by
    /// the vehicle rig facts and at each relative move.
    pub(crate) vehicle_facing: Option<(f32, f32)>,
    /// The look session has been inside `vehicle_facing` (`m_flags & 0x4`, `0x6023d0`): once set,
    /// dragging past a limit clamps the camera's yaw with the body.
    pub(super) vehicle_facing_latched: bool,
    /// The driven vehicle's record fixes its rendered facing (`flags & 0x200` or `0x1000`,
    /// `0x73dab0`): the body turns with its facing at once, with no stationary chase or twist. Set
    /// each frame by the vehicle rig facts.
    pub(crate) vehicle_fixed_facing: bool,
    /// The mouse buttons the world owns, each taken by its own message ([`world_button`]).
    pub(super) world_mouse: WorldMouse,
    /// Logical cursor position captured when look began, to restore on release.
    pub(super) cursor_stash: Option<Vec2>,
    /// A look session is running with the OS cursor handed back: the window is unfocused.
    pub(super) cursor_released: bool,
    /// The self-avatar's alpha from the camera-to-pivot distance, 1 in third person to 0 in first
    /// (`self_model_fade_alpha`); applied by [`apply_self_model_fade`].
    pub(super) self_fade_alpha: f32,
    /// The auto-follow's state; on the rig because it is pose, not setting.
    pub(super) follow: FollowRig,
    /// The framing pivot's height channel ([`PivotGlide`]), on the camera rather than the body so
    /// it glides through a change of subject (a shapeshift, a far-sight switch).
    pub(super) pivot: PivotGlide,
    /// `cameraPivot`'s pitch-bias channel ([`SmartPivot`]).
    pub(super) smart_pivot: SmartPivot,
    /// `cameraTerrainTilt`'s ground-pitch channel and its 100 ms probe throttle ([`TerrainTilt`]).
    pub(super) terrain_tilt: TerrainTilt,
    /// The followed unit's liquid band as the last seat found it, bits `0x100000` and `0x200000`
    /// of `[cam+0x98]` ([`super::camera_water::classify`]), which a free look sync reads.
    pub(super) water_band: super::camera_water::WaterBand,
    /// The turn as the followed unit dives or comes up ([`super::camera_water::DiveTilt`]).
    pub(super) dive_tilt: super::camera_water::DiveTilt,
    /// The transport the camera holds for the unit it follows (`[cam+0xa0]`).
    pub(super) held_transport: super::view_subject::HeldTransport,
    /// `cameraBobbing`'s session latch and eye offset ([`HeadBob`]).
    pub(super) head_bob: HeadBob,
    /// The sweep clipped the camera on the frame just seated: the reference's
    /// `[cam+0x90] & 0x30000`, written only by the solver, [`SmartPivot`]'s sixth conjunct; the
    /// look session reads it a frame later, as does.
    pub(super) clipped: bool,
    /// Something over the pivot held it down on the frame just seated (`[cam+0x98] & 0x20000`).
    pub(super) overhead: bool,
    /// The vehicle seat zoom last applied, by its count.
    pub(super) vehicle_zoom_seen: u32,
    /// The distance before a seat's zoom, which its exit restores.
    pub(super) vehicle_exit_zoom: Option<f32>,
    /// The vehicle's camera pitch offset as it eases in, radians: the view looks that much higher
    /// (`0x606f90`), the arm untouched. Written by the seat camera.
    pub(crate) vehicle_pitch_offset: f32,
    /// The vehicle's camera yaw offset as it eases in: the arm swings that far about the pivot
    /// while the view keeps its yaw (`0x600730`). Written by the seat camera.
    pub(crate) vehicle_yaw_offset: f32,
    /// Seated in a vehicle whose record fades it near the camera (`flags & 0x80000`): the camera
    /// fades by its distance to the vehicle's model over the record's scalars of the model's radius,
    /// in place of the self window, and the vehicle fades with us (`0x606f90`). Written by the
    /// seat camera.
    pub(crate) vehicle_fade: Option<VehicleFade>,
    /// A vehicle seat's camera transition under way: the facing the camera is relative to, which
    /// the reference sweeps from the passenger's to the vehicle's with the passenger's motion
    /// (`0x75a1c0`, read by `0x604490`). This camera's yaw follows the mover, so the view turns by
    /// the facing's lag behind it. Written by the seat camera.
    pub(crate) vehicle_chase: Option<VehicleChase>,
    /// Where a vehicle seat's centre is looked at from, while a seat's camera is held. Written by the
    /// seat camera.
    pub(crate) vehicle_head: Option<crate::vehicle::VehicleHead>,
    /// How much of the way from there to the centre is open.
    pub(super) clear_centre: crate::vehicle::ClearCentre,
    /// The vehicle the fade last reached, to hand back opaque.
    pub(super) vehicle_faded: Option<Entity>,
    /// The vehicle zoom is on (`0x600590`): a 50 yd default max, its own saved distance.
    pub(super) vehicle_zoom: bool,
    /// The speed, yd/s, of an eased zoom (a vehicle's or a view's), until it lands or the wheel
    /// moves.
    pub(super) zoom_glide: Option<f32>,
    /// The `MoveView*` directions that are on.
    pub(super) move_view: super::camera_view::motion::MoveView,
}

impl CameraControl {
    /// Move the zoom's goal. An eased zoom then glides to it; otherwise the live distance moves
    /// with it in the same step, keeping what the wheel still has to cover.
    pub(super) fn move_zoom(&mut self, goal: impl FnOnce(f32) -> f32) {
        let new = goal(self.target_distance);
        if self.zoom_glide.is_none() {
            self.distance += new - self.target_distance;
        }
        self.target_distance = new;
    }

    /// Turn the yaw by `by`, up being counter-clockwise from above: the goal of a return under
    /// way, else the camera.
    pub(super) fn move_yaw(&mut self, cam: &mut FlyCam, by: f32) {
        if !self.follow.move_goal(by) {
            cam.turn(by);
        }
    }

    /// Move the pitch's goal: of a dive's turn under way, else of the camera itself.
    pub(super) fn move_pitch(&mut self, cam: &mut FlyCam, goal: impl Fn(f32) -> f32) {
        if !self.dive_tilt.move_goal(&goal) {
            cam.pitch = goal(cam.pitch);
        }
    }

    /// A mouse look is held, whose yaw no facing turns (`0x6019b0`).
    pub(crate) fn look_held(&self) -> bool {
        self.look.is_some()
    }

    /// The camera's `pitch` with the ground's lean that a mouse-look takes in as it starts and gives
    /// back as it ends, then turned by a dive or a rise. A mouse-look is either button's
    /// (`[cam+0x98] & 1`, set by `0x601ff0` as the first of the word's mouse bits goes down,
    /// `0x5fa242`-`0x5fa264`).
    fn turned_pitch(
        &mut self,
        band: super::camera_water::WaterBand,
        options: &super::camera_dynamics::CameraOptions,
        mut pitch: f32,
        dt: f32,
    ) -> f32 {
        let looking = self.look.is_some();
        let handed = self.terrain_tilt.hand_off(looking);
        if handed != 0.0 {
            pitch = (pitch + handed).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
        }
        self.dive_tilt.advance(band, looking, options, pitch, dt)
    }

    /// The target orbit distance, for a test reading a restored view.
    #[cfg(test)]
    pub(crate) fn target_distance_for_test(&self) -> f32 {
        self.target_distance
    }

    /// Whether the zoom asked for is a first-person one, which picks the pivot height a seated or
    /// lying unit lowers (`[cam+0x1e8]` under 1.8315 at `0x6046b1`).
    pub(super) fn wants_first_person(&self) -> bool {
        self.target_distance < FIRST_PERSON_DISTANCE
    }

    /// In first person (`0x5fe3a0`): the live distance (`[cam+0x118]`) is under 1.8315 yd. That is
    /// the zoom as it glides, or the shorter arm a wall has pulled in (`0x6076fe`).
    pub(crate) fn in_first_person(&self) -> bool {
        let arm = self
            .collision_arm
            .arm_return
            .map(|_| self.collision_arm.length);
        arm.map_or(self.distance, |a| a.min(self.distance)) < FIRST_PERSON_DISTANCE
    }

    /// A rig at zoom `distance`, for a test of what reads it.
    #[cfg(test)]
    pub(crate) fn at_distance_for_test(distance: f32) -> Self {
        Self {
            distance,
            target_distance: distance,
            ..default()
        }
    }

    /// The TurnOrAction channel, `[input+4] & 1`, for readers outside the player: the vehicle aim
    /// preview's turn and free-look terms.
    pub(crate) fn turn_or_action(&self) -> bool {
        self.world_mouse.turn()
    }

    /// The CameraOrSelectOrMove channel, `[input+4] & 2` (`0x5fc6f9`), set at the world's left
    /// press before any drag: the nameplate focus pick holds while it stands (`0x7271db`).
    pub(crate) fn camera_or_select_or_move(&self) -> bool {
        self.world_mouse.held(LookButton::Left)
    }

    /// A vehicle seat's zoom (`0x74c0e0`): on the enter the preferred distance, raised or lowered
    /// as the seat allows, held within `(min, max)`, the distance before kept; on the exit that
    /// distance back. A `duration` above 0 glides there over it (`0x5ffb70`), else at the move
    /// speed. Each request is applied once.
    pub(super) fn apply_vehicle_zoom(
        &mut self,
        (count, zoom, duration): (u32, super::camera_zoom::VehicleZoom, f32),
        (min, max): (f32, f32),
    ) {
        use super::camera_zoom::VehicleZoom;
        if count == self.vehicle_zoom_seen {
            return;
        }
        self.vehicle_zoom_seen = count;
        let before = self.target_distance;
        match zoom {
            VehicleZoom::Enter {
                preferred,
                raise,
                lower,
            } => {
                let current = self.target_distance;
                let mut target = current;
                if let Some(p) = preferred {
                    if p > current && raise {
                        target = p;
                    }
                    if p < target && lower {
                        target = p;
                    }
                }
                let target = target.max(min).min(max);
                if (target - current).abs() > 0.001 {
                    self.vehicle_exit_zoom.get_or_insert(current);
                    self.zoom_to(target, duration);
                }
            }
            VehicleZoom::Leave => {
                if let Some(d) = self.vehicle_exit_zoom.take() {
                    self.zoom_to(d, duration);
                }
            }
        }
        if (self.target_distance - before).abs() > 0.001 {
            self.move_view.take_for_seat_zoom();
        }
    }

    /// Head the zoom for `target`: over `duration` seconds where it is above 0 (`0x5ffb70`), else
    /// at the wheel's move speed.
    fn zoom_to(&mut self, target: f32, duration: f32) {
        self.target_distance = target;
        self.zoom_glide = (duration > 0.0).then(|| (target - self.distance).abs() / duration);
    }

    /// The wheel's target distance, which the glide heads for.
    #[cfg(test)]
    pub(crate) fn target_distance(&self) -> f32 {
        self.target_distance
    }

    /// A seat's exit has a distance to restore.
    pub(crate) fn keeps_exit_zoom(&self) -> bool {
        self.vehicle_exit_zoom.is_some()
    }

    /// Park the orbit distance at `d`, both the live value and the wheel target, or the glide
    /// drifts back; for the scripted camera park (`capture::probe_cam`).
    pub(crate) fn park_distance(&mut self, d: f32) {
        self.distance = d;
        self.target_distance = d;
    }

    /// True while a mouse-look drag is active (right- or left-button).
    pub(crate) fn is_looking(&self) -> bool {
        self.look.is_some()
    }

    /// True while a look session holds the OS cursor, hidden and locked: looking, and focused.
    /// Read by the macOS cursor hide, the one platform that hides the cursor itself.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn holds_cursor(&self) -> bool {
        self.look.is_some() && !self.cursor_released
    }

    /// The self-avatar's render alpha this frame. The blob shadow multiplies it in, as the
    /// reference's shadow diffuse rides the body's model fade slot (`[model+0x180]`).
    pub(crate) fn self_fade(&self) -> f32 {
        self.self_fade_alpha
    }
}

/// The mouse-look mode: `Right` turns the character with the camera, `Left` orbits around it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum LookButton {
    Right,
    Left,
}

impl LookButton {
    fn button(self) -> MouseButton {
        match self {
            LookButton::Right => MouseButton::Right,
            LookButton::Left => MouseButton::Left,
        }
    }
}

/// The mouse buttons the world owns, latched at the press, and the two channels they drive. 1.12
/// reads the `TurnOrAction` and `CameraOrSelectOrMove` bindings, which a press a UI frame captured
/// never dispatches: no mouse bit in `[input+0x4]`, no look session, no [`FollowState`].
/// The world's down sets the bit and that button's up clears it, so a frame appearing under the
/// locked cursor cannot steal it. `MouselookStart` sets the TurnOrAction bit with no button, and
/// `MouselookStop` or `TurnOrActionStop` clears it whoever set it (`0x5fa450` at `0x5fc8ac`,
/// `0x5fc6a3`).
#[derive(Default)]
pub(super) struct WorldMouse {
    /// Held by the world right now, indexed by [`LookButton`].
    held: [bool; 2],
    /// `MouselookStart` holds the TurnOrAction channel.
    scripted: bool,
}

impl WorldMouse {
    pub(super) fn held(&self, b: LookButton) -> bool {
        self.held[b as usize]
    }

    /// `MouselookStart` holds the TurnOrAction channel.
    pub(super) fn scripted(&self) -> bool {
        self.scripted
    }

    /// The TurnOrAction channel, `[input+4] & 1`: the world's right button, or a
    /// `MouselookStart` with none.
    pub(super) fn turn(&self) -> bool {
        self.held(LookButton::Right) || self.scripted
    }

    /// The channel `b`'s look session runs on: TurnOrAction for right, the left button's own.
    pub(super) fn channel(&self, b: LookButton) -> bool {
        match b {
            LookButton::Right => self.turn(),
            LookButton::Left => self.held(LookButton::Left),
        }
    }

    /// The channel `b` held by the world's buttons or by its bit of the bindings' `word`, which a
    /// key's binding sets as a button's does (`0x5fa170`): the free look lasts while the word holds
    /// a mouse bit (`0x5fa450`).
    pub(super) fn holds(&self, b: LookButton, word: u32) -> bool {
        let bit = match b {
            LookButton::Right => 0x1,
            LookButton::Left => 0x2,
        };
        self.channel(b) || word & bit != 0
    }

    /// Both channels held: the both-button run (the reference nets `0x1` and `0x2` as forward).
    pub(super) fn both(&self) -> bool {
        self.turn() && self.held(LookButton::Left)
    }

    /// The pass's head: a release the window never posted lets go of its button.
    fn age(&mut self, buttons: &ButtonInput<MouseButton>) {
        for b in [LookButton::Right, LookButton::Left] {
            let i = b as usize;
            self.held[i] &= buttons.pressed(b.button());
        }
    }

    /// One button message: a down the world `owned` sets its channel's held bit, an up clears it,
    /// and the right button's up ends a scripted channel too.
    fn take(&mut self, b: LookButton, down: bool, owned: bool) {
        let i = b as usize;
        if down {
            if owned {
                self.held[i] = true;
            }
        } else {
            self.held[i] = false;
            if b == LookButton::Right {
                self.scripted = false;
            }
        }
    }

    /// A frame's planes taken as one pass: the head, then this frame's edges, `world_press` saying
    /// whether a down belongs to the world.
    #[cfg(test)]
    fn update(&mut self, buttons: &ButtonInput<MouseButton>, world_press: bool) {
        self.age(buttons);
        for b in [LookButton::Right, LookButton::Left] {
            if buttons.just_pressed(b.button()) {
                self.take(b, true, world_press);
            }
        }
    }

    /// `MouselookStart` (`on`), or `MouselookStop` or `TurnOrActionStop`: one bit, whoever set it,
    /// so a stop also ends a right drag in flight, whose release then clears nothing.
    fn mouselook(&mut self, on: bool) {
        if on {
            self.scripted = true;
        } else {
            self.scripted = false;
            self.held[LookButton::Right as usize] = false;
        }
    }
}

/// The pass's head for the world's buttons, ahead of its messages: a release the window never
/// posted lets go of its button (the planes are bevy's), and the world
/// enter behind the loading cover clears the whole word (`0x5fac60`) and cancels a gesture in
/// flight, whose release would click the world we left. A window deactivate clears none of it (the
/// reference's deactivate keeps the low bits): the session outlives the focus, and only the OS
/// cursor goes back ([`sync_look_focus`]).
pub(crate) fn world_mouse_head(world: &mut World, covered: bool) {
    let Some(buttons) = world.get_resource::<ButtonInput<MouseButton>>().cloned() else {
        return;
    };
    let Some(mut rig) = world.get_resource_mut::<CameraControl>() else {
        return;
    };
    rig.world_mouse.age(&buttons);
    if covered {
        // The cover's bulk clear is bound to the cover, not to 12340's world enter (#1913).
        if let Some(mut tests) = world.get_resource_mut::<WorldClickTests>() {
            *tests = WorldClickTests::default();
        }
        world_enter_in_call(world);
    } else {
        publish_turn_or_action(world);
    }
}

/// The world enter's clear of `MouselookStart`'s turn bit, one bit of the word (`0x5fa450` at
/// `0x5fac72`, mask `-1`); the armed press is the clear's to settle ([`default_action_at`]).
pub(crate) fn world_enter_in_call(world: &mut World) {
    if let Some(mut rig) = world.get_resource_mut::<CameraControl>() {
        rig.world_mouse.scripted = false;
    }
    publish_turn_or_action(world);
}

/// `IsMouselooking`'s TurnOrAction channel (`[input+4] & 1`), handed to the VM.
fn publish_turn_or_action(world: &mut World) {
    let Some(turn) = world
        .get_resource::<CameraControl>()
        .map(|r| r.world_mouse.turn())
    else {
        return;
    };
    crate::ui_script::safe_world::lend(world, |script| script.set_turn_or_action_held(turn));
}

/// A mouse button message as the world frame takes it, in the input pass as the message is taken
/// (`0x480410`), after the UI's handlers and before the button's binding. `owned` is the pass's
/// answer to whose a press is, the one its binding runs on too: the world frame's down sets its
/// channel's held bit and its up clears it, so a frame appearing under the locked cursor cannot
/// steal it, and the right button's release ends a scripted channel too wherever its press went:
/// in relative mode every button event goes to the world frame, whose TURNORACTION up runs
/// `TurnOrActionStop`. A right press the world frame takes runs its mouse-down hook first
/// ([`world_right_press`]); a press it did not get runs nothing of its handler.
pub(crate) fn world_button(world: &mut World, button: MouseButton, down: bool, owned: bool) {
    let b = match button {
        MouseButton::Right => LookButton::Right,
        MouseButton::Left => LookButton::Left,
        _ => return,
    };
    let was_mouse = super::mover_sync::mouse_bits(world);
    let Some(mut rig) = world.get_resource_mut::<CameraControl>() else {
        return;
    };
    rig.world_mouse.take(b, down, owned);
    // The right release clearing `MouselookStart`'s bit is that bit's clear, which ends the free
    // look and returns the mouse to normal mode once it was the last (`0x5fa538`, `0x5fa569`).
    if was_mouse && !super::mover_sync::mouse_bits(world) {
        super::mover_sync::last_mouse_bit_cleared(world, false);
    }
    // Off in capture mode, like `control`.
    let capture = world.contains_resource::<crate::run_mode::CaptureMode>();
    if down && owned && b == LookButton::Right && !capture {
        world_right_press(world);
    }
    publish_turn_or_action(world);
}

/// The world frame's right mouse-down hook (`0x51fb00` at `0x4f6c34`), ahead of the button's binding
/// (`0x563150` at `0x4f6c76`): targeting stops (`0x809a60` at `0x51fb25`), an armed gift wrap clears
/// the cursor (`0x519280` at `0x51fb37`), and repair mode returns to Point (`0x616270` at
/// `0x51fb4b`). It sends nothing and consumes nothing (`0x51fb5a`): the press still turns the
/// camera. A held payload or wrap reaches it only while the world frame holds the capture, as the
/// game UI's filter takes such a press first ([`crate::ui_script::UiWalk::filter_mouse`]); a press
/// another frame takes never reaches it.
pub(crate) fn world_right_press(world: &mut World) {
    crate::spell::targeting::cancel_targeting_on_right_press(world);
    crate::ui_script::safe_world::lend(world, |s| {
        if s.gift_wrap_armed().is_some() {
            s.clear_cursor_payload();
        }
        s.end_repair_mode();
    });
}

/// `TurnOrActionStart` (`right`) or `CameraOrSelectOrMoveStart` inside its call, ahead of its bit's
/// set: with neither mouse bit of the word held (`0x5fc625`, `0x5fc6d5`), the one pending click is
/// armed, the action (`0x5fc632`) or the select (`0x5fc6e2`), a cursor-payload drop's too, at the
/// last input event's time (`0xb499a4`, read at `0x5fc62a`, `0x5fc6da`), and the world's pick under
/// the cursor is taken for it (`0x4fa570` at `0x5fc63f`, `0x5fc6ef`); the inspector takes the left
/// press.
pub(crate) fn arm_click_in_call(world: &mut World, right: bool) {
    let word = world
        .get_resource::<crate::bindings::BindingsState>()
        .map_or(0, crate::bindings::BindingsState::control_word);
    let scripted = world
        .get_resource::<CameraControl>()
        .is_some_and(|r| r.world_mouse.scripted);
    let word = word | u32::from(scripted);
    if word & 0x3 != 0 {
        // The set of one mouse bit with the other held kills the pending click (`0x5fa3f7`-
        // `0x5fa406`); a bit already held sets nothing (`0x5fa180`).
        let own = if right { 0x1 } else { 0x2 };
        if word & own == 0 {
            if let Some(mut tests) = world.get_resource_mut::<WorldClickTests>() {
                *tests = WorldClickTests::default();
            }
        }
        return;
    }
    let inspecting = world
        .get_resource::<crate::ui_script::InspectMode>()
        .is_some_and(|i| i.enabled);
    if !right && inspecting {
        return;
    }
    let drop = world
        .get_resource::<crate::ui_script::PlayerUiClickConsumed>()
        .is_some_and(|c| c.0);
    let now = world
        .get_resource::<crate::async_clock::InputEventTime>()
        .map_or(0, |t| t.0);
    let _ = world.run_system_cached(crate::target::latch_press_pick);
    let Some(mut tests) = world.get_resource_mut::<WorldClickTests>() else {
        return;
    };
    let press = PressGesture::new(now);
    *tests = if right {
        WorldClickTests {
            left: None,
            right: Some(press),
        }
    } else {
        WorldClickTests {
            left: Some(PressGesture { drop, ..press }),
            right: None,
        }
    };
}

/// `MouselookStart` (`on`) or `MouselookStop` inside its call (`0x5fcc10`, `0x5fc890`): the pending
/// click disarmed, then the channel moved.
pub(crate) fn mouselook_in_call(world: &mut World, on: bool) {
    if let Some(mut tests) = world.get_resource_mut::<WorldClickTests>() {
        tests.left = None;
        tests.right = None;
    }
    if let Some(mut rig) = world.get_resource_mut::<CameraControl>() {
        rig.world_mouse.mouselook(on);
    }
}

/// `TurnOrActionStop`'s clear of the turn bit inside its call (`0x5fa450` at `0x5fc6a3`): one bit,
/// whoever set it, the button's and a `MouselookStart`'s, so the pass's later motion is the
/// cursor's; its click test settles at the latch as a release's does.
pub(crate) fn turn_bit_cleared_in_call(world: &mut World) {
    if let Some(mut rig) = world.get_resource_mut::<CameraControl>() {
        rig.world_mouse.mouselook(false);
    }
}

/// The free-look disable inside the clear that lets go of the word's last mouse bit (`0x604850` at
/// `0x5fa538`): the look session ends there, and the camera's sticky bit takes the clear's keep
/// argument (`0x60485b`-`0x60486a`). The cursor is the normal mode's ([`cursor_to_normal_in_call`]).
pub(crate) fn free_look_disabled_in_call(world: &mut World, keep: bool) {
    if let Some(mut rig) = world.get_resource_mut::<CameraControl>() {
        rig.look = None;
        rig.vehicle_facing_latched = false;
        rig.cursor_released = false;
        rig.follow.sticky = keep;
    }
}

/// The normal mode's cursor inside its call (`0x512de2`-`0x512e03`): the hardware cursor shows while
/// the input control's cursor bit holds (`[ic+0x58] & 1` at `0x512de7`, cleared while a cinematic
/// or a movie plays, `0x528be5`, `0x523604`), and the OS mouse mode back to normal frees the cursor
/// where the relative mode took it (`0x47d690` at `0x512e03` -> `0x86a020` -> `0x8695b0`).
pub(crate) fn cursor_to_normal_in_call(world: &mut World) {
    let _ = world.run_system_cached(cursor_to_normal);
}

/// [`cursor_to_normal_in_call`]'s system: a cursor the window already handed back stays put.
fn cursor_to_normal(
    mut rig: ResMut<CameraControl>,
    cinematic: Option<Res<crate::cinematic::Cinematic>>,
    movie: Option<Res<crate::ui_movie::MoviePlaying>>,
    window: Single<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
) {
    let stash = rig.cursor_stash.take();
    let (mut window, mut cursor_opts) = window.into_inner();
    if cursor_opts.grab_mode != CursorGrabMode::Locked {
        return;
    }
    let shown =
        !cinematic.is_some_and(|c| c.hides_cursor()) && !movie.is_some_and(|m| m.is_playing());
    cursor_opts.grab_mode = CursorGrabMode::None;
    cursor_opts.visible = shown;
    if let Some(pos) = stash {
        window.set_cursor_position(Some(pos));
    }
}

/// A cinematic's or a movie's stop inside its call (`0x51d91f`, `0x5188d2`): the input control's
/// cursor bit comes back with its mouse-mode update (`0x5fa890` at `0x51d926`, `0x5188d9`), which
/// shows the cursor unless a mouse bit of the word holds it (`0x5fa8dd`), then the world enter clears
/// the word (`0x5fac60` at `0x51d932`, `0x5188e5`), whose last mouse bit's normal mode shows it.
pub(crate) fn cursor_bit_returned_in_call(world: &mut World) {
    if !super::mover_sync::mouse_bits(world) {
        let mut q = world.query_filtered::<&mut CursorOptions, With<PrimaryWindow>>();
        if let Ok(mut opts) = q.single_mut(world) {
            if !opts.visible {
                opts.visible = true;
            }
        }
    }
    super::mover_sync::world_enter_clear(world);
}

/// The default action at the end of a mouse bit's clear inside its Stop's call (`0x5fa450`): with
/// neither mouse bit of the word left (`0x5fa65c`) and the armed press no drag at the last input
/// event's time (`0x5f9600` at `0x5fa668`), the world frame's default action for the armed button
/// runs whole (`0x4f7880` at `0x5fa68d`), and the armed press clears (`0x5fa695`). A charmed
/// player's left click is the sky's with no ray (`0x4f78ac`-`0x4f78b8` -> `0x4f7a0e` ->
/// `0x5278c0`). The legs run in the reference's order: the left click's virtual-item clear, a
/// drop's, the right click's object or walk, then the left click's select and the cast commits it
/// binds.
pub(crate) fn default_action_in_call(world: &mut World) {
    let now = world
        .get_resource::<crate::async_clock::InputEventTime>()
        .map_or(0, |t| t.0);
    default_action_at(world, now);
}

/// The armed presses let go with no default action, as a clear of the last mouse bit resets the
/// armed one after its test (`0x5fa695`).
pub(crate) fn forget_armed_presses(world: &mut World) {
    if let Some(mut tests) = world.get_resource_mut::<WorldClickTests>() {
        *tests = WorldClickTests::default();
    }
}

/// [`default_action_in_call`] at the clear's own time: the world enter's clear asks the drag test
/// at the clock it read (`0x86ae20` at `0x5fac64`, passed to `0x5fa450` at `0x5fac72`).
pub(crate) fn default_action_at(world: &mut World, now: u32) {
    let word = world
        .get_resource::<crate::bindings::BindingsState>()
        .map_or(0, crate::bindings::BindingsState::control_word);
    let scripted = world
        .get_resource::<CameraControl>()
        .is_some_and(|r| r.world_mouse.scripted);
    if (word | u32::from(scripted)) & 0x3 != 0 {
        return;
    }
    let Some(mut tests) = world.get_resource_mut::<WorldClickTests>() else {
        return;
    };
    let (right, armed) = match (tests.left.take(), tests.right.take()) {
        (Some(left), _) => (false, left),
        (None, Some(right)) => (true, right),
        (None, None) => return,
    };
    if !armed.is_click(now) {
        return;
    }
    if right {
        world.write_message(WorldRightClick);
    } else {
        let mut drop = armed.drop;
        let charmed = world
            .query_filtered::<&crate::net::ObjectStore, With<crate::net::SelfPlayer>>()
            .iter(world)
            .any(|s| s.0.unit_charmed_by().is_some());
        if charmed {
            if let Some(mut press) = world.get_resource_mut::<crate::target::PressPick>() {
                press.as_sky();
            }
            // The sky's click with a payload on entry (`0x5278d5`) never deselects (`0x5279c9`).
            drop |= crate::ui_script::safe_world::lend(world, |s| s.cursor_payload().is_some())
                .unwrap_or(false);
        }
        if drop {
            world.write_message(WorldDropClick);
        } else {
            world.write_message(WorldClick);
        }
    }
    // A world without a selection (a test's partial world) has no click legs.
    if !world.contains_resource::<crate::target::Selection>() {
        return;
    }
    if !right {
        crate::target::click::clear_virtual_item_on_left_click(world);
    }
    crate::ui_action::drop_item::drop_item_on_unit(world);
    crate::ui_action::drop_item::drop_on_world_click(world);
    crate::target::click::act_on_right_click(world);
    crate::target::click::select_on_click(world);
    crate::spell::targeting::commit_ground_cast_on_click(world);
    crate::spell::targeting::commit_object_cast_on_click(world);
}

#[derive(Component)]
// `pub(crate)` for the scripted camera park's query; `FlyCam::park` is its one lever.
pub(crate) struct FlyCam {
    pub(super) yaw: f32,
    pub(super) pitch: f32,
    pub(super) speed: f32,
}

impl FlyCam {
    /// Point the camera, for a test.
    #[cfg(test)]
    pub(crate) fn set_yaw_for_test(&mut self, yaw: f32) {
        self.yaw = yaw;
    }

    /// Point the rig at an absolute world yaw and pitch, for `capture::probe_cam`.
    pub(crate) fn park(&mut self, yaw: f32, pitch: f32) {
        self.yaw = yaw;
        self.pitch = pitch;
    }

    /// Turn the rig by `by`, with the facing it is relative to.
    pub(crate) fn turn(&mut self, by: f32) {
        self.yaw = wrap_pi(self.yaw + by);
    }

    /// The rig's yaw (`[cam+0x11c]` in WoW convention, matching `player.facing()`).
    pub(crate) fn yaw(&self) -> f32 {
        self.yaw
    }

    /// The rig's pitch, for a test reading a restored view.
    #[cfg(test)]
    pub(crate) fn pitch_for_test(&self) -> f32 {
        self.pitch
    }

    /// A camera rig at zero pose and speed, for tests.
    #[cfg(test)]
    pub(crate) fn test_default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.0,
            speed: 0.0,
        }
    }
}

/// A model's framing-pivot height in model-local yards before scale, the reference's camera-target
/// height: `attach17.z + 0.0972` from M2 attachment 17 where the model has one, else `0.9 ×` the
/// collision box's Z extent; `0.0` for a display with no bounds. Stamped on every modeled unit at
/// attach, a mount's child included, with what lowers it and what a mount raises it by. The drops
/// are [`benilla_formats::M2Bounds`]'s, and may be under zero.
#[derive(Component, Clone, Copy, Debug, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct CameraPivot {
    pub height_local: f32,
    /// How far that height drops while swimming, model-local before scale
    /// ([`benilla_formats::M2Bounds::swim_pivot_drop`], `StandSeq.max.z − SwimSeq.max.z`); `0.0`
    /// with no Swim sequence, where the two presets coincide.
    pub swim_drop_local: f32,
    /// How far it drops in first person, by stand state.
    pub stand_state_drops_local: [f32; 9],
    /// How far it drops for a rider.
    pub mount_drop_local: f32,
    /// On a mount: the seat's height, `None` without one.
    pub seat_local: Option<f32>,
    /// On a mount: how far the seat drops in a taxi flight.
    pub fly_seat_drop_local: f32,
}

/// The mouse-look session at the movement idle: cursor focus, then the hand-off between the
/// buttons and the end of a look whose channel went down. A look engages only in the bit set, inside
/// its binding's call (`0x6047e0` at `0x5fa264`, [`engage_look_in_call`]), so none exists without a
/// mouse bit; its click test is armed there too ([`arm_click_in_call`]), and each relative move
/// turns the view as the input pass takes it (`0x5fba60`). A session lasts while its
/// [`WorldMouse::channel`] is held, so a `MouselookStart` runs the right button's session.
pub(super) fn run_look_session(
    // The bindings' word ([`WorldMouse::holds`]).
    word: u32,
    rig: &mut CameraControl,
    window: &mut Window,
    cursor_opts: &mut CursorOptions,
    // The primary window has the OS focus.
    focused: bool,
) {
    sync_look_focus(rig, focused, window, cursor_opts);
    // The click tests were armed, charged and settled in the input pass's messages.
    if let Some(active) = rig.look {
        if !rig.world_mouse.holds(active, word) {
            // The channel went down, its click test settled in the input pass. Hand off to the
            // other channel if it is held, as the reference keeps turning; a button the UI holds
            // never fired its binding.
            let other = match active {
                LookButton::Right => LookButton::Left,
                LookButton::Left => LookButton::Right,
            };
            if rig.world_mouse.holds(other, word) {
                rig.look = Some(other);
            } else {
                disengage_look(rig, window, cursor_opts);
            }
        }
    }
}

/// The bit set's free-look enable inside its call, the word first holding a mouse bit (`0x6047e0`
/// at `0x5fa264`): the session engages on the turn channel when the word holds the turn bit, else
/// on the left (the inspector keeps a left press), so the pass's later relative moves turn it as
/// it takes them.
pub(crate) fn engage_look_in_call(world: &mut World, turn: bool) {
    let _ = world.run_system_cached_with(engage_in_call, turn);
}

/// [`engage_look_in_call`]'s system.
fn engage_in_call(
    In(turn): In<bool>,
    mut rig: ResMut<CameraControl>,
    inspect: Option<Res<crate::ui_script::InspectMode>>,
    window: Single<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
) {
    if rig.look.is_some() {
        return;
    }
    let button = if turn {
        LookButton::Right
    } else if inspect.is_some_and(|i| i.enabled) {
        return;
    } else {
        LookButton::Left
    };
    let (window, mut cursor_opts) = window.into_inner();
    engage_look(&mut rig, button, window.focused, window, &mut cursor_opts);
}

/// One relative move's turn of the look (`0x5fba60` -> `0x6020b0`): the camera's yaw and pitch,
/// or the pivot's bias or a vehicle's aim; with the turn channel or both held, the sync it owes
/// (`0x6023d0` at `0x5fbbb4`). `hold_pitch` is the suppression test's answer for this move
/// (`0x756f00` at `0x5fbb23`): the camera's pitch stays still and the move's pitch delta is handed
/// back in [`LookSync::held_pitch_delta`] for the aim.
pub(super) fn turn_by_move(
    m: &crate::async_clock::LookMove,
    (active, both_buttons): (LookButton, bool),
    rig: &mut CameraControl,
    cam: &mut FlyCam,
    look_cfg: LookConfig,
    // What the pivot's fork reads: the subject's move word and the camera options.
    (subject, options): (
        &super::camera_dynamics::SubjectState,
        &super::camera_dynamics::CameraOptions,
    ),
    hold_pitch: bool,
) -> Option<LookSync> {
    let (yaw_rate, pitch_rate) = (look_cfg.yaw_rate(), look_cfg.pitch_rate());
    let delta = m.delta;
    // `mouseInvertYaw` flips only the yaw axis, under either button (`0x6023a5`).
    let dx = if look_cfg.invert_yaw {
        -delta.x
    } else {
        delta.x
    };
    let d_yaw = -dx * yaw_rate;
    // The step lands wrapped into one turn (`0x6020b0` → `0x5fe5f0`): a yaw that only accumulates
    // loses the float resolution the body's turn chase settles on.
    cam.yaw = wrap_pi(cam.yaw + d_yaw);
    // `mouseInvertPitch` flips only the pitch axis.
    let dy = if look_cfg.invert_pitch {
        -delta.y
    } else {
        delta.y
    };
    // The pivot's fork: a pinned camera looking level or up, dragged mostly vertically, spends the
    // delta on the pitch bias; `None` means the integrator does not run.
    let d_pitch = -dy * pitch_rate;
    let syncs = active == LookButton::Right || both_buttons;
    let mut held_pitch_delta = 0.0;
    if syncs && hold_pitch {
        // The vehicle takes the motion as its aim; the camera keeps its pitch.
        held_pitch_delta = d_pitch;
    } else if let Some(d_pitch) =
        rig.smart_pivot
            .route_pitch(d_pitch, d_yaw, cam.pitch, subject, rig.clipped, options)
    {
        cam.pitch = (cam.pitch + d_pitch).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
    }
    syncs.then(|| LookSync {
        facing: body_facing_from_camera(rig, cam),
        aim_pitch: cam.pitch + rig.smart_pivot.bias(),
        at: m.at,
        held_pitch_delta,
    })
}

/// The pitch a free-look sync hands the mover: the aim under [`super::camera_water::dive_limit`],
/// which a follow or Click to Move walk (camera flag `0x100`, `0x6024c6`) and a drunk player
/// (`0x4f7290` at `0x602506`) skip.
pub(super) fn limit_sync_pitch(
    aim: f32,
    tracking: bool,
    followed: Option<&crate::net::ObjectStore>,
    rig: &CameraControl,
    options: &super::camera_dynamics::CameraOptions,
) -> f32 {
    let drunk = followed
        .and_then(crate::vplates::drunk_turn_value)
        .is_some_and(|turn| turn != 0.0);
    if tracking || drunk {
        aim
    } else {
        super::camera_water::dive_limit(aim, rig.water_band, options)
    }
}

/// The facing a free-look sync hands the body (`0x6023d0`): the camera's, inside the vehicle's
/// legal range latching (`[cam+0x9c] & 0x4`); past a limit (`0x71c1e0` at `0x602413`), clamped, the
/// camera clamped with it only while latched (`0x60241c`-`0x602438`).
pub(super) fn body_facing_from_camera(rig: &mut CameraControl, cam: &mut FlyCam) -> f32 {
    if let Some(limit) = rig
        .vehicle_facing
        .and_then(|r| crate::vehicle::facing::clamp(cam.yaw, r))
    {
        let clamped = cam.yaw - super::wrap_pi(cam.yaw - limit);
        if rig.vehicle_facing_latched {
            cam.yaw = clamped;
        }
        clamped
    } else {
        rig.vehicle_facing_latched = true;
        cam.yaw
    }
}

/// One relative move's free-look sync (`0x6023d0`): the body's facing it hands over, the aim its
/// pitch set takes (`[cam+0x130] + [cam+0x120]` at `0x602469`), the clock its handler read
/// (`0x6025aa`) and, when the move's suppression kept the camera's pitch still (`0x5fba60`'s out
/// parameter), the pitch delta it would have moved by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LookSync {
    pub(super) facing: f32,
    pub(super) aim_pitch: f32,
    pub(super) at: u32,
    pub(super) held_pitch_delta: f32,
}

/// Start `button`'s look session: stash the cursor, then lock and hide it until the session ends,
/// or leave it free while the window is unfocused ([`sync_look_focus`]).
fn engage_look(
    rig: &mut CameraControl,
    button: LookButton,
    focused: bool,
    window: &Window,
    cursor_opts: &mut CursorOptions,
) {
    rig.look = Some(button);
    // `0x601ff0` clears `m_flags & 0x4` on entering freelook, and ends a turn of the pitch.
    rig.vehicle_facing_latched = false;
    rig.dive_tilt.stop();
    if focused {
        take_cursor(rig, window, cursor_opts);
    } else {
        rig.cursor_released = true;
    }
}

/// End the look session: free and show the cursor, and put it back where the look began unless
/// it was already free, when it is wherever the player left it.
fn disengage_look(rig: &mut CameraControl, window: &mut Window, cursor_opts: &mut CursorOptions) {
    rig.look = None;
    rig.vehicle_facing_latched = false;
    let stash = rig.cursor_stash.take();
    if !std::mem::take(&mut rig.cursor_released) {
        release_cursor(cursor_opts);
        if let Some(pos) = stash {
            window.set_cursor_position(Some(pos));
        }
    }
}

/// Stash the cursor, then lock and hide it for the session.
fn take_cursor(rig: &mut CameraControl, window: &Window, cursor_opts: &mut CursorOptions) {
    rig.cursor_stash = window.cursor_position();
    cursor_opts.grab_mode = CursorGrabMode::Locked;
    cursor_opts.visible = false;
}

/// Unlock and show the cursor; on macOS hiding is the cursor subsystem's job.
fn release_cursor(cursor_opts: &mut CursorOptions) {
    cursor_opts.grab_mode = CursorGrabMode::None;
    cursor_opts.visible = true;
}

/// Whether the look session holds the cursor through this whole frame, [`sync_look_focus`]'s answer
/// without its cursor moves.
pub(super) fn look_holds_cursor(rig: &CameraControl, focused: bool) -> bool {
    rig.look.is_none() && focused || rig.look.is_some() && focused && !rig.cursor_released
}

/// A relative move's charge of the armed press (`0x5fbaeb`, `0x5fbafd`): while the word holds any
/// bit (`0x5fba69`), the press is charged the move's pointer pixels, scaled so that the window's
/// diagonal is 1 long (`0x47bf90`, applied at `0x480e2a`). No camera speed or pitch limit enters it.
pub(super) fn charge_click_tests(
    tests: &mut WorldClickTests,
    delta: Vec2,
    look_cfg: LookConfig,
    window_size: Vec2,
) {
    let moved = (delta * look_cfg.sensitivity * window_size.normalize_or_zero()).abs();
    for test in [&mut tests.left, &mut tests.right].into_iter().flatten() {
        test.travel += moved;
    }
}

/// Hand the OS cursor back while the window is unfocused and take it again on focus, without
/// touching the session: the look state outlives a deactivate (the reference keeps the mouse bits).
/// Platform behaviour, not a reference fact. On macOS winit's `Locked` is the global
/// `CGAssociateMouseAndMouseCursorPosition(false)`, and losing key status (`windowDidResignKey`)
/// leaves it, so a lock held while unfocused freezes the pointer in every other app; 1.12.1's
/// Windows client gives the cursor back to other applications while inactive. Returns whether the
/// session holds the cursor through this whole frame, so its motion may turn the view.
fn sync_look_focus(
    rig: &mut CameraControl,
    focused: bool,
    window: &Window,
    cursor_opts: &mut CursorOptions,
) -> bool {
    if rig.look.is_none() {
        return focused;
    }
    match (focused, rig.cursor_released) {
        (false, false) => {
            release_cursor(cursor_opts);
            rig.cursor_released = true;
            false
        }
        (true, true) => {
            // The pointer is where the player brought it back: the release restores it there.
            take_cursor(rig, window, cursor_opts);
            rig.cursor_released = false;
            false
        }
        (focused, _) => focused,
    }
}

/// Seat the camera on whatever it orbits: our own body, or the far-sight subject `PLAYER_FARSIGHT`
/// names (Mind Vision, Sentry Totem, Mind Control), substituting the orbit centre and the pivot's
/// target before [`seat_camera`]. Both of the controller's seat paths call it, as far sight
/// outlives a spline or a possession (Sentry Totem has no interrupt flags). `body` is the followed
/// unit's collision height, `None` for what is no unit; `pivot` its pivot height, `None` until its
/// model is there, which holds the channel.
pub(super) fn seat_on_subject(
    dt: f32,
    turn_delta: f32,
    feet: Vec3,
    body: Option<f32>,
    pivot: Option<f32>,
    view: &super::view_subject::ViewSubject,
    rig: &mut CameraControl,
    cam: &mut FlyCam,
    cam_t: &mut Mut<Transform>,
    collide: &benilla_world::collision::WorldCollision<'_, '_>,
    lens: &benilla_world::collision::CameraLens<'_>,
    follow: &FollowInput,
    dynamics: &DynamicsInput,
) {
    let mut orbit_pos = view.remote.map_or(feet, |v| v.feet);
    // A vehicle seat's centre, unless far sight looks elsewhere.
    match rig.vehicle_head {
        Some(head) if view.remote.is_none_or(|v| v.entity == head.centre) => {
            let (height, _) = rig.pivot.probe();
            let water = dynamics.options.water_collision;
            orbit_pos = rig
                .clear_centre
                .step(head.at, orbit_pos, height, dt, |from, way| {
                    collide.camera_ray(from, way, water)
                });
        }
        Some(_) => {}
        None => rig.clear_centre = default(),
    }
    // The framing height is the channel's, easing to the target over `|Δh| / 1.2` s; a far-sight
    // subject feeds the same channel.
    let live_pivot = rig.pivot.advance(pivot, dt);
    // `cameraWaterCollision`'s pivot corridor (`super::camera_water`), by the followed unit's own
    // depth and collision height (`0x6072a3`).
    let (_, pivot_target) = rig.pivot.probe();
    let (surface, height) = dynamics.water.unzip();
    let (band, depth) =
        super::camera_water::classify(surface, orbit_pos.y, height.unwrap_or_default());
    rig.water_band = band;
    cam.pitch = rig.turned_pitch(band, &dynamics.options, cam.pitch, dt);
    let corridor = if dynamics.options.water_collision {
        super::camera_water::corridor(band, depth, live_pivot)
    } else {
        super::camera_water::corridor_off(live_pivot)
    };
    let floor = orbit_pos + Vec3::Y * corridor.floor;
    let reach = super::camera_water::reach(&corridor, pivot_target, live_pivot);
    let headroom = collide.head_room(floor, reach, dynamics.options.water_collision);
    let orbit_pivot = super::camera_water::pivot_height(&corridor, reach, headroom, body);
    rig.pivot.hold_down(orbit_pivot);
    // It lets the view pivot as a clipped arm does, but not in flight (`0x5ffe2b`).
    rig.overhead = headroom.is_some()
        && !dynamics
            .subject
            .move_flags
            .intersects(crate::creature_anim::move_flags::FLYING);
    // `cameraTerrainTilt`'s probe looks at the ground ahead of the subject: a level ray along its
    // facing from `feet + 5/3`, the hit pulled back `5/18`, then a `64/9` drop, so the slope is
    // that of the ground being walked onto, the subject's own under far sight.
    let ground_probe = || {
        let origin = orbit_pos + Vec3::Y * super::camera_dynamics::PROBE_LIFT;
        let fwd = Quat::from_rotation_y(dynamics.subject.facing) * Vec3::NEG_Z;
        let reach = Dir3::new(fwd)
            .ok()
            .and_then(|d| collide.ray_body(origin, d, super::camera_dynamics::PROBE_REACH))
            .map_or(super::camera_dynamics::PROBE_REACH, |h| {
                h.distance - super::camera_dynamics::PROBE_BACKOFF
            });
        let ahead = origin + fwd * reach;
        let ground_y = collide
            .ray_body(ahead, Dir3::NEG_Y, super::camera_dynamics::PROBE_DROP)
            .map_or(ahead.y - super::camera_dynamics::PROBE_DROP, |h| {
                ahead.y - h.distance
            });
        // A hit closer than the backoff runs the probe behind the subject, and `L = √(Δx² + Δy²)`
        // still divides by a positive run: the reference's own arithmetic.
        (ground_y - orbit_pos.y) / reach.abs().max(1.0e-3)
    };
    rig.terrain_tilt.advance(
        ground_probe,
        dynamics.options.terrain_tilt,
        &dynamics.subject,
        dynamics.smooth_style,
        &dynamics.options,
        dt,
    );

    // `cameraBobbing`: the session runs whatever the CVar says and only its output is gated. It
    // reads the zoom, not the collided arm, as the reference's first conjunct is `[cam+0xec]`: a
    // camera squeezed against a wall is not in first person.
    rig.head_bob
        .advance(rig.distance, &dynamics.subject, &dynamics.options, dt);

    seat_camera(
        dt,
        turn_delta,
        orbit_pos,
        orbit_pivot,
        rig,
        cam,
        cam_t,
        collide,
        lens,
        follow,
        dynamics,
    );
}

/// The arm's direction for an eye the water moved: turned to the pivot `to_pivot` away, which
/// 12340 does only with `cameraWaterCollision` off (`0x6075ee`-`0x60765a`). `None` keeps the arm's
/// own: for a unit on a transport or that may fly, under a vehicle's yaw offset, and close to the
/// pivot. 12340 turns every frame; an eye on its arm looks at the pivot already.
fn look_back(keeps_view: bool, vehicle_yaw_offset: f32, to_pivot: Vec3) -> Option<Quat> {
    let keeps = keeps_view || vehicle_yaw_offset != 0.0 || to_pivot.length_squared() <= 0.1;
    (!keeps).then(|| Transform::default().looking_to(to_pivot, Vec3::Y).rotation)
}

/// Seat the third-person camera: orient it, sweep the arm from the pivot toward the ideal seat
/// (in at once, out over two seconds), write the transform, and set the self-avatar fade. A keyboard turn
/// (and the drunk veer on `turn_delta`) carries the camera rigidly; a transport deck's turn is
/// applied in [`super::control`]'s ride block, outside the look-session gate here, which would
/// drop it during a drag. `player_pos` and `cam_pivot_height` are [`seat_on_subject`]'s
/// orbit centre and framing height.
pub(super) fn seat_camera(
    dt: f32,
    turn_delta: f32,
    player_pos: Vec3,
    cam_pivot_height: f32,
    rig: &mut CameraControl,
    cam: &mut FlyCam,
    cam_t: &mut Mut<Transform>,
    collide: &benilla_world::collision::WorldCollision<'_, '_>,
    lens: &benilla_world::collision::CameraLens<'_>,
    follow: &FollowInput,
    dynamics: &DynamicsInput,
) {
    // A keyboard turn carries the camera rigidly, as the reference's facing-relative yaw does; a
    // held drag takes no carry. The auto-follow writes an absolute yaw, where the reference stores
    // the offset and re-adds the facing at render time: the same picture, so Never leaves this
    // carry running.
    let look_held = rig.look.is_some();
    if !look_held {
        cam.yaw = wrap_pi(cam.yaw + turn_delta);
    }
    let pitch = PitchReturn {
        turn: &mut rig.dive_tilt,
        pitch: &mut cam.pitch,
        rate: dynamics.options.pitch_smooth_speed.to_radians(),
        afloat: dynamics
            .subject
            .move_flags
            .intersects(mf::SWIMMING | mf::FLYING),
    };
    if let Some(yaw) = rig
        .follow
        .advance(follow, cam.yaw, Some(pitch), dt, look_held)
    {
        cam.yaw = yaw;
    }
    // The framing pivot is `feet + cam_pivot_height`; at zoom 0 the camera sits on it. One sweep
    // runs from it to `pivot - fwd·zoom` (`0x6060fe`), so a small swimmer's meets the surface from
    // below; the head-room keeps the pivot inside the room, so the camera never ends up past a wall
    // or ceiling. The cast ignores origin penetration, so a pivot grazing a surface still casts. The
    // seat is built from the unbiased pitch and the view from the biased one: the reference stores
    // the eye before rotating the basis `[cam+0x14]` by the bias `[cam+0x104]`, so the arm never
    // swings and the look does.
    let bias = rig.smart_pivot.bias();
    // The ground tilt is part of the arm's pitch, unlike the bias: the reference clamps
    // `[cam+0xf4] + [cam+0x108]` to ±89° before the basis is built.
    let arm_pitch = (cam.pitch + rig.terrain_tilt.pitch()).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
    // A seat's camera transition turns the whole view by its facing's lag behind the mover's: the
    // reference adds that facing to its relative yaw (`0x604490`), this camera already holds the
    // mover's.
    let yaw = cam.yaw + rig.vehicle_chase.map_or(0.0, |c| c.lag(follow.face_yaw));
    let arm_rotation = Quat::from_euler(EulerRot::YXZ, yaw, arm_pitch, 0.0);
    // Not re-clamped: the bias is composed after that clamp, bounded only by its own one-sided
    // accumulate (`SmartPivot::route_pitch`) and ±89° at the body hand-off.
    // A vehicle's pitch offset turns the view before the bias does (`0x606f90`). The reference
    // turns its basis by minus the offset and by the bias's own `[cam+0x104]`; this camera's
    // pitch and bias run the other way (the vehicle aim takes `MouseLookOffsetPitch` plus the
    // pitch, where `0x5fbe70` takes it less), so the offset adds: the view looks up.
    let look_pitch = arm_pitch + bias + rig.vehicle_pitch_offset;
    let rotation = if look_pitch == arm_pitch {
        arm_rotation
    } else {
        Quat::from_euler(EulerRot::YXZ, yaw, look_pitch, 0.0)
    };
    // `Transform::forward()` is exactly `rotation * -Z`; computed here so the write can be gated.
    let cam_fwd = arm_rotation * Vec3::NEG_Z;
    let pivot = player_pos + Vec3::Y * cam_pivot_height;
    // A vehicle's yaw offset swings the arm, not the look (`0x601d60` through `0x600730`).
    let arm_fwd = if rig.vehicle_yaw_offset == 0.0 {
        cam_fwd
    } else {
        Quat::from_rotation_y(rig.vehicle_yaw_offset) * cam_fwd
    };
    // The arm is traced as long as the zoom or, on the way out, what it heads for (`0x605d76`):
    // terrain, buildings, doodads, GameObjects and, under `cameraWaterCollision` (default on), the
    // waterline.
    let full = rig.distance.max(rig.target_distance);
    let arm = benilla_world::collision::CameraArm {
        from: pivot,
        back: -cam_fwd,
        to_eye: -arm_fwd,
        length: full,
        sway: rig.head_bob.offset(),
    };
    let cut = collide.camera_arm(&arm, lens, dynamics.options.water_collision);
    // The solver's clip verdict (the reference solver's `0x30000`, OR'd into `[cam+0x90]` by the
    // driver): [`SmartPivot`]'s sixth conjunct, so an unobstructed camera never pivots.
    rig.clipped = cut.is_some() || rig.overhead;
    let open = cut.unwrap_or(full);
    let arm_length = rig.collision_arm.step(open, rig.distance, dt);
    let seated = pivot - arm_fwd * arm_length;
    // Clear of a waterline at the eye, unless the arm is in all the way (`0x6061d8`).
    let (seated, moved) = if rig.distance > 0.0 && arm_length > 0.0 {
        collide.hold_off_water(pivot, seated, lens)
    } else {
        (seated, false)
    };
    // The vehicle's pitch offset and the bias turn the view after this (`0x607696`, `0x6076bd`).
    let rotation = (moved && !dynamics.options.water_collision)
        .then_some(pivot - seated)
        .and_then(|to| look_back(dynamics.subject.keeps_view, rig.vehicle_yaw_offset, to))
        .map_or(rotation, |look| {
            look * Quat::from_rotation_x(bias + rig.vehicle_pitch_offset)
        });
    // The head bob is a world-space translation of the eye, added last into the slot
    // [`crate::camera_shake`] writes, as the reference folds the bob into the shake's accumulator
    // and applies the pair once. Zero when nothing bobs.
    let translation = seated + rig.head_bob.offset();
    // Written only on a change, so a settled camera does not mark its transform changed every
    // frame; bit equality, so a sub-epsilon drift still lands.
    {
        let t = cam_t.bypass_change_detection();
        if t.rotation != rotation || t.translation != translation {
            t.rotation = rotation;
            t.translation = translation;
            cam_t.set_changed();
        }
    }
    // `WOW_CAM_DUMP`: the realized pose per frame, bit-exact; `open` beside the eased arm shows a
    // hit/miss alternation in the cast before the camera moves.
    if cam_dump_enabled() {
        // `follow`: the offset, classified state, input word and `elapsed/dur+delay` (`-1`
        // unarmed); `off` moving while unarmed means something else moved the camera.
        let (elapsed, delay, dur) = rig.follow.probe().unwrap_or((-1.0, -1.0, -1.0));
        eprintln!(
            "[cam] yaw {:.6} pitch {:.6} dist {:.6} open {:.6} coll {:.6} \
             pos [{:.6},{:.6},{:.6}] bits [{:08x},{:08x},{:08x}] \
             follow off {:.6} state {:?} word {:06x} arm {:.3}/{:.3}+{:.3}",
            cam.yaw,
            cam.pitch,
            rig.distance,
            open,
            arm_length,
            translation.x,
            translation.y,
            translation.z,
            translation.x.to_bits(),
            translation.y.to_bits(),
            translation.z.to_bits(),
            wrap_pi(cam.yaw - follow.face_yaw),
            follow.state(false),
            follow.command,
            elapsed,
            dur,
            delay,
        );
    }

    // The pivot bias's per-frame half, eased to zero at `cameraTargetSmoothSpeed` once the gate is
    // false; after the sweep, so `rig.clipped` is fresh.
    rig.smart_pivot.advance(
        cam.pitch,
        &dynamics.subject,
        rig.clipped,
        dynamics.tracking_style,
        &dynamics.options,
        dt,
    );

    // Fade by the realized camera-to-pivot distance from the seated eye, not the bobbed one, and
    // the near plane: the fade finishes where that starts cutting. The floor hides
    // the near-invisible last stretch (a deviation, `model_fade::SELF_FADE_FLOOR`).
    rig.self_fade_alpha = floor_self_fade(match rig.vehicle_fade {
        Some(fade) => vehicle_fade_alpha(&fade, seated, NEAR_CLIP),
        None => self_model_fade_alpha((seated - pivot).length(), NEAR_CLIP, SELF_FADE_WINDOW),
    });
}

/// Apply the self-avatar fade ([`CameraControl::self_fade_alpha`]) to the body parts and every
/// attach model under a joint, through the blend twin's alpha; α 0 hides them. Runs in the scene
/// animate after the batch-alpha writers and ahead of the visibility authority, writes only while
/// fading, and hands the channel back on the frame the fade ends. Billboard cards (the night-elf
/// eye glow) are world roots following an anchor in the model: one whose anchor was walked takes
/// the same α, with `Visibility` left to the card's hidden-owner mirror.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn apply_self_model_fade(
    mut rig: ResMut<CameraControl>,
    self_player: Query<(Entity, Option<&crate::aura_visual::AuraNodes>), With<Embodied>>,
    children_of: Query<&Children>,
    mut parts: Query<
        (
            &mut FadeMaterials,
            &mut MeshTag,
            &mut MeshMaterial3d<WowModelMaterial>,
            &mut Visibility,
            Option<&benilla_world::interior::InteriorLit>,
            Has<benilla_world::model_render::FarSideOfWater>,
            Option<&benilla_world::doodad_anim::MatAnim>,
        ),
        (
            Without<RenderFade>,
            Without<PendingAppearFade>,
            // Disjoint from the card query below (both take `&mut MeshTag`): cards carry
            // `FadeMaterials` too, and the card loop fades them without touching `Visibility`.
            Without<benilla_world::billboard::BillboardCard>,
        ),
    >,
    mut cards: Query<(
        &benilla_world::billboard::BillboardCard,
        &mut MeshTag,
        Option<&benilla_world::doodad_anim::MatAnim>,
        Option<&mut FadeMaterials>,
        Option<&mut MeshMaterial3d<WowModelMaterial>>,
        Option<&benilla_world::interior::InteriorLit>,
        Has<benilla_world::model_render::FarSideOfWater>,
    )>,
    // The water-plane twin, composed into every material pick below (`far_resolved`) as the
    // classifier does, so the two never swap against each other.
    far_twins: Res<benilla_world::model_render::FarSideTwins>,
    mut reauthor: ResMut<benilla_world::interior::InteriorReauthor>,
    mut was_fading: Local<bool>,
) {
    // The vehicle fades with us; one left behind, or no longer fading, is handed back opaque.
    let vehicle = rig.vehicle_fade.map(|f| f.vehicle);
    let left = rig.vehicle_faded.filter(|&v| Some(v) != vehicle);
    if let Some(old) = left {
        let mut walked = EntityHashSet::default();
        apply_self_fade_to_descendants(
            old,
            1.0,
            &children_of,
            &mut parts,
            &far_twins,
            &mut reauthor,
            &mut walked,
        );
        rig.vehicle_faded = None;
    }
    let fading = rig.self_fade_alpha < 1.0;
    if let Some(v) = vehicle.filter(|_| fading || rig.vehicle_faded.is_some()) {
        let mut walked = EntityHashSet::default();
        apply_self_fade_to_descendants(
            v,
            rig.self_fade_alpha,
            &children_of,
            &mut parts,
            &far_twins,
            &mut reauthor,
            &mut walked,
        );
        rig.vehicle_faded = fading.then_some(v);
    }
    if !fading && !*was_fading {
        // Steady opaque: nothing to author and nothing to release.
        return;
    }
    let Ok((root, aura)) = self_player.single() else {
        *was_fading = false;
        return;
    };
    // Our own aura translucency (stealth, invisibility, ghost) multiplies in, since this system
    // writes the self body's alpha last; the release fires only once the product is opaque.
    let feather = rig.self_fade_alpha * crate::aura_visual::root_alpha(aura);
    // The walked set names the anchors that belong to this model, for the card pass.
    let mut walked = EntityHashSet::default();
    apply_self_fade_to_descendants(
        root,
        feather,
        &children_of,
        &mut parts,
        &far_twins,
        &mut reauthor,
        &mut walked,
    );
    let alpha = feather.clamp(0.0, 1.0);
    for (card, mut tag, anim, fm, mat, lit, far_side) in &mut cards {
        if !card
            .follows()
            .is_some_and(|anchor| walked.contains(&anchor))
        {
            continue;
        }
        // From the card's authored factor (`MatAnim::current`, written first by
        // `entities::apply_unit_mat_alpha`), not the tag, so the animation survives the fade.
        let (authored, factor) = anim.map_or((1.0, 1.0), |a| (a.current, a.factor));
        let bits = benilla_world::mesh_tag::with_alpha(tag.0, factor * alpha);
        if tag.0 != bits {
            tag.0 = bits;
        }
        // The blend twin too: an additive card fades by alpha alone (`wow_model.wgsl`), an opaque
        // one only through the twin. `Visibility` is the card's hidden-owner mirror's.
        if let Some(mut fm) = fm {
            if fm.instance_alpha != alpha {
                fm.instance_alpha = alpha;
            }
            if let Some(mut mat) = mat {
                let want = benilla_world::model_render::far_resolved(
                    fm.material_for(
                        lit,
                        benilla_world::model_render::is_partial_alpha(authored * alpha),
                    ),
                    far_side,
                    &far_twins,
                );
                if mat.0 != *want {
                    mat.0 = want.clone();
                }
            }
        }
    }
    *was_fading = fading;
}

/// Apply the fade, or at `α ≥ 1` the release, to `entity` if it is a fadeable part, then recurse
/// through its children (joints and attach roots carry no `FadeMaterials`). Every visited entity
/// goes into `walked`, which names the anchors whose billboard cards follow this model.
#[allow(clippy::type_complexity)]
fn apply_self_fade_to_descendants(
    entity: Entity,
    alpha: f32,
    children_of: &Query<&Children>,
    parts: &mut Query<
        (
            &mut FadeMaterials,
            &mut MeshTag,
            &mut MeshMaterial3d<WowModelMaterial>,
            &mut Visibility,
            Option<&benilla_world::interior::InteriorLit>,
            Has<benilla_world::model_render::FarSideOfWater>,
            Option<&benilla_world::doodad_anim::MatAnim>,
        ),
        (
            Without<RenderFade>,
            Without<PendingAppearFade>,
            Without<benilla_world::billboard::BillboardCard>,
        ),
    >,
    far_twins: &benilla_world::model_render::FarSideTwins,
    reauthor: &mut benilla_world::interior::InteriorReauthor,
    walked: &mut EntityHashSet,
) {
    walked.insert(entity);
    if let Ok((mut fm, mut tag, mut mat, mut vis, lit, far_side, anim)) = parts.get_mut(entity) {
        // The batch's colour-alpha × weight factor multiplies in, as in the reference's product
        // `A = fade × colourAlpha × weight` (`0x821ea3`-`0x821efd`).
        let (authored, factor) = anim.map_or((1.0, 1.0), |a| (a.current, a.factor));
        if alpha >= 1.0 {
            // The release edge: un-hide, restore the alpha and hand the material back. The alpha
            // restore is ours: the classifier's writes carry the tag's alpha through.
            if fm.instance_alpha != 1.0 {
                fm.instance_alpha = 1.0;
            }
            if *vis != Visibility::Inherited {
                *vis = Visibility::Inherited;
            }
            let bits = benilla_world::mesh_tag::with_alpha(tag.0, factor);
            if tag.0 != bits {
                tag.0 = bits;
            }
            let want = benilla_world::model_render::far_resolved(
                fm.material_for(lit, benilla_world::model_render::is_partial_alpha(authored)),
                far_side,
                far_twins,
            );
            if mat.0 != *want {
                mat.0 = want.clone();
            }
            // A classifier-lit part is queued so the next run re-asserts its full payload (probe
            // slot, fog bit) over this feather's writes.
            if lit.is_some() {
                reauthor.0.push(entity);
            }
        } else if alpha <= 0.0 {
            // First-person: hide outright. Leave tag/material to the classifier (not drawn anyway).
            if fm.instance_alpha != 0.0 {
                fm.instance_alpha = 0.0;
            }
            if *vis != Visibility::Hidden {
                *vis = Visibility::Hidden;
            }
        } else {
            if fm.instance_alpha != alpha {
                fm.instance_alpha = alpha;
            }
            if *vis != Visibility::Inherited {
                *vis = Visibility::Inherited;
            }
            // Feathering: the blend twin, with the alpha in the tag's alpha field (`with_alpha`
            // keeps the ground-shade byte, so a shadowed avatar does not flash lit).
            let bits = benilla_world::mesh_tag::with_alpha(tag.0, alpha * factor);
            if tag.0 != bits {
                tag.0 = bits;
            }
            // A bake-classified part feathers on the probe-lit blend twin, so the room light rides
            // the fade; `material_for` is shared with the appear/despawn ramp, so both pick alike.
            let want = benilla_world::model_render::far_resolved(
                fm.material_for(lit, true),
                far_side,
                far_twins,
            );
            if mat.0 != *want {
                mat.0 = want.clone();
            }
        }
    }
    if let Ok(children) = children_of.get(entity) {
        for &child in children {
            apply_self_fade_to_descendants(
                child,
                alpha,
                children_of,
                parts,
                far_twins,
                reauthor,
                walked,
            );
        }
    }
}

/// Free-fly (pre-connect or detached): WASD in the camera basis, Space/C up and down, Ctrl 5×.
/// [`super::control`] parks the mover first, so the wire never extrapolates a phantom walk.
pub(super) fn fly_free(
    dt: f32,
    keys: &ButtonInput<KeyCode>,
    typing: bool,
    rig: &mut CameraControl,
    cam: &mut FlyCam,
    cam_t: &mut Transform,
) {
    let keys_pressed = |k: KeyCode| !typing && keys.pressed(k);
    // Detached, the avatar stays opaque.
    rig.self_fade_alpha = 1.0;
    cam_t.rotation = Quat::from_euler(EulerRot::YXZ, cam.yaw, cam.pitch, 0.0);
    let forward = *cam_t.forward();
    let right = *cam_t.right();
    let mut dir = Vec3::ZERO;
    if keys_pressed(KeyCode::KeyW) {
        dir += forward;
    }
    if keys_pressed(KeyCode::KeyS) {
        dir -= forward;
    }
    if keys_pressed(KeyCode::KeyD) {
        dir += right;
    }
    if keys_pressed(KeyCode::KeyA) {
        dir -= right;
    }
    if keys_pressed(KeyCode::Space) {
        dir += Vec3::Y;
    }
    if keys_pressed(KeyCode::KeyC) {
        dir -= Vec3::Y;
    }
    if dir != Vec3::ZERO {
        let boost = if keys_pressed(KeyCode::ControlLeft) {
            5.0
        } else {
            1.0
        };
        cam_t.translation += dir.normalize() * cam.speed * boost * dt;
    }
}

/// `WOW_CAM_DUMP`: the per-frame camera and turn dump, read once per process.
pub(crate) fn cam_dump_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_CAM_DUMP").is_some())
}

/// On macOS, winit's `queue_redraw` wakes `CFRunLoop` via `_wakeUpPort` inside
/// `kCFRunLoopBeforeWaiting`, which alternates with WindowServer's HID port and delivers zero
/// `NSEvent` mouse-drag deltas on every other frame. Polling `CGGetLastMouseDelta` directly in
/// `PreUpdate` supplies every frame's accumulated delta during a focused mouselook session, while
/// draining the accumulator on non-look focused frames so stale motion never leaks into drag start.
#[cfg(target_os = "macos")]
pub(super) fn poll_macos_mouse_delta(
    _pin_to_main_thread: bevy::ecs::system::NonSendMarker,
    rig: Res<CameraControl>,
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    mut motion: ResMut<bevy::input::mouse::AccumulatedMouseMotion>,
) {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGGetLastMouseDelta(delta_x: *mut i32, delta_y: *mut i32);
    }

    if !window.is_some_and(|w| w.focused) {
        return;
    }
    let (mut dx, mut dy) = (0i32, 0i32);
    // SAFETY: `CGGetLastMouseDelta` writes two `i32`s to valid stack pointers on the main thread.
    unsafe {
        CGGetLastMouseDelta(&mut dx, &mut dy);
    }
    if rig.holds_cursor() {
        motion.delta = Vec2::new(dx as f32, dy as f32);
    }
}

#[cfg(test)]
mod mouselook_tests;

#[cfg(test)]
mod tests {
    use super::super::camera_channel::CHANNEL_EPS;
    use super::*;
    use benilla_assets::BillboardInfo;
    use benilla_formats::BillboardKind;

    use benilla_world::billboard::BillboardCard;
    use benilla_world::mesh_tag::alpha_bits;

    /// Step a [`PivotGlide`] at 60 Hz for `secs`, holding the target; returns each frame's height.
    fn glide_run(g: &mut PivotGlide, target: Option<f32>, secs: f32) -> Vec<f32> {
        let dt = 1.0 / 60.0;
        (0..(secs / dt).round() as usize)
            .map(|_| g.advance(target, dt))
            .collect()
    }

    /// The arm's two speeds: in at once on a hit, out over the fixed span on the cosine.
    /// A vehicle's fade runs from gone to whole past the near plane on the cosine ramp.
    #[test]
    fn a_vehicle_fades_by_the_camera_s_distance_to_its_model() {
        let fade = VehicleFade {
            vehicle: Entity::PLACEHOLDER,
            at: Vec3::ZERO,
            gone: 4.0,
            whole: 6.0,
        };
        let at = |d: f32| vehicle_fade_alpha(&fade, Vec3::new(d, 0.0, 0.0), 0.1);
        assert_eq!(at(4.0), 0.0);
        assert!((at(5.1) - 0.5).abs() < 1e-5);
        assert_eq!(at(6.5), 1.0);
    }

    /// The seat holds the eye off the water, whatever `cameraWaterCollision` says, and leaves a
    /// camera with its arm in where it is (`0x6061d8`). A moved eye turns to the pivot with that CVar
    /// off, but not for a unit that keeps the view, under a vehicle's yaw offset or near the pivot
    /// (`0x6075ee`), and a vehicle's pitch offset comes on top (`0x607696`).
    #[test]
    fn a_seated_eye_is_held_off_the_water_unless_the_arm_is_in() {
        use avian3d::prelude::PhysicsPlugins;
        use benilla_world::collision::{CameraLens, MoverTraceExclusions, WorldCollision};
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.init_resource::<MoverTraceExclusions>().add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            PhysicsPlugins::new(PostUpdate),
        ));
        app.init_asset::<Mesh>();
        app.world_mut()
            .spawn(benilla_world::collision::waterline_for_tests());
        app.finish();
        app.cleanup();
        app.update();
        // The eye's distance and height, from a pivot 0.05 yd over the surface along a level arm, and
        // whether the view turns back to the pivot. A hair of a yaw offset leaves the eye in place.
        for (water_collision, keeps_view, (yaw_offset, pitch_offset), distance, want, turns) in [
            (true, false, (0.0, 0.0), 4.0, 2.0 / 9.0, false),
            (false, false, (0.0, 0.0), 4.0, 2.0 / 9.0, true),
            (false, false, (0.0, 0.2), 4.0, 2.0 / 9.0, true),
            (false, true, (0.0, 0.0), 4.0, 2.0 / 9.0, false),
            (false, false, (1e-4, 0.0), 4.0, 2.0 / 9.0, false),
            (false, false, (0.0, 0.0), 0.25, 2.0 / 9.0, false),
            (true, false, (0.0, 0.0), 0.0, 0.05, false),
        ] {
            app.world_mut()
                .spawn((FlyCam::test_default(), Transform::default()));
            let seat =
                move |collide: WorldCollision, mut cams: Query<(&mut FlyCam, &mut Transform)>| {
                    let (mut cam, mut at) = cams.single_mut().expect("one camera");
                    let feet = Vec3::new(0.0, -1.45, 0.0);
                    let mut rig = CameraControl::at_distance_for_test(distance);
                    rig.vehicle_yaw_offset = yaw_offset;
                    rig.vehicle_pitch_offset = pitch_offset;
                    seat_camera(
                        0.01,
                        0.0,
                        feet,
                        1.5,
                        &mut rig,
                        &mut cam,
                        &mut at,
                        &collide,
                        &CameraLens::new(None, 16.0 / 9.0, 0.1),
                        &FollowInput {
                            cfg: FollowConfig::default(),
                            face_yaw: 0.0,
                            command: 0,
                        },
                        &DynamicsInput {
                            options: super::super::camera_dynamics::CameraOptions {
                                water_collision,
                                ..default()
                            },
                            smooth_style: FollowStyle::default(),
                            tracking_style: FollowStyle::default(),
                            subject: super::super::camera_dynamics::SubjectState {
                                keeps_view,
                                ..default()
                            },
                            water: None,
                        },
                    );
                    (at.translation, *at.forward())
                };
            let (at, view) = app.world_mut().run_system_once(seat).unwrap();
            assert!(
                (at - Vec3::new(0.0, want, distance)).length() < 2e-3,
                "{water_collision}, {distance} yd out: {at}"
            );
            let level = Vec3::NEG_Z;
            let back = (Vec3::new(0.0, 0.05, 0.0) - at).normalize_or(level);
            let look = if turns { back } else { level };
            let look = Quat::from_rotation_x(pitch_offset) * look;
            assert!(
                (view - look).length() < 2e-3,
                "{water_collision}, {keeps_view}, {yaw_offset}, {pitch_offset}, {distance} yd out: looks {view}"
            );
            let cam = app
                .world_mut()
                .query_filtered::<Entity, With<FlyCam>>()
                .single(app.world())
                .expect("one camera");
            app.world_mut().despawn(cam);
        }
    }

    /// The arm starts at the pivot for every body (`0x6060fe`): a swimming gnome's meets the surface
    /// from below, a level one runs into a wall higher than the pivot and over one lower, and a low
    /// ceiling takes the pivot down with it.
    #[test]
    fn the_arm_starts_at_the_pivot_of_every_body() {
        use avian3d::prelude::{Collider, PhysicsPlugins, RigidBody};
        use benilla_world::collision::{CameraLens, MoverTraceExclusions, WorldCollision};
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.init_resource::<MoverTraceExclusions>().add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            PhysicsPlugins::new(PostUpdate),
        ));
        app.init_asset::<Mesh>();
        app.world_mut()
            .spawn(benilla_world::collision::waterline_for_tests());
        let mut slab = |half: Vec3, at: Vec3| {
            app.world_mut().spawn((
                RigidBody::Static,
                Collider::cuboid(2.0 * half.x, 2.0 * half.y, 2.0 * half.z),
                Transform::from_translation(at),
            ));
        };
        // Walls 1 and 2 yd high at z 1, and a ceiling 1.7 yd up, each beside a body of its own.
        slab(Vec3::new(2.0, 0.5, 0.05), Vec3::new(20.0, 0.5, 1.0));
        slab(Vec3::new(2.0, 1.0, 0.05), Vec3::new(30.0, 1.0, 1.0));
        slab(Vec3::new(2.0, 0.05, 6.0), Vec3::new(40.0, 1.75, 0.0));
        app.finish();
        app.cleanup();
        app.update();
        let ninth = 1.0 / 9.0;
        let (gnome, human, tall) = ((0.8768, 1.2144), (1.8643, 2.031), (2.4, 2.6));
        let deep = -(5.0 / 6.0 + 0.3);
        // At the surface a gnome's pivot is 2/9 over it and the eye with it; 1.03 yd deep, past its
        // collision height less 2/9 but not its pivot plus 2/9, it is under.
        for (name, (pivot, body), feet, pitch, distance, height, reach) in [
            (
                "a gnome at the surface",
                (5.0 / 6.0, 1.2144),
                Vec3::NEG_Y * 0.95,
                0.0,
                4.0,
                2.0 / 9.0,
                Some(4.0),
            ),
            (
                "a gnome just under",
                (5.0 / 6.0, 1.2144),
                Vec3::NEG_Y * 1.03,
                0.0,
                4.0,
                -2.0 / 9.0,
                Some(4.0),
            ),
            // 0.3 yd under the surface with the pivot, the arm 10 degrees up.
            (
                "a gnome dives",
                (5.0 / 6.0, 1.2144),
                Vec3::new(0.0, deep, 0.0),
                -0.1745,
                5.55,
                -2.0 / 9.0,
                None,
            ),
            (
                "a gnome's low wall",
                gnome,
                Vec3::X * 20.0,
                0.0,
                4.0,
                0.8768,
                Some(0.95 - ninth),
            ),
            (
                "a human's low wall",
                human,
                Vec3::X * 20.0,
                0.0,
                4.0,
                1.8643,
                Some(4.0),
            ),
            (
                "a human's wall",
                human,
                Vec3::X * 30.0,
                0.0,
                4.0,
                1.8643,
                Some(0.95 - ninth),
            ),
            (
                "a tall one's wall",
                tall,
                Vec3::X * 30.0,
                0.0,
                4.0,
                2.4,
                Some(4.0),
            ),
            (
                "a gnome's ceiling",
                gnome,
                Vec3::X * 40.0,
                0.0,
                4.0,
                0.8768,
                Some(4.0),
            ),
            (
                "a human's ceiling",
                human,
                Vec3::X * 40.0,
                0.0,
                4.0,
                1.7 - ninth,
                Some(4.0),
            ),
            (
                "a flyer's ceiling",
                human,
                Vec3::X * 40.0,
                0.0,
                4.0,
                1.7 - ninth,
                Some(4.0),
            ),
            (
                "in first person",
                human,
                Vec3::X * 40.0,
                0.0,
                0.0,
                1.7 - ninth,
                Some(0.0),
            ),
        ] {
            app.world_mut()
                .spawn((FlyCam::test_default(), Transform::default()));
            let flying = name == "a flyer's ceiling";
            let mut subject = super::super::camera_dynamics::SubjectState::default();
            if flying {
                subject.move_flags = crate::creature_anim::move_flags::FLYING;
            }
            let seat =
                move |collide: WorldCollision, mut cams: Query<(&mut FlyCam, &mut Transform)>| {
                    let (mut cam, mut at) = cams.single_mut().expect("one camera");
                    cam.park(0.0, pitch);
                    let mut rig = CameraControl::at_distance_for_test(distance);
                    seat_on_subject(
                        0.01,
                        0.0,
                        feet,
                        Some(body),
                        Some(pivot),
                        &super::super::view_subject::ViewSubject::default(),
                        &mut rig,
                        &mut cam,
                        &mut at,
                        &collide,
                        &CameraLens::new(None, 16.0 / 9.0, 0.1),
                        &FollowInput {
                            cfg: FollowConfig {
                                style: FollowStyle::Never,
                                ..default()
                            },
                            face_yaw: 0.0,
                            command: 0,
                        },
                        &DynamicsInput {
                            options: super::super::camera_dynamics::CameraOptions {
                                water_collision: true,
                                terrain_tilt: false,
                                ..default()
                            },
                            smooth_style: FollowStyle::Never,
                            tracking_style: FollowStyle::Never,
                            subject,
                            water: (feet.y < 0.0).then_some((0.0, body)),
                        },
                    );
                    (at.translation, rig.clipped)
                };
            let (at, clipped) = app.world_mut().run_system_once(seat).unwrap();
            assert!((at.y - height).abs() < 2e-3, "{name}: {at}");
            if let Some(reach) = reach {
                assert!((at.z - reach).abs() < 2e-3, "{name}: {at}");
                // A lowered pivot counts as a clip, but not in flight.
                let under = feet.y == 0.0 && height < pivot && !flying;
                assert_eq!(clipped, reach < distance || under, "{name}");
            }
            let cam = app
                .world_mut()
                .query_filtered::<Entity, With<FlyCam>>()
                .single(app.world())
                .expect("one camera");
            app.world_mut().despawn(cam);
        }
    }

    /// A look with either button is a mouse-look: a dive turns the camera at once in it, and it takes
    /// the ground's lean into the pitch first, so that a dive in the same frame ends at its own pitch.
    #[test]
    fn a_look_with_either_button_turns_the_pitch_at_once() {
        use super::super::camera_dynamics::{CameraOptions, SubjectState};
        use super::super::camera_water::WaterBand::{Submerged, Surface};
        let options = CameraOptions {
            terrain_tilt: true,
            ..default()
        };
        let walking = SubjectState {
            move_flags: crate::creature_anim::move_flags::FORWARD,
            ..default()
        };
        let dt = 1.0 / 60.0;
        let from = -30_f32.to_radians();
        let five = -5_f32.to_radians();
        let near = |got: f32, want: f32| assert!((got - want).abs() < 1e-5, "{got}, not {want}");
        let on_a_hill = || {
            let mut rig = CameraControl::at_distance_for_test(5.0);
            for _ in 0..900 {
                rig.terrain_tilt
                    .advance(|| 0.5, true, &walking, FollowStyle::Smart, &options, dt);
            }
            let lean = rig.terrain_tilt.pitch();
            assert!(lean > 0.1, "uphill: {lean}");
            near(rig.turned_pitch(Surface, &options, from, dt), from);
            (rig, lean)
        };
        for look in [None, Some(LookButton::Left), Some(LookButton::Right)] {
            let (mut rig, lean) = on_a_hill();
            rig.look = look;
            let still = rig.turned_pitch(Surface, &options, from, dt);
            let (mut rig, _) = on_a_hill();
            rig.look = look;
            let dived = rig.turned_pitch(Submerged, &options, from, dt);
            if look.is_some() {
                near(still, from + lean);
                near(dived, five);
            } else {
                near(still, from);
                assert!(dived > from && dived < from + 0.01, "eased: {dived}");
            }
        }
    }

    /// A pivot held down comes back over two seconds, from just over where it was held
    /// (`0x607714`-`0x60775e`), and arming its target each frame does not disturb that.
    #[test]
    fn a_pivot_held_down_returns_over_two_seconds() {
        let mut g = PivotGlide::default();
        let dt = 1.0 / 60.0;
        g.advance(Some(1.8643), dt);
        g.hold_down(1.8643 - 0.1);
        assert_eq!(g.probe().0, 1.8643, "within the slack it stays");
        for _ in 0..30 {
            g.advance(Some(1.8643), dt);
            g.hold_down(1.6);
            assert!((g.probe().0 - (1.6 + CAM_RETURN_LEAD)).abs() < 1e-3);
        }
        let back = glide_run(&mut g, Some(1.8643), 2.1);
        let half = (1.6 + CAM_RETURN_LEAD + 1.8643) / 2.0;
        assert!((back[59] - half).abs() < 0.01, "half way: {}", back[59]);
        assert!(back[110] < 1.8643, "not there yet");
        assert_eq!(back.last(), Some(&1.8643));
    }

    #[test]
    fn the_arm_pulls_in_at_once_and_returns_over_two_seconds() {
        let mut arm = CollisionArm::at(6.0);
        assert_eq!(
            arm.step(6.0, 6.0, 0.01),
            6.0,
            "a clear cast sits at the zoom"
        );
        assert_eq!(
            arm.step(2.0, 6.0, 0.01),
            2.0,
            "a hit seats it the same frame"
        );
        let from = 2.0 + CAM_RETURN_LEAD;
        let at_half = arm.step(6.0, 6.0, CAM_RETURN_SECS / 2.0);
        assert!(
            (at_half - (from + 6.0) / 2.0).abs() < 1.0e-5,
            "halfway: {at_half}"
        );
        assert_eq!(arm.step(6.0, 6.0, CAM_RETURN_SECS / 2.0), 6.0, "landed");
        assert!(arm.arm_return.is_none(), "the return ends on landing");
    }

    /// First person reads the live distance (`0x5fe3a0`), strictly under 1.8315 yd: not a zoom still
    /// gliding in, and also an arm a wall holds that short (`0x6076fe`).
    #[test]
    fn first_person_is_the_live_distance_under_the_bound() {
        let mut rig = CameraControl::at_distance_for_test(FIRST_PERSON_DISTANCE);
        assert!(!rig.in_first_person(), "the bound itself is third person");
        rig.target_distance = 0.0;
        assert!(!rig.in_first_person(), "the glide has not got there");
        rig.distance = 1.8;
        assert!(rig.in_first_person());

        rig.distance = 6.0;
        rig.collision_arm.step(1.0, 6.0, 0.01);
        assert!(rig.in_first_person(), "a wall holds the camera at 1 yd");
        rig.collision_arm.step(6.0, 6.0, CAM_RETURN_SECS);
        assert!(!rig.in_first_person(), "clear of it, back at the zoom");

        // The pivot's height goes by the zoom asked for, whatever the arm (`0x6046b1`).
        assert!(rig.wants_first_person());
        rig.target_distance = FIRST_PERSON_DISTANCE;
        assert!(!rig.wants_first_person());
    }

    /// Stepping in frames lands where the one long step does: the span is seconds, not frames.
    #[test]
    fn the_return_runs_on_seconds_whatever_the_frame_rate() {
        let at = |frames: u32| {
            let mut arm = CollisionArm::at(6.0);
            arm.step(2.0, 6.0, 0.01);
            for _ in 0..frames {
                arm.step(6.0, 6.0, 0.5 / frames as f32);
            }
            arm.length
        };
        assert!((at(1) - at(120)).abs() < 1.0e-3, "{} vs {}", at(1), at(120));
    }

    /// A hit held on the arm keeps the camera at the hit, and the return starts when it clears.
    #[test]
    fn a_held_obstruction_restarts_the_return_until_it_clears() {
        let mut arm = CollisionArm::at(6.0);
        for _ in 0..1000 {
            assert_eq!(arm.step(3.0, 6.0, 0.01), 3.0, "held at the hit");
        }
        assert!(arm.length - 3.0 <= CAM_RETURN_LEAD * 2.0, "{}", arm.length);
        let first = arm.step(6.0, 6.0, 0.01);
        assert!(
            first - 3.0 < 2.0 * CAM_RETURN_LEAD,
            "no leap on clearing: {first}"
        );
    }

    /// A graze inside the slack clips the camera but starts no return.
    #[test]
    fn a_hit_inside_the_slack_starts_no_return() {
        let mut arm = CollisionArm::at(6.0);
        assert_eq!(arm.step(5.95, 6.0, 0.01), 5.95);
        assert!(arm.arm_return.is_none());
        assert_eq!(arm.step(6.0, 6.0, 0.01), 6.0, "back at once");
    }

    /// With no return in flight the arm is the zoom, with no lag; during one it aims at the live
    /// zoom, so a wheel move retargets it.
    #[test]
    fn the_arm_follows_the_live_zoom() {
        let mut arm = CollisionArm::at(6.0);
        assert_eq!(arm.step(20.0, 20.0, 0.01), 20.0, "a clear arm has no lag");
        arm.step(2.0, 20.0, 0.01);
        arm.step(9.0, 9.0, CAM_RETURN_SECS);
        assert_eq!(arm.length, 9.0, "the return lands on the zoom it finds");
    }

    /// A shapeshift glides the pivot both ways and never snaps: the far chain clamps back to the
    /// live value.
    #[test]
    fn a_shapeshift_glides_the_pivot_both_ways_and_never_snaps() {
        // Tauren → cat: the heights measured off a live probe run.
        let (tauren, cat) = (2.4659_f32, 1.0552_f32);
        let mut g = PivotGlide::default();
        assert_eq!(
            g.advance(Some(tauren), 1.0 / 60.0),
            tauren,
            "the first arm snaps"
        );

        for (from, to) in [(tauren, cat), (cat, tauren)] {
            let expected = (to - from).abs() / CAM_PIVOT_SMOOTH_SPEED;
            let frames = glide_run(&mut g, Some(to), expected * 2.0);
            assert!((frames.last().copied().unwrap() - to).abs() < CHANNEL_EPS);
            let arrived = frames
                .iter()
                .position(|h| (h - to).abs() < CHANNEL_EPS)
                .unwrap();
            let took = arrived as f32 / 60.0;
            assert!(
                (took - expected).abs() < 0.05,
                "|Δh| / 1.2 yd/s = {expected:.3} s, took {took:.3} s ({from} → {to})"
            );
            // No frame jumps: the biggest step is the cosine's midpoint rate, far under half of Δ.
            let biggest = frames
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0, f32::max);
            assert!(
                biggest < (to - from).abs() * 0.5,
                "the pivot must never teleport: biggest step {biggest} of Δ {}",
                (to - from).abs()
            );
        }
    }

    /// A model not yet resolved holds the channel (the reference skips the camera update while the
    /// preset is stale), so a display swap is a hold, then one glide.
    #[test]
    fn a_body_with_no_model_holds_the_pivot_instead_of_re_aiming_it() {
        let mut g = PivotGlide::default();
        g.advance(Some(2.4659), 1.0 / 60.0);
        let held = glide_run(&mut g, None, 0.5);
        assert!(
            held.iter().all(|h| *h == 2.4659),
            "no target ⇒ no motion (the model is still loading)"
        );
        // …and the glide that follows starts from where it held, not from a placeholder.
        let frames = glide_run(&mut g, Some(1.0552), 2.0);
        assert!(frames[0] < 2.4659 && frames[0] > 2.4);
    }

    /// Re-arming the same target every frame is a no-op.
    #[test]
    fn re_arming_the_same_target_every_frame_does_not_stretch_the_glide() {
        let mut g = PivotGlide::default();
        g.advance(Some(1.0), 1.0 / 60.0);
        let frames = glide_run(&mut g, Some(2.2), 2.0);
        assert!(
            (frames.last().copied().unwrap() - 2.2).abs() < CHANNEL_EPS,
            "a per-frame re-arm must still arrive"
        );
    }

    /// The pivot target is clamped to the reference's `[5/6, 15]` band.
    #[test]
    fn the_pivot_target_is_clamped_to_the_references_band() {
        let p = CameraPivot {
            height_local: 2.0,
            ..default()
        };
        assert_eq!(model_pivot_height(&p, 1.0), 2.0);
        assert_eq!(model_pivot_height(&p, 0.01), CAM_PIVOT_FLOOR);
        assert_eq!(model_pivot_height(&p, 100.0), CAM_PIVOT_CEIL);
    }

    /// A creature's pivot stops at `2.0278 − 1/6` yd whatever its height, a short one's at its own
    /// collision height less 1/6; the floor wins over a ceiling under it.
    #[test]
    fn a_tall_unit_frames_under_the_reference_ceiling() {
        let unit = pivot_ceiling(Some(6.0), false);
        assert!((unit - (2.027_777_7 - 1.0 / 6.0)).abs() < 1e-6);
        assert!(
            (clamp_pivot(4.48, unit) - unit).abs() < 1e-6,
            "the Demolisher's 4.48"
        );
        assert_eq!(clamp_pivot(1.59, unit), 1.59, "the Catapult's is under it");
        let short = pivot_ceiling(Some(1.5), false);
        assert!((short - (1.5 - 1.0 / 6.0)).abs() < 1e-6);
        // A player has no man-sized cap, only its own body's: a mounted one, a human male on foot,
        // and a gnome (1.056 at a model scale of 1.15) in a human's shape.
        for (h, pivot, want) in [
            (3.4, 1.9, 1.9),
            (2.031, 1.900_269_2, 2.031 - 1.0 / 6.0),
            (1.2144, 1.900_269_2, 1.2144 - 1.0 / 6.0),
        ] {
            let got = clamp_pivot(pivot, pivot_ceiling(Some(h), true));
            assert!((got - want).abs() < 1e-6, "{h}: {got}");
        }
        assert_eq!(pivot_ceiling(Some(0.1), false), CAM_PIVOT_CEIL);
        assert_eq!(clamp_pivot(0.2, 0.5), CAM_PIVOT_FLOOR);
    }

    /// A press charged `x`/`y` of the drag test's travel ([`CLICK_TRAVEL`]).
    fn press(x: f32, y: f32) -> PressGesture {
        PressGesture {
            drop: false,
            at: 0,
            travel: Vec2::new(x, y),
        }
    }

    /// Under 200 ms the reference ignores motion: flick the cursor onto a mob, click on arrival
    /// with the hand still moving, and it selects.
    #[test]
    fn a_fast_click_selects_however_far_the_mouse_swept() {
        // A whole screen's worth of sweep, far past the travel gate.
        let swept = press(900.0, 450.0);
        assert!(
            swept.is_click(199),
            "under 200 world, travel is not consulted"
        );
    }

    /// The turn a pointer step asks for, in degrees, at the default CVars: yaw and pitch each
    /// at its own rate (`0x6021a2`, `0x6021b5`).
    #[test]
    fn a_pixel_turns_the_camera_as_far_as_the_reference_does() {
        let d = LookConfig::default();
        for (px, yaw, pitch) in [(100.0, 22.5, 15.0), (200.0, 45.0, 30.0), (40.0, 9.0, 6.0)] {
            assert!((px * d.yaw_rate().to_degrees() - yaw).abs() < 1e-3);
            assert!((px * d.pitch_rate().to_degrees() - pitch).abs() < 1e-3);
        }
    }

    /// Each move-speed CVar scales its own axis alone, over the slider's range (90 to 270), and
    /// `mousespeed` scales both.
    #[test]
    fn each_move_speed_cvar_scales_its_own_axis() {
        let base = LookConfig::default();
        let near = |a: f32, b: f32| (a - b).abs() < 1e-8;
        for (speed, factor) in [(90.0_f32, 0.5_f32), (270.0, 1.5), (360.0, 2.0)] {
            let yaw = LookConfig {
                yaw_speed: speed,
                ..base
            };
            assert!(near(yaw.yaw_rate(), base.yaw_rate() * factor));
            assert_eq!(yaw.pitch_rate(), base.pitch_rate());
            let pitch = LookConfig {
                pitch_speed: speed * 0.5,
                ..base
            };
            assert!(near(pitch.pitch_rate(), base.pitch_rate() * factor));
            assert_eq!(pitch.yaw_rate(), base.yaw_rate());
        }
        for sensitivity in [*MOUSE_SPEED_RANGE.start(), *MOUSE_SPEED_RANGE.end()] {
            let at = LookConfig {
                sensitivity,
                ..base
            };
            assert!(near(at.yaw_rate(), base.yaw_rate() * sensitivity));
            assert!(near(at.pitch_rate(), base.pitch_rate() * sensitivity));
        }
    }

    /// The press is charged pointer pixels by the window's shape, not degrees: at 4:3 the limit of
    /// 8 is 10 pixels across and 13.3 down, and no camera speed moves it (`0x5fbaeb`, `0x5fbafd`).
    #[test]
    fn the_drag_test_counts_pixels_whatever_the_camera_speed() {
        let clicks = |size: Vec2, delta: Vec2, look: LookConfig| {
            let mut tests = WorldClickTests {
                left: Some(PressGesture::new(0)),
                right: None,
            };
            charge_click_tests(&mut tests, delta, look, size);
            tests.left.unwrap().is_click(500)
        };
        let fast = LookConfig {
            yaw_speed: 270.0,
            pitch_speed: 135.0,
            ..LookConfig::default()
        };
        for look in [LookConfig::default(), fast] {
            let four_three = Vec2::new(1024.0, 768.0);
            assert!(clicks(four_three, Vec2::new(-9.0, 13.0), look));
            assert!(!clicks(four_three, Vec2::new(11.0, 0.0), look));
            assert!(!clicks(four_three, Vec2::new(0.0, -14.0), look));
            let wide = Vec2::new(1920.0, 1080.0);
            assert!(clicks(wide, Vec2::new(9.0, 16.0), look));
            assert!(!clicks(wide, Vec2::new(10.0, 0.0), look));
            assert!(!clicks(wide, Vec2::new(0.0, 17.0), look));
        }
    }

    /// After a sticky camera stop no edge arms a return (`0x5fff40` answers 0 under the camera's
    /// `0x20`), until a look ends without the flag.
    #[test]
    fn a_sticky_stop_keeps_the_camera_where_the_drag_left_it() {
        const OFFSET: f32 = std::f32::consts::FRAC_PI_2;
        let cfg = FollowConfig {
            style: FollowStyle::Always,
            tracking_style: FollowStyle::Always,
            yaw_speed: FOLLOW_SPEED_DEFAULT,
            ..Default::default()
        };
        let run = |rig: &mut FollowRig, words: &[u32]| {
            let mut yaw = OFFSET;
            for &command in words.iter().flat_map(|w| std::iter::repeat_n(w, 240)) {
                let input = FollowInput {
                    cfg,
                    face_yaw: 0.0,
                    command,
                };
                if let Some(y) = rig.advance(&input, yaw, None, 1.0 / 120.0, false) {
                    yaw = y;
                }
            }
            yaw
        };
        let mut rig = FollowRig {
            sticky: true,
            ..Default::default()
        };
        assert_eq!(
            run(&mut rig, &[follow_cmd::LEFT_MOUSE, 0, follow_cmd::FORWARD]),
            OFFSET,
            "the release and a W edge arm nothing"
        );
        rig.sticky = false;
        assert!(
            run(&mut rig, &[follow_cmd::LEFT_MOUSE, 0]).abs() < 1.0e-4,
            "a plain release returns it"
        );
    }

    /// The auto-follow: edge-armed, then unattended, a cosine over `|Δ| / rate × factor` clamped to
    /// [0.1 s, 2.0 s]; Smart's `Idle` and `Stop` rows cancel.
    #[test]
    fn the_auto_follow_is_armed_by_an_input_edge_and_eases_home() {
        const DT: f32 = 1.0 / 120.0;
        // A quarter turn of orbit offset, left there by a drag.
        const OFFSET: f32 = std::f32::consts::FRAC_PI_2;

        fn cfg(style: FollowStyle) -> FollowConfig {
            FollowConfig {
                style,
                tracking_style: style,
                yaw_speed: FOLLOW_SPEED_DEFAULT,
                ..Default::default()
            }
        }
        /// Run `secs` of frames at a fixed input word; returns the camera yaw it ends on.
        fn run(rig: &mut FollowRig, cfg: FollowConfig, word: u32, cam_yaw: f32, secs: f32) -> f32 {
            let mut yaw = cam_yaw;
            for _ in 0..((secs / DT).round() as i32).max(0) {
                let input = FollowInput {
                    cfg,
                    face_yaw: 0.0,
                    command: word,
                };
                if let Some(y) = rig.advance(&input, yaw, None, DT, false) {
                    yaw = y;
                }
            }
            yaw
        }

        // ── Smart: standing still nothing happens; the W edge returns it in |Δ|/180°/s = 0.5 s.
        let mut rig = FollowRig::default();
        let c = cfg(FollowStyle::Smart);
        let parked = run(&mut rig, c, 0, OFFSET, 1.0);
        assert_eq!(
            parked, OFFSET,
            "Smart standing still leaves the camera alone"
        );
        let half = run(&mut rig, c, follow_cmd::FORWARD, parked, 0.25);
        assert!(
            half < OFFSET * 0.75 && half > OFFSET * 0.25,
            "mid-swing, eased: {half}"
        );
        let home = run(&mut rig, c, follow_cmd::FORWARD, half, 0.3);
        assert!(home.abs() < 1.0e-4, "arrived behind the character: {home}");
        let still_home = run(&mut rig, c, follow_cmd::FORWARD, home + 0.4, 1.0);
        assert_eq!(
            still_home,
            home + 0.4,
            "a HELD key re-arms nothing: only edges arm"
        );

        // ── Smart: releasing W (an edge into Stop) cancels, so a nudge while stopping stays.
        let mut rig = FollowRig::default();
        let held = run(&mut rig, c, follow_cmd::FORWARD, 0.0, 0.1);
        let released = run(&mut rig, c, 0, held + OFFSET, 0.5);
        assert_eq!(released, held + OFFSET, "Stop is a cancel under Smart");

        // ── Always arms on that same Idle edge, the one row where the two styles differ.
        let mut rig = FollowRig::default();
        let a = cfg(FollowStyle::Always);
        let held = run(&mut rig, a, follow_cmd::FORWARD, 0.0, 0.1);
        let returned = run(&mut rig, a, 0, held + OFFSET, 1.0);
        assert!(
            returned.abs() < 1.0e-4,
            "Always returns even from a standstill: {returned}"
        );

        // ── Never is inert, edge or no edge.
        let mut rig = FollowRig::default();
        let n = cfg(FollowStyle::Never);
        let _ = run(&mut rig, n, 0, OFFSET, 0.1);
        assert_eq!(
            run(&mut rig, n, follow_cmd::FORWARD, OFFSET, 2.0),
            OFFSET,
            "Never never arms"
        );

        // ── The duration floor: 5° at 180°/s is 0.028 s, but the 0.1 s minimum holds.
        let mut rig = FollowRig::default();
        let small = 5.0_f32.to_radians();
        let _ = run(&mut rig, c, 0, small, DT);
        let mid = run(&mut rig, c, follow_cmd::FORWARD, small, 0.05);
        assert!(
            mid.abs() > 1.0e-4,
            "the 0.1 s floor is doing the work: {mid}"
        );
        assert!(run(&mut rig, c, follow_cmd::FORWARD, mid, 0.06).abs() < 1.0e-4);

        // ── Track: Smart waits 0.4 s, then a factor-10 return the 2 s ceiling caps.
        let mut rig = FollowRig::default();
        let _ = run(&mut rig, c, 0, OFFSET, DT);
        let delayed = run(&mut rig, c, follow_cmd::TRACK, OFFSET, 0.3);
        assert_eq!(delayed, OFFSET, "nothing moves inside the 0.4 s delay");
        let crawling = run(&mut rig, c, follow_cmd::TRACK, delayed, 0.6);
        assert!(
            crawling > OFFSET * 0.5,
            "a factor-10 return is a crawl, not a swing: {crawling}"
        );
        assert!(
            run(&mut rig, c, follow_cmd::TRACK, crawling, 2.0).abs() < 1.0e-4,
            "and it does arrive, inside the 2 s cap"
        );

        // ── A held drag freezes the channel outright: the hand owns the camera.
        let mut rig = FollowRig::default();
        let input = FollowInput {
            cfg: c,
            face_yaw: 0.0,
            command: follow_cmd::FORWARD,
        };
        assert!(rig.advance(&input, OFFSET, None, DT, true).is_none());
        assert!(rig.advance(&input, OFFSET, None, DT, true).is_none());

        // ── Entering the drag cancels the swing in flight until the next edge.
        let mut rig = FollowRig::default();
        let _ = run(&mut rig, c, 0, OFFSET, DT);
        let mid = run(&mut rig, c, follow_cmd::FORWARD, OFFSET, 0.1);
        assert!(mid < OFFSET && mid > 0.0, "mid-swing: {mid}");
        let dragging = FollowInput {
            cfg: c,
            face_yaw: 0.0,
            command: follow_cmd::FORWARD | follow_cmd::LEFT_MOUSE,
        };
        assert!(rig.advance(&dragging, mid, None, DT, true).is_none());
        // The word is unchanged from the drag frame's, so nothing re-arms on its own…
        let parked = {
            let mut yaw = mid;
            for _ in 0..120 {
                let input = FollowInput {
                    cfg: c,
                    face_yaw: 0.0,
                    command: follow_cmd::FORWARD | follow_cmd::LEFT_MOUSE,
                };
                if let Some(y) = rig.advance(&input, yaw, None, DT, false) {
                    yaw = y;
                }
            }
            yaw
        };
        assert_eq!(parked, mid, "the cancelled transition does not resume");
        assert!(
            run(&mut rig, c, follow_cmd::FORWARD, parked, 1.0).abs() < 1.0e-4,
            "the release edge arms a fresh return"
        );
    }

    /// A camera with the pitch return, stepped as the seat does it: the turn's channel, then the
    /// arm. Degrees are the reference's, down-positive; the yaw is the offset from the facing.
    struct Returning {
        rig: CameraControl,
        cfg: FollowConfig,
        pitch: f32,
        yaw: f32,
        flags: crate::creature_anim::move_flags::MoveFlags,
        looking: bool,
        rate: f32,
    }

    impl Returning {
        const DT: f32 = 0.001;

        fn new(style: FollowStyle, down: f32) -> Self {
            Self {
                rig: CameraControl::default(),
                cfg: FollowConfig {
                    style,
                    tracking_style: style,
                    ..default()
                },
                pitch: -down.to_radians(),
                yaw: 0.0,
                flags: default(),
                looking: false,
                rate: 45.0_f32.to_radians(),
            }
        }

        fn run(&mut self, command: u32, secs: f32) -> &mut Self {
            for _ in 0..(secs / Self::DT).round() as u32 {
                let options = super::super::camera_dynamics::CameraOptions::default();
                self.pitch = self.rig.turned_pitch(
                    super::super::camera_water::WaterBand::Clear,
                    &options,
                    self.pitch,
                    Self::DT,
                );
                let input = FollowInput {
                    cfg: self.cfg,
                    face_yaw: 0.0,
                    command,
                };
                let pitch = PitchReturn {
                    turn: &mut self.rig.dive_tilt,
                    pitch: &mut self.pitch,
                    rate: self.rate,
                    afloat: self.flags.intersects(mf::SWIMMING | mf::FLYING),
                };
                if let Some(yaw) =
                    self.rig
                        .follow
                        .advance(&input, self.yaw, Some(pitch), Self::DT, self.looking)
                {
                    self.yaw = yaw;
                }
            }
            self
        }

        /// A standing frame, then `secs` of running forward.
        fn go(&mut self, secs: f32) -> &mut Self {
            self.run(0, Self::DT).run(follow_cmd::FORWARD, secs)
        }

        fn down(&self) -> f32 {
            -self.pitch.to_degrees()
        }
    }

    fn degrees_near(got: f32, want: f32) {
        assert!((got - want).abs() < 0.15, "{got} for {want}");
    }

    /// `0x602a8c`-`0x602b3d`: a pitch past 0 or 30 degrees down eases to the limit it crossed, at
    /// 45 degrees a second on the cosine step.
    #[test]
    fn a_steep_or_raised_camera_returns_to_the_limit_it_crossed() {
        for (from, to) in [(60.0, 30.0), (-20.0, 0.0), (89.0, 30.0)] {
            let secs = f32::abs(from - to) / 45.0;
            let mut cam = Returning::new(FollowStyle::Smarter, from);
            degrees_near(cam.go(secs / 2.0).down(), (from + to) / 2.0);
            degrees_near(cam.run(follow_cmd::FORWARD, secs / 2.0 + 0.01).down(), to);
            let landed = cam.pitch;
            cam.run(0, 0.5).run(follow_cmd::FORWARD, 0.5);
            assert_eq!(cam.pitch, landed, "on the limit is inside it");
        }
        // The limits are the CVars', and the speed `cameraPitchSmoothSpeed`'s.
        let mut cam = Returning::new(FollowStyle::Smarter, 60.0);
        (cam.cfg.pitch_min, cam.cfg.pitch_max) = (-5.0, 45.0);
        cam.rate = 15.0_f32.to_radians();
        degrees_near(cam.go(0.5).down(), 52.5);
        degrees_near(cam.run(follow_cmd::FORWARD, 0.51).down(), 45.0);
    }

    #[test]
    fn a_pitch_inside_the_limits_never_moves() {
        for style in [
            FollowStyle::Never,
            FollowStyle::Smart,
            FollowStyle::Always,
            FollowStyle::Spline,
            FollowStyle::Smarter,
        ] {
            for down in [0.0, 10.0, 20.0, 30.0] {
                let mut cam = Returning::new(style, down);
                cam.yaw = 1.0;
                let at = cam.pitch;
                cam.go(1.0).run(0, 1.0).run(follow_cmd::TURN_LEFT, 1.0);
                cam.run(follow_cmd::TRACK, 3.0);
                assert_eq!(cam.pitch, at, "{style:?} at {down}");
            }
        }
    }

    /// `0x5ffeb0`: no pitch return in mouse-look, swimming or flying, or with `cameraSmoothPitch`
    /// off; `0x5fff40` arms none after a sticky stop or on a saved view.
    #[test]
    fn the_pitch_return_has_its_own_gates() {
        type Gate = fn(&mut Returning);
        let gates: [(&str, Gate); 6] = [
            ("mouse-look", |c| c.looking = true),
            ("swimming", |c| c.flags = mf::SWIMMING),
            ("flying", |c| c.flags = mf::FLYING),
            ("cameraSmoothPitch 0", |c| c.cfg.smooth_pitch = false),
            ("sticky", |c| c.rig.follow.sticky = true),
            ("a saved view", |c| c.rig.follow.holds_view = true),
        ];
        for (name, gate) in gates {
            let mut cam = Returning::new(FollowStyle::Smarter, 60.0);
            gate(&mut cam);
            let at = cam.pitch;
            cam.go(2.0);
            assert_eq!(cam.pitch, at, "{name}");
        }
        // Right mouse held while running: the word's bit with the look.
        let mut cam = Returning::new(FollowStyle::Smarter, 60.0);
        cam.looking = true;
        let at = cam.pitch;
        cam.go(1.0)
            .run(follow_cmd::FORWARD | follow_cmd::RIGHT_MOUSE, 1.0)
            .run(follow_cmd::RIGHT_MOUSE, 1.0);
        assert_eq!(cam.pitch, at);
    }

    /// The styles' factors: Smart keeps the pitch and returns the yaw, Always returns both from a
    /// standstill too, Smarter only while driven, and stopping ends its ease where it is.
    #[test]
    fn each_style_returns_its_own_channels() {
        let release = |style| {
            let mut cam = Returning::new(style, 60.0);
            cam.yaw = 1.0;
            cam.run(follow_cmd::LEFT_MOUSE, 0.01).run(0, 2.0);
            (cam.down(), cam.yaw)
        };
        for style in [FollowStyle::Smarter, FollowStyle::Smart, FollowStyle::Never] {
            let (down, yaw) = release(style);
            degrees_near(down, 60.0);
            assert_eq!(yaw, 1.0, "{style:?} standing");
        }
        for style in [FollowStyle::Always, FollowStyle::Spline] {
            let (down, yaw) = release(style);
            degrees_near(down, 30.0);
            assert!(yaw.abs() < 1e-4, "{style:?} standing");
        }

        let mut smart = Returning::new(FollowStyle::Smart, 60.0);
        smart.yaw = 1.0;
        degrees_near(smart.go(2.0).down(), 60.0);
        assert!(smart.yaw.abs() < 1e-4);

        let mut cam = Returning::new(FollowStyle::Smarter, 60.0);
        degrees_near(cam.go(0.333).down(), 45.0);
        let stopped = cam.run(0, 0.001).pitch;
        assert_eq!(cam.run(0, 1.0).pitch, stopped, "stopped midway");
        // A new run arms again, and a look's start ends it (`0x601ff0`).
        cam.run(follow_cmd::FORWARD, 0.1);
        assert!(cam.pitch > stopped);
        cam.rig.dive_tilt.stop();
        cam.looking = true;
        let parked = cam.pitch;
        assert_eq!(cam.run(follow_cmd::FORWARD, 1.0).pitch, parked);
    }

    /// `0x602bb5`-`0x602d9d`: the channels armed together take the longer duration, held within
    /// 0.1 and 2 s, and end together.
    #[test]
    fn pitch_and_yaw_armed_together_end_together() {
        // `(pitch down, yaw degrees, seconds)`: the yaw's is longer, then the pitch's.
        for (down, yaw, secs) in [(45.0, 90.0, 0.5_f32), (60.0, 9.0, 30.0 / 45.0)] {
            let mut cam = Returning::new(FollowStyle::Smarter, down);
            cam.yaw = f32::to_radians(yaw);
            cam.go(secs - 0.05);
            assert!(cam.down() > 30.05, "pitch early: {}", cam.down());
            assert!(cam.yaw > 0.0005, "yaw early: {}", cam.yaw);
            cam.run(follow_cmd::FORWARD, 0.052);
            assert_eq!(cam.yaw, 0.0);
            degrees_near(cam.down(), 30.0);
        }
        // With `cameraSmoothYaw` 0 the yaw stays and the pitch takes its own time.
        let mut cam = Returning::new(FollowStyle::Smarter, 45.0);
        cam.cfg.smooth_yaw = false;
        cam.yaw = 1.5;
        degrees_near(cam.go(0.335).down(), 30.0);
        assert_eq!(cam.yaw, 1.5);
        // The limits are the CVars': 15 degrees in the least time, 59 in the most.
        for (down, min, max, secs) in [(45.0, 1.0, 2.0, 1.0), (89.0, 0.1, 0.4, 0.4)] {
            let mut cam = Returning::new(FollowStyle::Smarter, down);
            (cam.cfg.time_min, cam.cfg.time_max) = (min, max);
            degrees_near(cam.go(secs / 2.0).down(), (down + 30.0) / 2.0);
            degrees_near(cam.run(follow_cmd::FORWARD, secs / 2.0 + 0.01).down(), 30.0);
        }
        // Under tracking, the ceiling: 59 degrees at a factor of 10 lasts 2 s.
        let mut cam = Returning::new(FollowStyle::Smarter, 89.0);
        cam.run(0, 0.001).run(follow_cmd::TRACK, 1.4);
        degrees_near(cam.down(), 59.5);
        degrees_near(cam.run(follow_cmd::TRACK, 1.01).down(), 30.0);
    }

    /// A right-click the UI took (a Who-list row) sets no mouse bit in the camera's command word,
    /// so it cannot arm Smart's `Turn` row, an immediate return; pinned from the latch to the row.
    #[test]
    fn a_press_the_ui_ate_never_reaches_the_camera_command_word() {
        let word = |world_press: bool| {
            let mut rig = CameraControl::default();
            let mut buttons = ButtonInput::<MouseButton>::default();
            buttons.press(MouseButton::Right);
            rig.world_mouse.update(&buttons, world_press);
            super::super::input::look_input(
                &crate::bindings::BindingsState::default(),
                &super::super::Player::default(),
                &rig,
            )
            .follow_command
        };
        let classify = |command| {
            FollowInput {
                cfg: FollowConfig::default(),
                face_yaw: 0.0,
                command,
            }
            .state(false)
        };

        // The press landed on a UI row.
        assert_eq!(word(false), 0, "a captured press sets no mouse bit");
        assert_eq!(classify(word(false)), FollowState::Idle);
        assert_eq!(
            SmoothRows::default().armed(FollowStyle::Smart, FollowState::Idle, VIEW_YAW),
            (0.0, 0.0),
            "and Idle is the row that arms nothing — the swing has no source"
        );

        // The control that must not change: the same press in the world still turns.
        assert_eq!(word(true), follow_cmd::RIGHT_MOUSE);
        assert_eq!(classify(word(true)), FollowState::Turn);
        assert_eq!(
            SmoothRows::default().armed(FollowStyle::Smart, FollowState::Turn, VIEW_YAW),
            (0.0, 1.0)
        );
    }

    /// A button is claimed at its down edge and held to its own release, so the UI arriving under
    /// the locked cursor cannot drop it; a chord's second button joins the held gesture.
    #[test]
    fn the_world_holds_a_button_from_its_press_to_its_release() {
        let mut rig = CameraControl::default();
        let mut buttons = ButtonInput::<MouseButton>::default();

        // Pressed over a UI row: never claimed, and no amount of later frames claims it.
        buttons.press(MouseButton::Right);
        rig.world_mouse.update(&buttons, false);
        assert!(!rig.world_mouse.held(LookButton::Right));
        buttons.clear();
        rig.world_mouse.update(&buttons, true);
        assert!(
            !rig.world_mouse.held(LookButton::Right),
            "a press the UI ate is never handed back mid-hold"
        );
        buttons.release(MouseButton::Right);
        buttons.clear();

        // Pressed in the world: claimed, and it survives the UI arriving under the locked cursor.
        buttons.press(MouseButton::Right);
        rig.world_mouse.update(&buttons, true);
        assert!(rig.world_mouse.held(LookButton::Right));
        buttons.clear();
        rig.world_mouse.update(&buttons, false);
        assert!(rig.world_mouse.held(LookButton::Right));

        // The chord's second button joins the gesture the world already holds…
        buttons.press(MouseButton::Left);
        rig.world_mouse.update(&buttons, true);
        assert!(
            rig.world_mouse.both(),
            "both primaries = the both-button run"
        );

        // …and the release ends it, including a cover's synthetic one (emptied button planes).
        buttons = ButtonInput::<MouseButton>::default();
        rig.world_mouse.update(&buttons, false);
        assert!(!rig.world_mouse.both());
        assert!(!rig.world_mouse.held(LookButton::Right));
        assert!(!rig.world_mouse.held(LookButton::Left));
    }

    /// A right mouse-down in the world ends repair mode inside its message, the world frame's hook
    /// (`0x51fb00` at `0x4f6c34`, `0x616270` at `0x51fb4b`); a press the world frame did not get
    /// leaves it standing and arms no world button. The hook never tests the cursor: a press that
    /// reaches it with a payload held (the world frame holding the capture, past the game UI's
    /// filter) runs it whole. Whose a press is, the input pass's own tests ask.
    #[test]
    fn a_right_press_in_the_world_ends_repair_mode_and_one_on_the_ui_does_not() {
        use benilla_ui::script::{MerchantState, UiScript};
        use bevy::math::DVec2;

        // One right press with repair mode armed; returns whether repair mode survived it and
        // whether the world took the button down.
        let press = |owned: bool, payload_held: bool| {
            let mut world = World::new();
            world.init_resource::<ButtonInput<MouseButton>>();
            world.init_resource::<CameraControl>();
            world.spawn((
                Camera::default(),
                FlyCam {
                    yaw: 0.0,
                    pitch: 0.0,
                    speed: 0.0,
                },
            ));
            let mut window = Window::default();
            window.set_physical_cursor_position(Some(DVec2::new(100.0, 100.0)));
            world.spawn((window, PrimaryWindow));
            let mut script = UiScript::new().unwrap();
            script.set_merchant(Some(MerchantState {
                can_repair: true,
                ..MerchantState::default()
            }));
            script.run("ShowRepairCursor()").unwrap();
            assert!(script.repair_mode(), "the repair vendor arms repair mode");
            if payload_held {
                script.set_cursor_for_test(benilla_ui::script::CursorPayload::Money(
                    benilla_ui::script::CursorMoney { copper: 5 },
                ));
            }
            world.insert_non_send_resource(script);

            world_button(&mut world, MouseButton::Right, true, owned);
            (
                world.non_send_resource::<UiScript>().repair_mode(),
                world
                    .resource::<CameraControl>()
                    .world_mouse
                    .held(LookButton::Right),
            )
        };

        assert_eq!(
            press(true, false),
            (false, true),
            "a right press in the world ends repair mode"
        );
        assert_eq!(
            press(false, false),
            (true, false),
            "a right press on a UI frame never reaches the world's hook"
        );
        assert_eq!(
            press(true, true),
            (false, true),
            "the hook runs whole with a payload held"
        );
    }

    /// The classifier reads the camera's command word, not the character's velocity, and its
    /// priority order decides when several states hold.
    #[test]
    fn the_follow_state_reads_the_camera_input_word_not_the_character() {
        let state = |command: u32, stopping: bool| {
            FollowInput {
                cfg: FollowConfig::default(),
                face_yaw: 0.0,
                command,
            }
            .state(stopping)
        };
        assert_eq!(state(0, false), FollowState::Idle);
        assert_eq!(state(0, true), FollowState::Stop);
        assert_eq!(state(follow_cmd::RIGHT_MOUSE, false), FollowState::Turn);
        assert_eq!(
            state(follow_cmd::RIGHT_MOUSE | follow_cmd::TURN_LEFT, false),
            FollowState::Turn,
            "Turn outranks the Strafe its own condition also satisfies"
        );
        assert_eq!(state(follow_cmd::STRAFE_LEFT, false), FollowState::Strafe);
        assert_eq!(
            state(follow_cmd::RIGHT_MOUSE | follow_cmd::LEFT_MOUSE, false),
            FollowState::Turn,
            "both buttons satisfy Move, but Turn outranks it"
        );
        assert_eq!(state(follow_cmd::LEFT_MOUSE, false), FollowState::Idle);
        assert_eq!(state(follow_cmd::AUTORUN, false), FollowState::Move);
        assert_eq!(state(follow_cmd::TRACK, false), FollowState::Track);
        assert_eq!(state(follow_cmd::TRACK_TURN, false), FollowState::Track);
        assert_eq!(
            state(follow_cmd::TRACK | follow_cmd::TRACK_AS_MOVE, false),
            FollowState::Move,
        );
        assert_eq!(
            state(follow_cmd::TRACK_TURN | follow_cmd::TRACK_AS_MOVE, false),
            FollowState::Move,
        );
        assert_eq!(state(follow_cmd::TRACK_AS_MOVE, false), FollowState::Idle);
        assert_eq!(
            state(follow_cmd::TRACK | follow_cmd::FORWARD, false),
            FollowState::Move,
            "Move outranks Track"
        );
        assert_eq!(
            state(follow_cmd::FEAR | follow_cmd::FORWARD, false),
            FollowState::Fear,
            "Fear outranks everything"
        );
        // …and the tracking style selects whenever Track or Fear is present.
        let mixed = FollowInput {
            cfg: FollowConfig {
                style: FollowStyle::Never,
                tracking_style: FollowStyle::Always,
                yaw_speed: FOLLOW_SPEED_DEFAULT,
                ..Default::default()
            },
            face_yaw: 0.0,
            command: follow_cmd::TRACK | follow_cmd::FORWARD,
        };
        assert_eq!(mixed.style(), FollowStyle::Always);
        assert_eq!(mixed.state(false), FollowState::Move);
    }

    /// The CVar is the tables' row index (`0xad1b94`); past them nothing returns.
    #[test]
    fn the_follow_style_is_the_tables_row_index() {
        for (v, style) in [
            (0.0, FollowStyle::Never),
            (1.0, FollowStyle::Smart),
            (2.0, FollowStyle::Always),
            (3.0, FollowStyle::Spline),
            (4.0, FollowStyle::Smarter),
            // The validator's upper bound, past the tables.
            (5.0, FollowStyle::Never),
            // What it refuses: the default.
            (-1.0, FollowStyle::Smarter),
            (9.0, FollowStyle::Smarter),
        ] {
            assert_eq!(FollowStyle::from_cvar(v), style, "{v}");
        }
        assert_eq!(FollowStyle::default(), FollowStyle::Smarter);
        assert_eq!(FollowStyle::default().cvar(), "4");
    }

    /// Between 200 and 800 ms the travel gate applies per axis ([`CLICK_TRAVEL`]).
    #[test]
    fn between_the_windows_a_steady_hand_still_clicks_but_a_drag_does_not() {
        assert!(press(7.9, 7.9).is_click(500), "inside both travel gates");
        assert!(!press(8.1, 0.0).is_click(500), "x alone spends the budget");
        assert!(!press(0.0, 8.1).is_click(500), "y alone spends it too");
        // Exactly at the limit is a drag (`0x5f9622`, `0x5f962c`).
        assert!(!press(8.0, 0.0).is_click(500), "the x gate is exclusive");
        assert!(!press(0.0, 8.0).is_click(500), "the y gate is exclusive");
    }

    /// The drag test's gap is signed (`0x5f9609`-`0x5f9611`): a release stamped ahead of its
    /// press is inside both windows, a click, where an unsigned gap reads a hold of four billion
    /// ms.
    #[test]
    fn a_release_stamped_before_its_press_is_a_click() {
        let early = PressGesture::new(1000);
        assert!(early.is_click(990));
    }

    /// The 800 ms ceiling is absolute: a long hold is never a click, so a deliberate orbit does not
    /// retarget what it started on.
    #[test]
    fn a_long_hold_is_never_a_click_however_still() {
        let motionless = press(0.0, 0.0);
        assert!(motionless.is_click(799), "just inside the ceiling");
        assert!(!motionless.is_click(800), "the ceiling is exclusive");
        assert!(
            !motionless.is_click(5000),
            "a long motionless hold is a drag"
        );
    }

    /// The self fade reaches the avatar's billboard cards (the night-elf eye glow) through their
    /// anchors, and only its own: every brazier in the zone is a card too.
    #[test]
    fn self_fade_reaches_the_avatars_billboard_cards_and_no_others() {
        let info = BillboardInfo {
            bone: 0,
            pivot: Vec3::new(0.0, 2.14, 0.0), // the eye-glow bone, head height
            kind: BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: vec![],
        };
        let mut app = App::new();
        app.init_resource::<CameraControl>();
        app.init_resource::<benilla_world::interior::InteriorReauthor>();
        // The water-plane twin map the feather composes with, empty in a fixture.
        app.init_resource::<benilla_world::model_render::FarSideTwins>();
        app.add_systems(Update, apply_self_model_fade);

        // The avatar: root -> joint (the eye-glow bone). Its card follows the joint.
        let avatar = app.world_mut().spawn(Embodied).id();
        let joint = app.world_mut().spawn(Transform::default()).id();
        app.world_mut().entity_mut(avatar).add_child(joint);
        let eye_glow = app
            .world_mut()
            .spawn((
                BillboardCard::following_joint(&info, joint),
                MeshTag(alpha_bits(1.0)),
            ))
            .id();
        // A brazier across the square: same mechanism, another model entirely.
        let brazier_anchor = app.world_mut().spawn(Transform::default()).id();
        let brazier = app
            .world_mut()
            .spawn((
                BillboardCard::following(&info, brazier_anchor),
                MeshTag(alpha_bits(1.0)),
            ))
            .id();

        let tag_of = |app: &App, e: Entity| app.world().entity(e).get::<MeshTag>().unwrap().0;

        app.world_mut()
            .resource_mut::<CameraControl>()
            .self_fade_alpha = 0.5;
        app.update();
        assert_eq!(
            tag_of(&app, eye_glow),
            alpha_bits(0.5),
            "the avatar's card feathers with the body"
        );
        assert_eq!(
            tag_of(&app, brazier),
            alpha_bits(1.0),
            "another model's card is untouched by the player's zoom"
        );

        // First person: the additive compose (`out_rgb *= faded_alpha`) takes it to black.
        app.world_mut()
            .resource_mut::<CameraControl>()
            .self_fade_alpha = 0.0;
        app.update();
        assert_eq!(tag_of(&app, eye_glow), alpha_bits(0.0));

        app.world_mut()
            .resource_mut::<CameraControl>()
            .self_fade_alpha = 1.0;
        app.update();
        assert_eq!(
            tag_of(&app, eye_glow),
            alpha_bits(1.0),
            "the release edge restores the card, like the body parts"
        );
    }

    /// A right click's release clears the turn channel (`0x5fa524`) before its default action
    /// walks (`0x5fa68d`): the auto-move cancel reads the channel, not the look session the
    /// controller ends later in the frame, so the walk the click arms stands; a held channel
    /// cancels.
    #[test]
    fn the_auto_move_cancel_reads_the_turn_channel_not_the_ending_look() {
        use bevy::ecs::system::RunSystemOnce;
        for held in [false, true] {
            let mut world = World::new();
            let mut buttons = ButtonInput::<MouseButton>::default();
            if held {
                buttons.press(MouseButton::Right);
            }
            let mut rig = CameraControl {
                look: Some(LookButton::Right),
                ..CameraControl::default()
            };
            rig.world_mouse.held[LookButton::Right as usize] = true;
            rig.world_mouse.update(&buttons, true);
            buttons.clear();
            world.insert_resource(buttons);
            world.insert_resource(rig);
            world.init_resource::<crate::bindings::BindingsState>();
            world.init_resource::<super::super::view_subject::ViewSubject>();
            world.init_resource::<super::super::Player>();
            let cancels = world
                .run_system_once(
                    |input: super::super::follow::FollowInput,
                     player: Res<super::super::Player>| {
                        input.level_cancels(&player)
                    },
                )
                .unwrap();
            assert_eq!(cancels, held, "right button held {held}");
        }
    }
}
