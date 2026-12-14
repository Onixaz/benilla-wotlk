//! A monster move's path as the unit's handler builds it (`0x73c8e0`): the points it reads, the
//! part of them the body has not yet passed (`0x7180c0`), the control points around them, and the
//! duration its length and speed give; or no path, and the end the body is put at.

use crate::math::Vec3;
use crate::x87::{fild_u32, fistp, store, MS_TO_S};

/// A point this near another, squared, is the same point (`0xa349b0`, `(1/36)²`).
const SAME_POINT_SQ: f32 = f32::from_bits(0x3a4a_4588);
/// A path no longer than this, yd, is none (`0xa33b7c`).
const SHORTEST: f32 = f32::from_bits(0x3e2a_aaab);
/// A ground path's top speed is the run speed times this (`0x9e8d2c`) ...
const RUN_CAP_FACTOR: f32 = 4.0;
/// ... and at least this, yd/s (`0xa34ee8`).
const GROUND_CAP: f32 = 28.0;
/// A smooth path's top speed, yd/s (`0x9f22ec`).
const SMOOTH_CAP: f32 = 50.0;
/// A path at or under this speed is none (`0x9f1224`).
const SLOWEST: f32 = f32::from_bits(0x3580_0000);
/// The squared ground distance from a path's start at which the body leads it (`0x9e1130`).
const LEADS_SQ: f32 = 1.0;
/// Seconds to ms (`0x9ea080`).
const S_TO_MS: f32 = 1000.0;
/// `0.5` (`0x9e2ec4`).
const HALF: f32 = 0.5;
/// The `pathDistTol` CVar's default, yd (`0x715361`, string `0x9e1464`): a stop this near the
/// body ends its path where it is.
pub const PATH_DIST_TOL: f32 = 1.0;
/// The flags of a smooth path, which runs from the body's own spot (`0x73cbcb`).
pub const SMOOTH: u32 = 0x4_2000;
/// A looping path (`0x73cecf`).
const CYCLIC: u32 = 0x8_0000;
/// The flags a stop runs with (`0x73ca7e`).
pub const STOP_FLAGS: u32 = 0x1000;

/// What a monster move carries after its start: a stop, or flags, a duration and its points in
/// path order (a linear path's waypoints then its end; a smooth one's points as sent).
#[derive(Clone, Debug, PartialEq)]
pub enum Wire {
    Stop,
    Path {
        flags: u32,
        duration_ms: u32,
        points: Vec<Vec3>,
    },
}

/// What the handler makes of it.
#[derive(Clone, Debug, PartialEq)]
pub enum Built {
    /// A path: its points with their control points, and the ms it runs.
    Path {
        points: Vec<Vec3>,
        duration_ms: u32,
        flags: u32,
        end: Vec3,
    },
    /// No path: the body is put at `end` (`0x6f11b0`) with `flags`.
    Snap { end: Vec3, flags: u32 },
    /// A stop this near the body: it stops where it is (`0x73ca2a`, its end the stop's start).
    StopHere { end: Vec3 },
}

/// Builds a monster move's path (`0x73c8e0`) for a body at `at` facing `facing` with run speed
/// `run_speed`, from the packet's `start` and what follows it.
pub fn build(start: Vec3, wire: &Wire, at: Vec3, facing: f32, run_speed: f32) -> Built {
    let (flags, duration_ms, wire_points) = match wire {
        Wire::Stop => {
            // `0x73ca13`: a stop within the tolerance of the body ends there.
            let d = sq(sub(start, at));
            if d < f64::from(PATH_DIST_TOL) * f64::from(PATH_DIST_TOL) || d.is_nan() {
                return Built::StopHere { end: start };
            }
            (STOP_FLAGS, 0, None)
        }
        Wire::Path {
            flags,
            duration_ms,
            points,
        } => (*flags, *duration_ms, Some(points.as_slice())),
    };
    // `0x73cb30`: the lead control point lies a yard behind the body along its facing.
    let (sin, cos) = crate::x87::fsincos(facing);
    let behind = Vec3::new(
        store(f64::from(at.x) - f64::from(cos)),
        store(f64::from(at.y) - f64::from(sin)),
        at.z,
    );
    let (points, end) = match wire_points {
        None => (vec![behind, at, start, start], start),
        Some(w) if flags & SMOOTH != 0 => {
            let Some(&first) = w.first() else {
                return Built::Snap { end: start, flags };
            };
            let mut p = vec![behind, at];
            // `0x73ce48`: a first point on the body is dropped.
            if sq(sub(first, at)) >= f64::from(SAME_POINT_SQ) {
                p.push(first);
            }
            p.extend_from_slice(&w[1..]);
            let last = *w.last().expect("one point read");
            let end = if flags & CYCLIC == 0 {
                p.push(last);
                last
            } else {
                // `0x73cef1`: a loop runs on through its first two points.
                let (a, b) = (p[2], p.get(3).copied().unwrap_or(p[2]));
                p.push(a);
                p.push(b);
                a
            };
            (p, end)
        }
        Some(w) => {
            let Some(&end) = w.last() else {
                return Built::Snap { end: start, flags };
            };
            let mut r = vec![start];
            if w.len() > 1 {
                r.extend_from_slice(w);
            } else if sq(sub(end, start)) > f64::from(SAME_POINT_SQ) {
                // `0x73cc29`: a single point is a path only off the start.
                r.push(end);
            }
            if !trim_to_body(&mut r, at) {
                return Built::Snap { end, flags };
            }
            // `0x73cd44`: the end doubles and the lead mirrors the first segment.
            let last = *r.last().expect("trimmed to some");
            let (r0, r1) = (r[0], r.get(1).copied().unwrap_or(last));
            let lead = Vec3::new(
                store(f64::from(r0.x) - (f64::from(r1.x) - f64::from(r0.x))),
                store(f64::from(r0.y) - (f64::from(r1.y) - f64::from(r0.y))),
                store(f64::from(r0.z) - (f64::from(r1.z) - f64::from(r0.z))),
            );
            let mut p = Vec::with_capacity(r.len() + 2);
            p.push(lead);
            p.extend_from_slice(&r);
            p.push(last);
            (p, end)
        }
    };
    if points.len() <= 3 {
        return Built::Snap { end, flags };
    }
    // `0x73cf5d`: the segments between the control points, summed from the last.
    let mut length = 0.0f64;
    for k in (2..=points.len() - 2).rev() {
        let (a, b) = (points[k], points[k - 1]);
        let (dx, dy, dz) = (
            f64::from(a.x) - f64::from(b.x),
            f64::from(a.y) - f64::from(b.y),
            f64::from(a.z) - f64::from(b.z),
        );
        length += (dz * dz + dy * dy + dx * dx).sqrt();
    }
    // `0x73cf93`: only an ordered length over a sixth of a yard runs.
    if length <= f64::from(SHORTEST) || length.is_nan() {
        return Built::Snap { end, flags };
    }
    let mut cap = f64::from(run_speed) * f64::from(RUN_CAP_FACTOR);
    // `0x73cfbe`: an ordered 28 under the factored speed keeps it, anything else is 28.
    if cap <= f64::from(GROUND_CAP) || cap.is_nan() {
        cap = f64::from(GROUND_CAP);
    }
    if flags & SMOOTH != 0 {
        cap = f64::from(SMOOTH_CAP);
    }
    let mut speed = cap;
    if duration_ms != 0 {
        let s = length / (fild_u32(duration_ms) * f64::from(MS_TO_S));
        // `0x73cffb`: only an ordered speed under the cap is kept.
        if s < cap {
            speed = s;
        }
    }
    // `0x73d010`: only an ordered speed over the floor runs.
    if speed <= f64::from(SLOWEST) || speed.is_nan() {
        return Built::Snap { end, flags };
    }
    let ms = store(length / speed * f64::from(S_TO_MS));
    let duration_ms = fistp(f64::from(ms)).max(1) as u32;
    Built::Path {
        points,
        duration_ms,
        flags,
        end,
    }
}

/// Cuts `points` to what the body at `at` has yet to walk (`0x7180c0`, with no transport): the
/// body leads a path still ahead of it, a path behind it shrinks to one segment from the body to
/// its end, and otherwise the path starts at the body's foot on the segment it is on. False when
/// nothing is left.
pub fn trim_to_body(points: &mut Vec<Vec3>, at: Vec3) -> bool {
    let n = points.len();
    let near = |p: Vec3| sq(sub(p, at)) >= f64::from(SAME_POINT_SQ);
    if n == 1 {
        if near(points[0]) {
            points.insert(0, at);
            return true;
        }
        points.clear();
        return false;
    }
    let m = n - 1;
    let (mut ahead, mut behind) = (0usize, 0usize);
    for i in 0..m {
        let (a, b) = (points[i], points[i + 1]);
        let d = (
            f64::from(b.x) - f64::from(a.x),
            f64::from(b.y) - f64::from(a.y),
            f64::from(b.z) - f64::from(a.z),
        );
        let (s0, s1) = sides(d, a, b, at);
        // `0x71822e`: both ordered at or over zero are ahead.
        if s0 >= 0.0 && s1 >= 0.0 {
            ahead += 1;
            continue;
        }
        // `0x718252`: either over zero, or a NaN, ends the count.
        if s0 > 0.0 || s1 > 0.0 || s0.is_nan() || s1.is_nan() {
            break;
        }
        behind += 1;
    }
    if ahead == m {
        // `0x718527`: the body leads a path a yard or more ahead on the ground.
        let (dx, dy) = (
            f64::from(points[0].x) - f64::from(at.x),
            f64::from(points[0].y) - f64::from(at.y),
        );
        if leads(dy * dy + dx * dx) {
            points.insert(0, at);
        }
        return true;
    }
    if behind == m {
        let last = points[n - 1];
        if !near(last) {
            points.clear();
            return false;
        }
        *points = vec![at, last];
        return true;
    }
    for i in 0..m {
        let (a, b) = (points[i], points[i + 1]);
        let d = (
            f64::from(b.x) - f64::from(a.x),
            f64::from(b.y) - f64::from(a.y),
            f64::from(b.z) - f64::from(a.z),
        );
        let inv = 1.0 / (d.0 * d.0 + d.1 * d.1 + d.2 * d.2).sqrt();
        let u = (inv * d.0, inv * d.1, inv * d.2);
        let (s0, s1) = sides(u, a, b, at);
        // `0x718665`: the body's segment starts at or behind it and ends at or ahead of it.
        if s0 <= 0.0 && s1 >= 0.0 {
            let t = s0 / (s0 - s1);
            let foot = (
                d.0 * t + f64::from(a.x),
                d.1 * t + f64::from(a.y),
                d.2 * t + f64::from(a.z),
            );
            let left = (
                f64::from(b.x) - foot.0,
                f64::from(b.y) - foot.1,
                f64::from(b.z) - foot.2,
            );
            let rest = left.0 * left.0 + left.2 * left.2 + left.1 * left.1;
            if rest >= f64::from(SAME_POINT_SQ) || rest.is_nan() {
                points[i] = Vec3::new(store(foot.0), store(foot.1), store(foot.2));
                points.drain(..i);
                return true;
            }
            if near(b) {
                points[i] = at;
                points.drain(..i);
                return true;
            }
            if i + 1 == m {
                points.clear();
                return false;
            }
            points.drain(..=i);
            return true;
        }
        // `0x718677`: a segment wholly ahead starts the path, the body leading it from a yard.
        if s0 >= 0.0 && s1 >= 0.0 {
            points.drain(..i);
            let (dx, dy) = (
                f64::from(points[0].x) - f64::from(at.x),
                f64::from(points[0].y) - f64::from(at.y),
            );
            if leads(dx * dx + dy * dy) {
                points.insert(0, at);
            }
            return true;
        }
    }
    true
}

/// Where `a` and `b` lie along `d` past the body at `at`.
fn sides(d: (f64, f64, f64), a: Vec3, b: Vec3, at: Vec3) -> (f64, f64) {
    // `0x7181f9`: the plane's offset is stored.
    let base = f64::from(store(
        -(d.2 * f64::from(at.z) + d.1 * f64::from(at.y) + d.0 * f64::from(at.x)),
    ));
    let s0 = d.0 * f64::from(a.x) + d.1 * f64::from(a.y) + d.2 * f64::from(a.z) + base;
    let s1 = d.0 * f64::from(b.x) + d.1 * f64::from(b.y) + d.2 * f64::from(b.z) + base;
    (s0, s1)
}

/// Whether a squared ground distance from a path's start is far enough for the body to lead it:
/// any but an ordered one under a yard.
fn leads(d: f64) -> bool {
    d >= f64::from(LEADS_SQ) || d.is_nan()
}

fn sub(a: Vec3, b: Vec3) -> (f64, f64, f64) {
    (
        f64::from(a.x) - f64::from(b.x),
        f64::from(a.y) - f64::from(b.y),
        f64::from(a.z) - f64::from(b.z),
    )
}

fn sq(d: (f64, f64, f64)) -> f64 {
    d.0 * d.0 + d.1 * d.1 + d.2 * d.2
}

/// The midpoint a linear path's packed waypoints are read against (`0x73cc5a`).
pub fn midpoint(start: Vec3, end: Vec3) -> Vec3 {
    Vec3::new(
        store((f64::from(start.x) + f64::from(end.x)) * f64::from(HALF)),
        store((f64::from(end.y) + f64::from(start.y)) * f64::from(HALF)),
        store((f64::from(end.z) + f64::from(start.z)) * f64::from(HALF)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: f32, y: f32) -> Vec3 {
        Vec3::new(x, y, 0.0)
    }

    fn path(points: Vec<Vec3>, duration_ms: u32) -> Wire {
        Wire::Path {
            flags: 0,
            duration_ms,
            points,
        }
    }

    #[test]
    fn a_walk_from_the_body_takes_its_points_with_a_mirrored_lead_and_a_doubled_end() {
        let w = path(vec![v(5.0, 0.0), v(10.0, 0.0)], 2000);
        let Built::Path {
            points,
            duration_ms,
            end,
            ..
        } = build(v(0.0, 0.0), &w, v(0.0, 0.0), 0.0, 7.0)
        else {
            panic!("a path");
        };
        assert_eq!(
            points,
            vec![
                v(-5.0, 0.0),
                v(0.0, 0.0),
                v(5.0, 0.0),
                v(10.0, 0.0),
                v(10.0, 0.0)
            ]
        );
        assert_eq!(duration_ms, 2000);
        assert_eq!(end, v(10.0, 0.0));
    }

    #[test]
    fn a_body_partway_along_starts_the_path_at_its_foot() {
        let w = path(vec![v(5.0, 0.0), v(10.0, 0.0)], 2000);
        let Built::Path { points, .. } = build(v(0.0, 0.0), &w, v(6.0, 0.5), 0.0, 7.0) else {
            panic!("a path");
        };
        assert_eq!(points[1], v(6.0, 0.0), "the foot on the second segment");
        assert_eq!(&points[2..], &[v(10.0, 0.0), v(10.0, 0.0)]);
    }

    #[test]
    fn a_body_past_the_end_walks_straight_to_it() {
        let w = path(vec![v(5.0, 0.0), v(10.0, 0.0)], 2000);
        let Built::Path { points, .. } = build(v(0.0, 0.0), &w, v(12.0, 3.0), 0.0, 7.0) else {
            panic!("a path");
        };
        assert_eq!(&points[1..3], &[v(12.0, 3.0), v(10.0, 0.0)]);
    }

    #[test]
    fn a_body_on_the_end_takes_no_path() {
        let w = path(vec![v(5.0, 0.0), v(10.0, 0.0)], 2000);
        assert!(matches!(
            build(v(0.0, 0.0), &w, v(10.0, 0.0), 0.0, 7.0),
            Built::Snap { .. }
        ));
    }

    #[test]
    fn a_body_behind_the_start_leads_the_path_from_a_yard_off() {
        let w = path(vec![v(10.0, 0.0)], 1000);
        let Built::Path { points, .. } = build(v(0.0, 0.0), &w, v(-3.0, 0.0), 0.0, 7.0) else {
            panic!("a path");
        };
        assert_eq!(&points[1..4], &[v(-3.0, 0.0), v(0.0, 0.0), v(10.0, 0.0)]);
    }

    #[test]
    fn a_fast_path_runs_at_the_cap() {
        let w = path(vec![v(100.0, 0.0)], 100);
        let Built::Path { duration_ms, .. } = build(v(0.0, 0.0), &w, v(0.0, 0.0), 0.0, 7.0) else {
            panic!("a path");
        };
        // 4 × 7 = 28 yd/s.
        assert_eq!(
            duration_ms,
            fistp(f64::from(store(100.0 / 28.0 * 1000.0))) as u32
        );
    }

    #[test]
    fn a_far_stop_runs_to_its_point_and_a_near_one_ends_here() {
        let Built::Path { points, flags, .. } =
            build(v(10.0, 0.0), &Wire::Stop, v(0.0, 0.0), 0.0, 7.0)
        else {
            panic!("a path");
        };
        assert_eq!(flags, STOP_FLAGS);
        assert_eq!(&points[1..], &[v(0.0, 0.0), v(10.0, 0.0), v(10.0, 0.0)]);
        assert_eq!(points[0], v(-1.0, 0.0), "a yard behind the facing");
        assert!(matches!(
            build(v(0.5, 0.0), &Wire::Stop, v(0.0, 0.0), 0.0, 7.0),
            Built::StopHere { .. }
        ));
    }

    #[test]
    fn a_smooth_path_runs_from_the_body_and_drops_a_first_point_on_it() {
        let w = Wire::Path {
            flags: SMOOTH,
            duration_ms: 1000,
            points: vec![v(0.0, 0.0), v(5.0, 0.0), v(10.0, 0.0)],
        };
        let Built::Path { points, end, .. } = build(v(0.0, 0.0), &w, v(0.0, 0.0), 0.0, 7.0) else {
            panic!("a path");
        };
        assert_eq!(
            points,
            vec![
                v(-1.0, 0.0),
                v(0.0, 0.0),
                v(5.0, 0.0),
                v(10.0, 0.0),
                v(10.0, 0.0)
            ]
        );
        assert_eq!(end, v(10.0, 0.0));
    }

    #[test]
    fn a_smooth_loop_runs_on_through_its_first_two_points() {
        let w = Wire::Path {
            flags: SMOOTH | CYCLIC,
            duration_ms: 1000,
            points: vec![v(5.0, 0.0), v(5.0, 5.0), v(0.0, 5.0)],
        };
        let Built::Path { points, end, .. } = build(v(0.0, 0.0), &w, v(0.0, 0.0), 0.0, 7.0) else {
            panic!("a path");
        };
        assert_eq!(
            &points[2..],
            &[
                v(5.0, 0.0),
                v(5.0, 5.0),
                v(0.0, 5.0),
                v(5.0, 0.0),
                v(5.0, 5.0)
            ]
        );
        assert_eq!(end, v(5.0, 0.0));
    }
}
