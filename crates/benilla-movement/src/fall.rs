//! The fall's closed form. A fall is kept as its start (`+0x84`), its starting vertical speed
//! (`+0xb8`, downward positive) and the ms since (`+0x80`), and every position on it is computed
//! from those three rather than integrated, so a long fall cannot drift with the frame rate.
//!
//! Under gravity `g` a body falls `t·(v + t·g/2)` until it reaches terminal speed, then at that
//! speed. Each function returns its result as the x87 leaves it in `ST(0)`, in `f64`.

use crate::block::MoveBlock;
use crate::flags::{FALLING, FALLING_FAR, SAFE_FALL};
use crate::x87::{ms_to_s, store};

/// Terminal speed (`0xb2d9e8`). It sits in writable data, but nothing in the client writes it.
pub const TERMINAL_VELOCITY: f32 = f32::from_bits(0x4270_978e);
/// Terminal speed under safe fall (`0xb2d9ec`), likewise never written.
pub const SAFE_FALL_TERMINAL_VELOCITY: f32 = f32::from_bits(0x40e0_0000);
/// Gravity, `g` (`0xa32f74`).
pub const GRAVITY: f32 = f32::from_bits(0x419a_542f);
/// `g/2` (`0xaa33ac`).
pub const HALF_GRAVITY: f32 = f32::from_bits(0x411a_542f);
/// `1/g` (`0xa37f8c`).
pub const INV_GRAVITY: f32 = f32::from_bits(0x3d54_536a);
/// `−1/g` (`0xaa33a8`).
const NEG_INV_GRAVITY: f32 = f32::from_bits(0xbd54_536a);
/// `2g` (`0xaa33d8`).
const TWO_GRAVITY: f32 = f32::from_bits(0x421a_542f);
/// `2/g` (`0xaa33d4`).
const TWO_OVER_GRAVITY: f32 = f32::from_bits(0x3dd4_536a);
/// `1/(2g)` (`0xaa33b0`).
const INV_TWO_GRAVITY: f32 = f32::from_bits(0x3cd4_536a);
/// `0.5` (`0x9e2ec4`).
const HALF: f32 = 0.5;
/// `2^-22`, the speed below which a body counts as at rest (`0x9ea27c`).
const REST_SPEED: f32 = f32::from_bits(0x3480_0000);
/// `−2^-22` (`0xaa33b4`).
const NEG_REST_SPEED: f32 = f32::from_bits(0xb480_0000);
/// `1/9` yd, the drop below the fall's start that latches [`FALLING_FAR`] (`0xa1ea9c`).
const FALLING_FAR_DROP: f32 = f32::from_bits(0x3de3_8e39);
/// The ms after which a fall with no starting speed latches [`FALLING_FAR`] (`0x75cfc2`).
const FALLING_FAR_MS: u32 = 500;

/// The terminal speed the safe-fall bit selects.
#[inline]
fn terminal(safe_fall: bool) -> f64 {
    f64::from(if safe_fall {
        SAFE_FALL_TERMINAL_VELOCITY
    } else {
        TERMINAL_VELOCITY
    })
}

/// A starting speed above terminal starts at terminal; a NaN is kept, as the binary's flag test
/// keeps it.
#[inline]
fn clamp_to_terminal(v: f32, terminal: f64) -> f64 {
    let v = f64::from(v);
    if v > terminal {
        terminal
    } else {
        v
    }
}

/// The vertical speed now: the starting speed plus `g·t`, capped at terminal (`0x986e10`).
pub fn fall_speed(b: &MoveBlock) -> f64 {
    let terminal = terminal(b.flags & SAFE_FALL != 0);
    let v = clamp_to_terminal(b.fall_velocity, terminal);
    let speed = v + ms_to_s(b.fall_time_ms) * f64::from(GRAVITY);
    if speed > terminal {
        terminal
    } else {
        speed
    }
}

/// Seconds from the fall's start to its peak, `−v/g`; zero when not falling (`0x986e80`).
pub fn peak_time(b: &MoveBlock) -> f64 {
    if b.flags & FALLING != 0 {
        f64::from(b.fall_velocity) * f64::from(NEG_INV_GRAVITY)
    } else {
        0.0
    }
}

/// Still rising from a take-off (`0x986ea0`): falling with a start speed other than zero, and
/// `fall_time · 0.001 < start speed · −1/g`, all from the block, with no clock of its own. A
/// downward speed, or a NaN on either side, never rises. The swim start (`0x730dd5`) and the
/// flight take-off (`0x73aad0`) wait on it.
pub fn rising(b: &MoveBlock) -> bool {
    // `0x986eba`: an equal zero is no speed; a NaN goes on to the time test, which it fails.
    if b.flags & FALLING == 0 || f64::from(b.fall_velocity) == 0.0 {
        return false;
    }
    let apex = f64::from(b.fall_velocity) * f64::from(NEG_INV_GRAVITY);
    // `0x986ed0`: the ms by an unsigned `fild`, times `0.001f`; `0x986eeb`: strict, unordered no.
    ms_to_s(b.fall_time_ms) < apex
}

/// How far a body starting at `velocity` falls in `time` seconds, downward positive
/// (`0x986f00`, stdcall `(time, safe_fall, velocity)`).
pub fn drop_after(time: f32, safe_fall: bool, velocity: f32) -> f64 {
    let terminal = terminal(safe_fall);
    let v = clamp_to_terminal(velocity, terminal);
    let time = f64::from(time);
    let reached = f64::from(GRAVITY) * time + v;
    // `0x986f3b`: the parity jump takes greater and unordered to the terminal leg.
    if reached > terminal || reached.is_nan() {
        // The time it takes to reach terminal, then terminal speed for the rest.
        let accel = (terminal - v) * f64::from(INV_GRAVITY);
        terminal * (time - accel) + (v + f64::from(HALF_GRAVITY) * accel) * accel
    } else {
        time * (v + time * f64::from(HALF_GRAVITY))
    }
}

/// The height a fall of `time_ms` from the current height started at, `z + D(t)` (`0x986f70`).
pub fn start_height_for(b: &MoveBlock, time_ms: u32) -> f64 {
    let d = drop_after(
        store(ms_to_s(time_ms)),
        b.flags & SAFE_FALL != 0,
        b.fall_velocity,
    );
    d + f64::from(b.position.z)
}

/// How far the body has fallen from the fall's highest point, never negative (`0x986fb0`). A
/// falling or parabolic spline measures its own fall from rest under its vertical acceleration.
pub fn drop_below_apex(b: &MoveBlock) -> f64 {
    if let Some(s) = b.spline.filter(|s| s.flags & 0xa00 != 0) {
        let t = ms_to_s(s.time_ms.wrapping_sub(s.effect_start_ms));
        let velocity = store(-(f64::from(s.vertical_acceleration) * t * f64::from(HALF)));
        return drop_after(store(t), false, velocity);
    }
    let mut d = f64::from(b.fall_start_z) - f64::from(b.position.z);
    let v = f64::from(b.fall_velocity);
    // A body still rising has `v²/2g` of climb left above its start.
    if v < f64::from(NEG_REST_SPEED) {
        d += v * v * f64::from(INV_TWO_GRAVITY);
    }
    if 0.0 > d {
        0.0
    } else {
        d
    }
}

/// Whether a landing reports itself: a drop below the apex over `1/36` yd (`0xa3f854`) sends
/// the fall's landing, which stands in for the step's move message (`0x73d4cc`, `0x6eb255`).
pub fn landing_reported(b: &MoveBlock) -> bool {
    drop_below_apex(b) > f64::from(f32::from_bits(0x3ce3_8e39))
}

/// The fall's drop after `time_ms`, relative to the fall's start when falling: `D(t) + (z − z₀)`,
/// in that grouping (`0x987050`, `fld z; fsub [+0x84]; faddp`).
pub fn drop_since_start(b: &MoveBlock, time_ms: u32, z: f32) -> f64 {
    let d = drop_after(
        store(ms_to_s(time_ms)),
        b.flags & SAFE_FALL != 0,
        b.fall_velocity,
    );
    if b.flags & FALLING != 0 {
        d + (f64::from(z) - f64::from(b.fall_start_z))
    } else {
        d
    }
}

/// [`drop_since_start`] at the current height (`0x9870d0`).
pub fn drop_since_start_here(b: &MoveBlock, time_ms: u32) -> f64 {
    drop_since_start(b, time_ms, b.position.z)
}

/// Seconds a body falling from rest takes to fall `distance` (`0x988220`, cdecl).
pub fn time_to_drop_from_rest(distance: f32, safe_fall: bool) -> f64 {
    let terminal = terminal(safe_fall);
    let accel = f64::from(INV_GRAVITY) * terminal;
    let accel_distance = accel * terminal * f64::from(HALF);
    let d = f64::from(distance);
    if d < accel_distance {
        if 0.0 < d {
            (d * f64::from(TWO_OVER_GRAVITY)).sqrt()
        } else {
            0.0
        }
    } else {
        (d - accel_distance) / terminal + accel
    }
}

/// Seconds from the fall's start until it has fallen `distance` from its start speed; with
/// `upward`, the earlier root, when a rising body passes that height on the way up, or zero when
/// it never does (`0x988280`).
pub fn time_to_drop(b: &MoveBlock, distance: f32, upward: bool) -> f64 {
    let safe_fall = b.flags & SAFE_FALL != 0;
    let terminal = terminal(safe_fall);
    let v = clamp_to_terminal(b.fall_velocity, terminal);
    if v.abs() < f64::from(REST_SPEED) {
        return time_to_drop_from_rest(distance, safe_fall);
    }
    let d = f64::from(distance);
    let discriminant = v * v + f64::from(TWO_GRAVITY) * d;
    let root = if 0.0 < discriminant {
        discriminant.sqrt()
    } else {
        0.0
    };
    let time_up = (-v - root) * f64::from(INV_GRAVITY);
    let time_down = (root - v) * f64::from(INV_GRAVITY);
    let accel = f64::from(INV_GRAVITY) * (terminal - v);
    // `0x98831f`: equal and unordered keep the quadratic root.
    let fallen = if time_down > accel {
        (d - (v + accel * f64::from(HALF_GRAVITY)) * accel) / terminal + accel
    } else {
        time_down
    };
    if upward {
        // `0x98835a`: only a root below zero is refused, so a NaN root is returned.
        if time_up < 0.0 {
            0.0
        } else {
            time_up
        }
    } else {
        fallen
    }
}

/// Latches [`FALLING_FAR`] once a fall has dropped `1/9` yd below its start, or, with no starting
/// speed, once it has lasted 500 ms; never under safe fall (`0x75cf80`).
pub fn latch_far_fall(b: &mut MoveBlock) {
    if b.flags & (FALLING_FAR | SAFE_FALL) != 0 {
        return;
    }
    // `0x75cfa0`: only an exact zero speed takes the time leg; a NaN takes the drop leg.
    if b.flags & FALLING != 0 && b.fall_velocity != 0.0 {
        let below = f64::from(b.fall_start_z) - f64::from(FALLING_FAR_DROP);
        // `0x75cfb6`: only a start still above the body by less than the drop is refused.
        if below < f64::from(b.position.z) {
            return;
        }
        b.flags |= FALLING_FAR;
    } else if b.fall_time_ms >= FALLING_FAR_MS {
        b.flags |= FALLING_FAR;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::SplineFall;
    use crate::math::Vec3;

    /// The jump's launch speed, `−7.955547` (as the client stores it in `+0xb8`).
    const JUMP: f32 = f32::from_bits(0xc0fe_93d7);

    fn falling(velocity: f32, time_ms: u32) -> MoveBlock {
        MoveBlock {
            flags: FALLING,
            fall_velocity: velocity,
            fall_time_ms: time_ms,
            ..MoveBlock::default()
        }
    }

    fn close(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn the_constants_are_the_binarys() {
        assert_eq!(TERMINAL_VELOCITY, 60.148_003);
        assert_eq!(SAFE_FALL_TERMINAL_VELOCITY, 7.0);
        assert_eq!(GRAVITY, 19.291_105);
        assert_eq!(HALF_GRAVITY, 9.645_553);
        assert_eq!(INV_GRAVITY, 0.051_837_362);
        assert_eq!(FALLING_FAR_DROP, 0.111_111_11);
    }

    #[test]
    fn the_speed_grows_by_g_and_stops_at_terminal() {
        let one_s = fall_speed(&falling(0.0, 1000));
        assert_eq!(one_s, ms_to_s(1000) * f64::from(GRAVITY));
        assert_eq!(
            fall_speed(&falling(0.0, 10_000)),
            f64::from(TERMINAL_VELOCITY)
        );
        let mut feather = falling(0.0, 1000);
        feather.flags |= SAFE_FALL;
        assert_eq!(fall_speed(&feather), 7.0);
        // A start above terminal starts at terminal: it never exceeds it.
        assert_eq!(fall_speed(&falling(100.0, 0)), f64::from(TERMINAL_VELOCITY));
    }

    /// The rising test's bounds (`0x986ea0`): no fall, or a fall without a start speed, never
    /// rises; a jump rises while `t·0.001 < v·−1/g`, strictly; a downward start, or a NaN, never.
    #[test]
    fn the_rising_test() {
        assert!(!rising(&MoveBlock::default()), "no fall");
        assert!(!rising(&falling(0.0, 0)), "a fall from rest");
        // `−7` tops out at 362.86 ms.
        assert!(rising(&falling(-7.0, 362)));
        assert!(!rising(&falling(-7.0, 363)));
        let mut still = falling(-7.0, 0);
        still.flags = 0;
        assert!(!rising(&still), "a speed without FALLING");
        assert!(!rising(&falling(7.0, 0)), "downward");
        assert!(!rising(&falling(f32::NAN, 0)), "NaN");
        // The jump's own speed (`0xaa33dc`) tops out at 412.39 ms: the compare is of the ms
        // count, never a clock.
        let jump = crate::block::JUMP_VELOCITY;
        assert!(rising(&falling(jump, 412)));
        assert!(!rising(&falling(jump, 413)));
    }

    #[test]
    fn a_jump_tops_out_after_v_over_g_and_climbs_v2_over_2g() {
        let peak = peak_time(&falling(JUMP, 0));
        assert!(close(peak, 7.955_547 / 19.291_105, 1e-6), "{peak}");
        assert_eq!(peak_time(&MoveBlock::default()), 0.0);
        // At the peak the jump has risen v²/2g, 1.640 yd.
        let rise = -drop_after(store(peak), false, JUMP);
        assert!(close(rise, 1.640_42, 1e-4), "{rise}");
    }

    #[test]
    fn the_distance_is_continuous_across_the_terminal_split() {
        // From rest, terminal arrives after T/g = 3.118 s.
        let split = f64::from(TERMINAL_VELOCITY) / f64::from(GRAVITY);
        let below = drop_after(store(split - 1e-4), false, 0.0);
        let above = drop_after(store(split + 1e-4), false, 0.0);
        assert!(close(below, above, 0.02), "{below} {above}");
        // One second from rest: g/2.
        assert!(close(
            drop_after(1.0, false, 0.0),
            f64::from(HALF_GRAVITY),
            1e-6
        ));
        // Past the split, the rest of the time at terminal.
        let d10 = drop_after(10.0, false, 0.0);
        let d11 = drop_after(11.0, false, 0.0);
        assert!(close(d11 - d10, f64::from(TERMINAL_VELOCITY), 1e-3));
    }

    #[test]
    fn the_time_from_rest_inverts_the_drop() {
        for t in [0.25f32, 1.0, 3.0, 5.0, 20.0] {
            let d = store(drop_after(t, false, 0.0));
            let back = time_to_drop_from_rest(d, false);
            assert!(close(back, f64::from(t), 1e-4), "{t}: {back}");
        }
        assert_eq!(time_to_drop_from_rest(0.0, false), 0.0);
        assert_eq!(time_to_drop_from_rest(-1.0, false), 0.0);
    }

    #[test]
    fn the_time_to_a_drop_inverts_the_drop_from_a_jump() {
        let b = falling(JUMP, 0);
        // On the way down, below and past the terminal split.
        for t in [0.6f32, 1.5, 4.0] {
            let d = store(drop_after(t, false, JUMP));
            let back = time_to_drop(&b, d, false);
            assert!(close(back, f64::from(t), 1e-4), "{t}: {back}");
        }
        // On the way up, the height is passed at the earlier root.
        let up = store(drop_after(0.2, false, JUMP));
        assert!(close(time_to_drop(&b, up, true), 0.2, 1e-4));
        // A drop that the rise never passes upward has no upward root.
        assert_eq!(time_to_drop(&b, 1.0, true), 0.0);
        // At rest, the same as the fall from rest.
        assert_eq!(
            time_to_drop(&falling(0.0, 0), 3.0, false),
            time_to_drop_from_rest(3.0, false)
        );
    }

    #[test]
    fn the_relative_drop_groups_the_height_change_first() {
        // At 733 ms on a jump, `D + (z − z₀)` and `(D + z) − z₀` differ in the last bit.
        let b = MoveBlock {
            fall_start_z: 12.5,
            ..falling(JUMP, 0)
        };
        let r = drop_since_start(&b, 733, 10.25);
        assert_eq!(r.to_bits(), 0xc007_3115_3a05_24e2);
        let d = drop_after(store(ms_to_s(733)), false, JUMP);
        assert_ne!(r.to_bits(), ((d + 10.25) - 12.5).to_bits());
        // Not falling, the drop alone.
        let still = MoveBlock { flags: 0, ..b };
        assert_eq!(drop_since_start(&still, 733, 10.25), d);
        let here = MoveBlock {
            position: Vec3 {
                z: 10.25,
                ..Vec3::default()
            },
            ..b
        };
        assert_eq!(drop_since_start_here(&here, 733), r);
    }

    #[test]
    fn the_start_elevation_adds_the_drop_to_the_height() {
        let b = MoveBlock {
            position: Vec3 {
                z: 50.0,
                ..Vec3::default()
            },
            ..falling(0.0, 0)
        };
        let d = drop_after(store(ms_to_s(1000)), false, 0.0);
        assert_eq!(start_height_for(&b, 1000), d + 50.0);
    }

    #[test]
    fn the_drop_below_the_apex_counts_the_climb_left_and_is_never_negative() {
        let mut b = MoveBlock {
            fall_start_z: 10.0,
            position: Vec3 {
                z: 7.0,
                ..Vec3::default()
            },
            ..falling(0.0, 0)
        };
        assert_eq!(drop_below_apex(&b), 3.0);
        // Still rising: the start is v²/2g lower than the apex.
        b.fall_velocity = JUMP;
        let apex = f64::from(JUMP) * f64::from(JUMP) * f64::from(INV_TWO_GRAVITY);
        assert_eq!(drop_below_apex(&b), 3.0 + apex);
        b.position.z = 20.0;
        b.fall_velocity = 0.0;
        assert_eq!(drop_below_apex(&b), 0.0);
    }

    #[test]
    fn a_falling_spline_measures_its_own_fall_from_rest() {
        let b = MoveBlock {
            spline: Some(SplineFall {
                flags: 0x200,
                time_ms: 1500,
                effect_start_ms: 500,
                vertical_acceleration: 0.0,
                fall_time_ms: 0,
                position: Default::default(),
            }),
            ..MoveBlock::default()
        };
        assert_eq!(
            drop_below_apex(&b),
            drop_after(store(ms_to_s(1000)), false, 0.0)
        );
        // Without the falling or parabolic bit, the block's own fall.
        let plain = MoveBlock {
            spline: Some(SplineFall {
                flags: 0x100,
                ..b.spline.unwrap()
            }),
            ..b
        };
        assert_eq!(drop_below_apex(&plain), 0.0);
    }

    #[test]
    fn a_far_fall_latches_by_drop_or_by_time() {
        let mut b = MoveBlock {
            fall_start_z: 10.0,
            position: Vec3 {
                z: 9.95,
                ..Vec3::default()
            },
            ..falling(1.0, 0)
        };
        latch_far_fall(&mut b);
        assert_eq!(b.flags & FALLING_FAR, 0);
        b.position.z = 9.8;
        latch_far_fall(&mut b);
        assert_ne!(b.flags & FALLING_FAR, 0);

        // No starting speed: by time alone, at 500 ms.
        let mut b = falling(0.0, 499);
        latch_far_fall(&mut b);
        assert_eq!(b.flags & FALLING_FAR, 0);
        b.fall_time_ms = 500;
        latch_far_fall(&mut b);
        assert_ne!(b.flags & FALLING_FAR, 0);

        // Never under safe fall.
        let mut b = falling(0.0, 5000);
        b.flags |= SAFE_FALL;
        latch_far_fall(&mut b);
        assert_eq!(b.flags & FALLING_FAR, 0);
    }

    #[test]
    fn a_jump_landing_reports_itself_and_a_curb_step_does_not() {
        let jump = MoveBlock {
            fall_velocity: JUMP,
            fall_start_z: 10.0,
            position: Vec3::new(0.0, 0.0, 10.0),
            ..Default::default()
        };
        assert!(landing_reported(&jump), "the climb above the start counts");
        let curb = MoveBlock {
            fall_start_z: 10.02,
            position: Vec3::new(0.0, 0.0, 10.0),
            ..Default::default()
        };
        assert!(
            !landing_reported(&curb),
            "a drop under 1/36 yd sends the move's own message"
        );
        let ledge = MoveBlock {
            fall_start_z: 10.03,
            ..curb
        };
        assert!(landing_reported(&ledge));
    }
}
