//! One vehicle camera's position and facing (`0x759d80`, `0x75a1c0`): held at its start through a
//! pre-delay (states 1 and 4), moved to its end by the transition's progress (2 and 5), on its end
//! once seated (3). A seat's chase rates (columns 53-54) spring the end towards its target at
//! stiffness `20 / rate`, and a seat with flagsB `0x20000` entering or `0x40000` exiting springs
//! the transition itself, stiffer as it closes, landing at progress 1.

use bevy::prelude::*;

use benilla_formats::VehicleSeatRec;

/// The smallest chase rate that chases (`0x759e7c`).
const CHASE_FLOOR: f32 = 0.0001;

/// The progress at and past which a spring transition lands on its end (`0x75a0a9`).
const LANDED: f32 = 0.999_999;

/// The frame a camera's start and chases are kept in: a unit's position alone, a GameObject's
/// whole pose (`0x759b50`, `0x759bd0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Frame {
    pub(super) at: Vec3,
    pub(super) rot: Quat,
}

impl Frame {
    fn raw(&self, world: Vec3) -> Vec3 {
        self.rot.inverse() * (world - self.at)
    }

    fn world(&self, raw: Vec3) -> Vec3 {
        self.rot * raw + self.at
    }
}

/// The world as a frame.
const WORLD: Frame = Frame {
    at: Vec3::ZERO,
    rot: Quat::IDENTITY,
};

/// The critically damped chase's damping for `stiffness · dt`, a Padé form of `e^-x`.
fn damping(x: f32) -> f32 {
    1.0 / (x + x * x * x * 0.235 + x * x * 0.48 + 1.0)
}

/// A point chasing its target (`0x6ff4c0`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Chaser {
    pub(super) pos: Vec3,
    vel: Vec3,
}

impl Chaser {
    fn snap(&mut self, to: Vec3) {
        self.pos = to;
        self.vel = Vec3::ZERO;
    }

    fn chase(&mut self, target: Vec3, stiffness: f32, dt: f32) {
        let d = damping(stiffness * dt);
        let off = self.pos - target;
        let step = (off * stiffness + self.vel) * dt;
        self.pos = (off + step) * d + target;
        self.vel = (self.vel - step * stiffness) * d;
    }
}

/// An angle chasing its target (`0x7160b0`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ChaseAngle {
    pub(super) value: f32,
    vel: f32,
}

impl ChaseAngle {
    /// At rest at `value`.
    pub(super) fn at(value: f32) -> Self {
        Self { value, vel: 0.0 }
    }

    fn snap(&mut self, to: f32) {
        self.value = to;
        self.vel = 0.0;
    }

    pub(super) fn chase(&mut self, target: f32, rate: f32, dt: f32) {
        let d = damping(rate * dt);
        let off = self.value - target;
        let step = dt * (off * rate + self.vel);
        self.value = (off + step) * d + target;
        self.vel = (self.vel - rate * step) * d;
    }
}

/// `angle` moved by whole turns to within half a turn of `near`.
fn unwrap_near(mut angle: f32, near: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    while angle + PI < near {
        angle += TAU;
    }
    while angle - PI > near {
        angle -= TAU;
    }
    angle
}

/// A spring transition's stiffness at `progress` over `duration` seconds (`0x75a10e`).
fn spring_rate(progress: f32, duration: f32) -> f32 {
    let left = 1.0 - progress;
    1.0 / (left * left) + 1.0 / (duration + 0.001) * 4.0
}

/// Whether `seat` springs its transition in `state`: `0x20000` entering, `0x40000` exiting
/// (`0x75a06a`).
pub(super) fn springs(seat: Option<&VehicleSeatRec>, state: u8) -> bool {
    let mask = if matches!(state, 2 | 3) {
        0x2_0000
    } else {
        0x4_0000
    };
    seat.is_some_and(|s| s.flags_b & mask != 0)
}

/// The seat's end chase rate in `state`, position (column 53) or facing (54), while entering or
/// seated (`0x759e7c`, `0x75a315`).
fn end_rate(rate: f32, state: u8) -> Option<f32> {
    (rate > CHASE_FLOOR && matches!(state, 1..=3)).then_some(rate)
}

/// Whether the seat chases this camera's facing in `state`, so the eased course does not stand.
pub(super) fn chases_facing(seat: Option<&VehicleSeatRec>, state: u8) -> bool {
    seat.is_some_and(|s| end_rate(s.camera_facing_chase_rate, state).is_some())
        || (matches!(state, 2 | 5) && springs(seat, state))
}

/// One step's inputs.
pub(super) struct Step<'a> {
    pub(super) state: u8,
    /// The transition's progress, linear, 0 to 1.
    pub(super) progress: f32,
    /// The transition's length in seconds.
    pub(super) duration: f32,
    pub(super) seat: Option<&'a VehicleSeatRec>,
    /// The end position, world.
    pub(super) end: Vec3,
    /// The target's facing, world.
    pub(super) facing: f32,
    /// The target's transport, the frame a chase runs in; `None` is the world.
    pub(super) origin: Option<Frame>,
    pub(super) dt: f32,
}

/// One vehicle camera.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct VehicleCam {
    start_world: Vec3,
    /// The start relative to the frame it was taken in.
    start_raw: Vec3,
    pub(super) cur: Vec3,
    start_facing: f32,
    pub(super) facing: f32,
    target_facing: f32,
    end_pos: Chaser,
    raw_pos: Chaser,
    end_facing: ChaseAngle,
    raw_facing: ChaseAngle,
    /// Begun since the last step: the end chasers take their target (`[cam+0x24] & 0x20`).
    fresh: bool,
}

impl VehicleCam {
    /// A camera made at `pos` and `facing` (`0x75b1a0`).
    pub(super) fn new(pos: Vec3, facing: f32) -> Self {
        Self {
            start_world: pos,
            start_raw: pos,
            cur: pos,
            start_facing: facing,
            facing,
            target_facing: facing,
            end_pos: Chaser::default(),
            raw_pos: Chaser {
                pos,
                vel: Vec3::ZERO,
            },
            end_facing: ChaseAngle {
                value: facing,
                vel: 0.0,
            },
            raw_facing: ChaseAngle {
                value: facing,
                vel: 0.0,
            },
            fresh: true,
        }
    }

    /// A transition begins from where the camera stands, its start taken relative to `relative`
    /// (`0x75aac0`).
    pub(super) fn begin(&mut self, relative: Option<Frame>) {
        self.start_facing = self.facing;
        self.target_facing = self.facing;
        self.end_facing.value = self.facing;
        self.start_world = self.cur;
        self.start_raw = relative.unwrap_or(WORLD).raw(self.cur);
        self.raw_pos.snap(self.start_raw);
        self.raw_facing.snap(self.facing);
        self.fresh = true;
    }

    /// One frame's position and facing.
    pub(super) fn step(&mut self, s: &Step) {
        self.step_position(s);
        self.step_facing(s);
        self.fresh = false;
    }

    /// `0x759d80`.
    fn step_position(&mut self, s: &Step) {
        let frame = s.origin.unwrap_or(WORLD);
        let mut end = s.end;
        if let Some(rate) = s
            .seat
            .and_then(|seat| end_rate(seat.camera_pos_chase_rate, s.state))
        {
            if self.fresh {
                self.end_pos.snap(frame.raw(end));
            } else {
                self.end_pos.chase(frame.raw(end), 20.0 / rate, s.dt);
            }
            end = frame.world(self.end_pos.pos);
        }
        if s.state == 3 {
            self.cur = end;
            return;
        }
        if s.origin.is_some() {
            self.start_world = frame.world(self.start_raw);
        }
        if matches!(s.state, 1 | 4) {
            self.cur = self.start_world;
            return;
        }
        if springs(s.seat, s.state) {
            if s.progress >= LANDED {
                self.raw_pos.snap(frame.raw(end));
                self.cur = end;
            } else {
                let rate = spring_rate(s.progress, s.duration);
                self.raw_pos.chase(frame.raw(end), rate, s.dt);
                self.cur = frame.world(self.raw_pos.pos);
            }
        } else {
            self.cur = self.start_world.lerp(end, s.progress);
        }
    }

    /// `0x75a1c0`.
    fn step_facing(&mut self, s: &Step) {
        let old = self.target_facing;
        let mut target = unwrap_near(s.facing, old);
        if let Some(rate) = s
            .seat
            .and_then(|seat| end_rate(seat.camera_facing_chase_rate, s.state))
        {
            if self.fresh {
                self.end_facing.snap(target);
            } else {
                self.end_facing.chase(target, 20.0 / rate, s.dt);
                target = self.end_facing.value;
            }
        }
        self.target_facing = target;
        self.facing = match s.state {
            3 => target,
            1 | 4 => self.start_facing,
            _ if springs(s.seat, s.state) => {
                if s.progress >= LANDED {
                    self.raw_facing.snap(target);
                } else {
                    let chase = unwrap_near(target, self.raw_facing.value);
                    let rate = spring_rate(s.progress, s.duration);
                    self.raw_facing.chase(chase, rate, s.dt);
                }
                self.raw_facing.value
            }
            _ => {
                let eased = 0.5 - (s.progress * std::f32::consts::PI).cos() * 0.5;
                eased * (target - self.start_facing) + self.start_facing
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat(flags_b: u32, pos_rate: f32, facing_rate: f32) -> VehicleSeatRec {
        VehicleSeatRec {
            flags_b,
            camera_pos_chase_rate: pos_rate,
            camera_facing_chase_rate: facing_rate,
            ..Default::default()
        }
    }

    fn step<'a>(state: u8, progress: f32, seat: Option<&'a VehicleSeatRec>, end: Vec3) -> Step<'a> {
        Step {
            state,
            progress,
            duration: 1.0,
            seat,
            end,
            facing: 1.0,
            origin: None,
            dt: 0.02,
        }
    }

    /// A plain transition holds through the pre-delay, slides by the progress, and lands seated.
    #[test]
    fn the_centre_slides_from_its_start_to_its_end_by_the_progress() {
        let end = Vec3::new(10.0, 0.0, 0.0);
        let mut cam = VehicleCam::new(Vec3::ZERO, 0.0);
        cam.begin(None);
        cam.step(&step(1, 0.0, None, end));
        assert_eq!(cam.cur, Vec3::ZERO, "the pre-delay holds the start");
        assert_eq!(cam.facing, 0.0);
        cam.step(&step(2, 0.25, None, end));
        assert_eq!(cam.cur, Vec3::new(2.5, 0.0, 0.0));
        let eased = 0.5 - (0.25 * std::f32::consts::PI).cos() * 0.5;
        assert!((cam.facing - eased).abs() < 1e-6, "the facing eases");
        cam.step(&step(3, 1.0, None, end));
        assert_eq!((cam.cur, cam.facing), (end, 1.0));
    }

    /// A start taken on a transport rides it: the start moves with the frame's origin.
    #[test]
    fn a_start_taken_on_a_transport_moves_with_it() {
        let mut cam = VehicleCam::new(Vec3::new(1.0, 0.0, 0.0), 0.0);
        cam.begin(Some(WORLD));
        let mut s = step(1, 0.0, None, Vec3::ZERO);
        s.origin = Some(Frame {
            at: Vec3::new(0.0, 0.0, 5.0),
            rot: Quat::IDENTITY,
        });
        cam.step(&s);
        assert_eq!(cam.cur, Vec3::new(1.0, 0.0, 5.0));
    }

    /// The end chaser starts on its target and then trails a moving one, closing on a still one.
    #[test]
    fn a_chase_rate_springs_the_end() {
        let s = seat(0, 0.5, 0.0);
        let mut cam = VehicleCam::new(Vec3::ZERO, 0.0);
        cam.begin(None);
        cam.step(&step(3, 1.0, Some(&s), Vec3::ZERO));
        assert_eq!(cam.cur, Vec3::ZERO, "a fresh chaser takes its target");
        let end = Vec3::new(4.0, 0.0, 0.0);
        cam.step(&step(3, 1.0, Some(&s), end));
        assert!(cam.cur.x > 0.0 && cam.cur.x < 4.0, "{:?}", cam.cur);
        for _ in 0..500 {
            cam.step(&step(3, 1.0, Some(&s), end));
        }
        assert!((cam.cur - end).length() < 1e-3);
    }

    /// The facing chase rate springs the facing; no rate, or below the floor, leaves it on target.
    #[test]
    fn a_facing_chase_rate_springs_the_facing() {
        let s = seat(0, 0.0, 0.5);
        assert!(chases_facing(Some(&s), 3) && !chases_facing(Some(&s), 0));
        assert!(!chases_facing(Some(&seat(0, 0.0, 0.00001)), 3));
        let mut cam = VehicleCam::new(Vec3::ZERO, 0.0);
        cam.begin(None);
        let mut st = step(3, 1.0, Some(&s), Vec3::ZERO);
        st.facing = 0.0;
        cam.step(&st);
        st.facing = 1.0;
        cam.step(&st);
        assert!(cam.facing > 0.0 && cam.facing < 1.0, "{}", cam.facing);
    }

    /// A spring transition trails the linear slide and lands exactly at progress 1.
    #[test]
    fn a_spring_transition_lands_at_progress_one() {
        let s = seat(0x2_0000, 0.0, 0.0);
        assert!(springs(Some(&s), 2) && !springs(Some(&s), 5));
        assert!(springs(Some(&seat(0x4_0000, 0.0, 0.0)), 5));
        let end = Vec3::new(10.0, 0.0, 0.0);
        let mut cam = VehicleCam::new(Vec3::ZERO, 0.0);
        cam.begin(None);
        cam.step(&step(2, 0.1, Some(&s), end));
        assert!(cam.cur.x > 0.0 && cam.cur.x < 10.0);
        cam.step(&step(2, 1.0, Some(&s), end));
        assert_eq!((cam.cur, cam.facing), (end, 1.0));
    }

    /// A target a whole turn away is unwrapped to the nearer copy.
    #[test]
    fn the_target_facing_unwraps_to_the_last() {
        use std::f32::consts::TAU;
        assert_eq!(unwrap_near(1.0 + TAU, 1.0), 1.0);
        assert_eq!(unwrap_near(-3.0, 3.0), -3.0 + TAU);
    }
}
