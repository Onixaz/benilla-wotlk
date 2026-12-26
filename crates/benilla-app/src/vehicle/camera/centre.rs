//! The point a seat's camera turns around, kept clear of what stands between it and the head of the
//! vehicle ridden (`0x759580`).

use bevy::prelude::*;

use super::chase::ChaseAngle;

/// The longest cast (yd, `0xa40538`).
const MAX_REACH: f32 = 200.0;
/// How far short of what it meets the point ends, and how far past it the cast looks (yd,
/// `0x9e1130`).
const MARGIN: f32 = 1.0;
/// How stiffly the point goes back out (`0x759dc2`).
const RETURN_RATE: f32 = 2.5;
/// The least length that counts (yd, `0x9ea558`).
const LEAST: f32 = 0.000_01;

/// The head of the vehicle our seat's rides end at, which the seat's centre is looked at from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VehicleHead {
    /// The unit the seat's camera centres on.
    pub(crate) centre: Entity,
    /// The vehicle's place raised by its greatest camera height (`0x718080`).
    pub(crate) at: Vec3,
}

/// The part of the way from the vehicle's head to the seat's centre that is open (`+0x44`, `+0x48`):
/// cut at once, then back to the whole on a damped spring.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClearCentre(ChaseAngle);

impl Default for ClearCentre {
    fn default() -> Self {
        Self(ChaseAngle::at(1.0))
    }
}

impl ClearCentre {
    /// One frame's point the camera turns around, for the `centre` of the seat and the camera's height
    /// over it. `cast` is the camera's ray, the distance to what it meets.
    pub(crate) fn step(
        &mut self,
        head: Vec3,
        centre: Vec3,
        height: f32,
        dt: f32,
        cast: impl FnOnce(Vec3, Vec3) -> Option<f32>,
    ) -> Vec3 {
        // `0x759dec`-`0x759e0c`.
        self.0.chase(1.0, RETURN_RATE, dt);
        let up = Vec3::Y * height;
        let way = centre + up - head;
        let length = way.length();
        if length <= LEAST {
            return centre;
        }
        let dir = way / length;
        let reach = (length + MARGIN).min(MAX_REACH);
        let met = cast(head, dir * reach).map(|d| d / reach);
        if let Some(part) = met.filter(|&part| part < self.0.value) {
            self.0 = ChaseAngle::at(part);
        }
        let mut open = self.0.value * reach - MARGIN;
        if met.is_some() && open <= LEAST {
            open = 0.0;
        }
        head + dir * open - up
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: Vec3 = Vec3::new(0.0, 2.0, 0.0);
    /// A frame that moves no spring.
    const STILL: f32 = 0.0;

    /// The point of a seat 5 yd out from the head, with a wall `wall` yd out.
    fn seen(c: &mut ClearCentre, wall: Option<f32>, dt: f32) -> f32 {
        let at = c.step(HEAD, Vec3::new(5.0, 0.5, 0.0), 1.5, dt, |from, way| {
            assert_eq!(from, HEAD);
            assert!((way - Vec3::X * 6.0).length() < 1e-5, "a yard past: {way}");
            wall
        });
        assert!((at.y - 0.5).abs() < 1e-5 && at.z == 0.0, "{at}");
        at.x
    }

    #[track_caller]
    fn near(got: f32, want: f32) {
        assert!((got - want).abs() < 1e-4, "{got} is not {want}");
    }

    #[test]
    fn the_centre_ends_a_yard_short_of_what_is_in_the_way() {
        let mut c = ClearCentre::default();
        near(seen(&mut c, None, STILL), 5.0);
        // A wall just behind the seat holds it off too.
        near(seen(&mut c, Some(5.5), STILL), 4.5);
        near(seen(&mut c, Some(3.0), STILL), 2.0);
        // Nearer than that, the camera is on the vehicle's head.
        near(seen(&mut ClearCentre::default(), Some(0.5), STILL), 0.0);
    }

    /// Cut at once and let out on a spring, from where it stood (`0x759dec`).
    #[test]
    fn the_centre_goes_back_out_on_a_spring() {
        let mut c = ClearCentre::default();
        near(seen(&mut c, Some(3.0), STILL), 2.0);
        near(seen(&mut c, Some(4.0), STILL), 2.0);
        let (mut last, mut at) = (2.0, Vec::new());
        for frame in 1..=180 {
            let out = seen(&mut c, None, 1.0 / 60.0);
            assert!(out >= last - 1e-5, "{out} after {last}");
            last = out;
            if frame % 60 == 0 {
                at.push(out);
            }
        }
        // (1 + 2.5t) e^(-2.5t) of the 3 yd is left after t seconds.
        for (t, out) in (1..).zip(at) {
            let t = 2.5 * t as f32;
            let want = 5.0 - 3.0 * (1.0 + t) * (-t).exp();
            assert!((out - want).abs() < 0.05, "{out} is not {want}");
        }
    }

    #[test]
    fn a_seat_past_the_longest_cast_is_seen_from_a_yard_short_of_it() {
        let mut c = ClearCentre::default();
        let far = c.step(Vec3::ZERO, Vec3::X * 300.0, 0.0, STILL, |_, _| None);
        near(far.x, 199.0);
        // On the head itself there is no way to look along.
        assert_eq!(c.step(HEAD, HEAD, 0.0, STILL, |_, _| Some(0.0)), HEAD);
    }
}
