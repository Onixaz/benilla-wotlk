//! The `MoveView*` verbs' motion (`0x5ff000`, `0x6000e0`): the camera moves by itself, in up to
//! six directions at once, for as long as each is on. It writes the zoom, yaw and pitch channels;
//! a channel that eases has only its goal moved.
//!
//! The times are the input clock's (`0xb499a4`, [`InputEventTime`]), as the reference's are: a
//! start from a timer or `OnUpdate` covers the time since the last input event in its first step.

use bevy::prelude::*;

use benilla_ui::script::ViewMotion;
use benilla_world::view::WorldCamera;

use crate::player::camera::{CameraControl, FlyCam, LookConfig, CAM_PITCH_LIMIT};
use crate::player::camera_zoom::{VehicleSeatZoom, ZoomLimit};
use crate::runtime::async_clock::{AsyncClock, InputEventTime};

/// One direction that is on.
#[derive(Clone, Copy, Debug)]
struct Moving {
    /// The start's time, then the last step's (`[cam+0x164]`), ms.
    last: u32,
    /// The last start's speed factor (`[cam+0x1ac]`).
    factor: f32,
    /// The stop's time (`[cam+0x17c]`), once asked: the last step runs up to it.
    stop: Option<u32>,
}

/// The directions that are on (`[cam+0x160]`), in [`ViewMotion`]'s order.
#[derive(Default)]
pub(in crate::player) struct MoveView {
    on: [Option<Moving>; 6],
    /// A vehicle seat's zoom is under way (`[cam+0x9c] & 0x40`): a start does nothing.
    seat_zoom: bool,
}

impl MoveView {
    /// A start: the time is kept if the direction is on already, the factor is stored either way.
    /// A stop asked for and not yet stepped stays asked.
    fn start(&mut self, motion: ViewMotion, factor: f32, now: u32) {
        let moving = self.on[motion as usize].get_or_insert(Moving {
            last: now,
            factor,
            stop: None,
        });
        moving.factor = factor;
    }

    /// A stop, only of a direction that is on.
    pub(in crate::player) fn stop(&mut self, motion: ViewMotion, now: u32) {
        if let Some(moving) = self.on[motion as usize].as_mut() {
            moving.stop = Some(now);
        }
    }

    /// A vehicle seat's zoom takes over (`0x5ffb70`): in and out end where they are, and no start
    /// takes until it lands.
    pub(in crate::player) fn take_for_seat_zoom(&mut self) {
        self.on[ViewMotion::In as usize] = None;
        self.on[ViewMotion::Out as usize] = None;
        self.seat_zoom = true;
    }

    /// The seconds `motion` moves for this frame, times its factor; the direction goes off after
    /// its last step.
    fn step(&mut self, motion: ViewMotion, now: u32) -> Option<f32> {
        let slot = &mut self.on[motion as usize];
        let moving = slot.as_mut()?;
        let factor = moving.factor;
        let ms = match moving.stop {
            Some(stop) => {
                let ms = (stop.wrapping_sub(moving.last) as i32).max(0);
                *slot = None;
                ms
            }
            None => {
                let ms = now.wrapping_sub(moving.last) as i32;
                if ms < 0 {
                    return None;
                }
                moving.last = now;
                ms
            }
        };
        Some(ms as f32 * 0.001 * factor)
    }

    fn idle(&self) -> bool {
        !self.seat_zoom && self.on.iter().all(Option::is_none)
    }
}

impl CameraControl {
    /// A vehicle seat's zoom is under way, over which no zoom or motion starts.
    pub(in crate::player) fn seat_zooming(&self) -> bool {
        self.move_view.seat_zoom && self.distance != self.target_distance
    }
}

/// `MoveView*Start` inside its call. A start of in or out takes over a glide the wheel has pending
/// the same way, which in 12340 is this motion on a timer the start clears.
pub(crate) fn start_in_call(world: &mut World, motion: ViewMotion, factor: f32) {
    let now = world.get_resource::<InputEventTime>().map_or(0, |t| t.0);
    let Some(mut rig) = world.get_resource_mut::<CameraControl>() else {
        return;
    };
    if rig.seat_zooming() {
        return;
    }
    if rig.zoom_glide.is_none() {
        let pending = rig.target_distance - rig.distance;
        if (motion == ViewMotion::In && pending < 0.0)
            || (motion == ViewMotion::Out && pending > 0.0)
        {
            rig.target_distance = rig.distance;
        }
    }
    rig.move_view.start(motion, factor, now);
}

/// `MoveView*Stop` inside its call.
pub(crate) fn stop_in_call(world: &mut World, motion: ViewMotion) {
    let now = world.get_resource::<InputEventTime>().map_or(0, |t| t.0);
    if let Some(mut rig) = world.get_resource_mut::<CameraControl>() {
        rig.move_view.stop(motion, now);
    }
}

/// The CVars' speeds: yd/s, then degrees/s of yaw and pitch.
#[derive(Clone, Copy)]
struct Speeds {
    distance: f32,
    yaw: f32,
    pitch: f32,
}

/// The camera update's motion (`0x6071ad`), ahead of the channels' step and the seat.
pub(super) fn move_view(
    clock: AsyncClock,
    look: Res<LookConfig>,
    zoom: Res<ZoomLimit>,
    seat: Option<Res<VehicleSeatZoom>>,
    mut rig: ResMut<CameraControl>,
    mut cameras: Query<&mut FlyCam, With<WorldCamera>>,
) {
    if rig.move_view.idle() {
        return;
    }
    let Ok(mut cam) = cameras.single_mut() else {
        return;
    };
    let (min, max) = match seat.as_deref() {
        Some(seat) => zoom.bounds(seat),
        None => zoom.bounds(&VehicleSeatZoom::default()),
    };
    let speeds = Speeds {
        distance: zoom.move_speed,
        yaw: look.yaw_speed,
        pitch: look.pitch_speed,
    };
    advance(
        &mut rig,
        &mut cam,
        clock.now(),
        speeds,
        (zoom.barber_floor.unwrap_or(min), max),
    );
}

/// One frame of every direction that is on.
fn advance(
    rig: &mut CameraControl,
    cam: &mut FlyCam,
    now: u32,
    speeds: Speeds,
    (min, max): (f32, f32),
) {
    use ViewMotion::{Down, In, Left, Out, Right, Up};
    if rig.distance == rig.target_distance {
        rig.move_view.seat_zoom = false;
    }
    for motion in [In, Out, Right, Left, Up, Down] {
        let Some(secs) = rig.move_view.step(motion, now) else {
            continue;
        };
        let by = secs
            * match motion {
                In | Out => speeds.distance,
                Right | Left => speeds.yaw.to_radians(),
                Up | Down => speeds.pitch.to_radians(),
            };
        // A factor that is no number moves nothing, where 12340 would break its camera.
        if !by.is_finite() {
            continue;
        }
        // Each direction holds its own limit only. Right is the yaw's way, so the view turns left
        // as the camera goes right round the character; up looks further down, our pitch being
        // up-positive.
        match motion {
            In => rig.move_zoom(|goal| (goal - by).max(min)),
            Out => rig.move_zoom(|goal| (goal + by).min(max)),
            Right => rig.move_yaw(cam, by),
            Left => rig.move_yaw(cam, -by),
            Up => rig.move_pitch(cam, |goal| (goal - by).max(-CAM_PITCH_LIMIT)),
            Down => rig.move_pitch(cam, |goal| (goal + by).min(CAM_PITCH_LIMIT)),
        }
    }
}

#[cfg(test)]
mod tests;
