//! Where the movement flags carry the body from its anchor: the displacement after a time along
//! a line, a climb, a turning arc, a pitching arc or both, and the facing and pitch the turn and
//! pitch bits reach. The frame's move ([`crate::apply`]) aims at the anchor plus this.

use crate::block::MoveBlock;
use crate::flags::{
    ASCENDING, DESCENDING, FALLING, LEFT, PITCH_DOWN, PITCH_UP, RIGHT, STRAFE_LEFT, STRAFE_RIGHT,
};
use crate::math::Vec3;
use crate::x87::{fild_u32, store, MS_TO_S};

/// The flags whose motion a plot carries: the four moves, a fall, ascending and descending.
pub const PLOTTED: u32 = 0x00c0_100f;
/// The share of its rate a turn or pitch keeps while the body moves (`0x9e9ee4`).
const MOVING_RATE: f32 = 0.75;
/// `1/√2`, each axis's share of a diagonal climb (`0x9e8d48`).
const DIAGONAL: f32 = f32::from_bits(0x3f35_04f3);
/// `−1/√2`, a descent's vertical share (`0xaa33d0`).
const DESCENT: f32 = f32::from_bits(0xbf35_04f3);
/// `2π` as the client keeps it (`0xb2d9f0`).
const TWO_PI: f32 = f32::from_bits(0x40c9_0fdb);
/// The second-word bit that keeps the full turn rate while moving (`+0x48`).
const FULL_SPEED_TURNING: u16 = 0x8;
/// The second-word bit that keeps the full pitch rate while moving (`+0x48`).
const FULL_SPEED_PITCHING: u16 = 0x10;

/// The arc a turn or pitch rate draws: the radius `speed / rate` and the angle `rate · t`,
/// with the angle's sine and cosine (`fsincos`), each stored as the binary stores it.
struct Arc {
    radius: f64,
    sin: f64,
    cos: f64,
}

impl Arc {
    fn new(speed: f64, rate: f64, t: f32) -> Self {
        let radius = f64::from(store(speed / rate));
        let angle = f64::from(store(rate * f64::from(t)));
        let (s, c) = angle.sin_cos();
        Self {
            radius,
            sin: f64::from(store(s)),
            cos: f64::from(store(c)),
        }
    }

    /// The arc's sideways part, `r − r·cos`, and its forward part, `r·sin`.
    fn parts(&self) -> (f64, f64) {
        (self.radius - self.cos * self.radius, self.sin * self.radius)
    }
}

impl MoveBlock {
    /// The turn rate the turn bits ask for (`0x987770`): `+0xac` left, its negation right, kept
    /// at three quarters while a plotted flag moves the body unless the second word keeps it
    /// full.
    fn turn_speed(&self) -> f64 {
        let rate = if self.flags & LEFT != 0 {
            f64::from(self.turn_rate)
        } else if self.flags & RIGHT != 0 {
            -f64::from(self.turn_rate)
        } else {
            0.0
        };
        if self.flags & PLOTTED != 0 && self.flags2 & FULL_SPEED_TURNING == 0 {
            rate * f64::from(MOVING_RATE)
        } else {
            rate
        }
    }

    /// The pitch rate the pitch bits ask for (`0x9877d0`), as [`Self::turn_speed`] with `+0xb0`.
    fn pitch_speed(&self) -> f64 {
        let rate = if self.flags & PITCH_UP != 0 {
            f64::from(self.pitch_rate)
        } else if self.flags & PITCH_DOWN != 0 {
            -f64::from(self.pitch_rate)
        } else {
            0.0
        };
        if self.flags & PLOTTED != 0 && self.flags2 & FULL_SPEED_PITCHING == 0 {
            rate * f64::from(MOVING_RATE)
        } else {
            rate
        }
    }

    /// The facing `t` seconds from the anchor (`0x987770`): the anchor's plus the turn, taken
    /// modulo `2π` (`0x88d93a`, `fprem`) and lifted into `[0, 2π)` when negative.
    pub fn plot_facing(&self, t: f32) -> f64 {
        let r =
            (self.turn_speed() * f64::from(t) + f64::from(self.anchor_facing)) % f64::from(TWO_PI);
        // `0x9877bf`: only an ordered `r < 0` takes the lift.
        if r < 0.0 {
            r + f64::from(TWO_PI)
        } else {
            r
        }
    }

    /// The pitch `t` seconds from the anchor (`0x9877d0`): the anchor's plus the pitch turn,
    /// modulo `2π`.
    pub fn plot_pitch(&self, t: f32) -> f64 {
        (self.pitch_speed() * f64::from(t) + f64::from(self.anchor_pitch)) % f64::from(TWO_PI)
    }

    /// Along the move direction (`0x9876b0`).
    fn plot_straight(&self, t: f32) -> Vec3 {
        let (t, s) = (f64::from(t), f64::from(self.current_speed));
        let d = self.move_dir;
        Vec3::new(
            store(f64::from(d.x) * t * s),
            store(f64::from(d.y) * t * s),
            store(t * f64::from(d.z) * s),
        )
    }

    /// A climb or a descent along the ground direction at 45° (`0x987700`).
    fn plot_ascend_descend(&self, t: f32) -> Vec3 {
        let k = f64::from(DIAGONAL);
        let (x, y) = (
            f64::from(self.move_dir_2d.x) * k,
            f64::from(self.move_dir_2d.y) * k,
        );
        let v = if self.flags & ASCENDING != 0 {
            k
        } else {
            f64::from(DESCENT)
        };
        let (t, s) = (f64::from(t), f64::from(self.current_speed));
        Vec3::new(store(x * t * s), store(y * t * s), store(v * t * s))
    }

    /// A turning arc on the ground plane (`0x987a00`), climbing at 45° while ascending or
    /// descending, rising with the anchor's pitch for a forward or backward move.
    fn plot_turning(&self, t: f32) -> Vec3 {
        let s = f64::from(self.current_speed);
        let a = Arc::new(s, self.turn_speed(), t);
        let (u, v) = a.parts();
        let (dx, dy) = (f64::from(self.move_dir_2d.x), f64::from(self.move_dir_2d.y));
        let x = dx * v - dy * u;
        let y = v * dy + u * dx;
        let k = f64::from(DIAGONAL);
        let rise = s * f64::from(t);
        if self.flags & ASCENDING != 0 {
            Vec3::new(store(x * k), store(y * k), store(rise * k))
        } else if self.flags & DESCENDING != 0 {
            Vec3::new(store(x * k), store(y * k), store(rise * f64::from(DESCENT)))
        } else if self.flags & 0x3 != 0 {
            let (pc, ps) = (f64::from(self.pitch_cos), f64::from(self.pitch_sin));
            Vec3::new(store(x * pc), store(y * pc), store(ps * s * f64::from(t)))
        } else {
            Vec3::new(store(x), store(y), 0.0)
        }
    }

    /// A pitching arc in the vertical plane of the ground direction (`0x987950`).
    fn plot_pitching(&self, t: f32) -> Vec3 {
        let a = Arc::new(f64::from(self.current_speed), self.pitch_speed(), t);
        let (u, v) = a.parts();
        let (pc, ps) = (f64::from(self.pitch_cos), f64::from(self.pitch_sin));
        let flat = v * pc - u * ps;
        Vec3::new(
            store(flat * f64::from(self.move_dir_2d.x)),
            store(flat * f64::from(self.move_dir_2d.y)),
            store(u * pc + v * ps),
        )
    }

    /// A turning and pitching spiral (`0x987820`): each arc at `speed/√2` over its own rate.
    fn plot_spiral(&self, t: f32) -> Vec3 {
        let (tr, pr) = (self.turn_speed(), self.pitch_speed());
        let sk = f64::from(self.current_speed) * f64::from(DIAGONAL);
        let rt = f64::from(store(sk / tr));
        let rp = f64::from(store(sk / pr));
        let at = f64::from(store(tr * f64::from(t)));
        let ap = f64::from(store(pr * f64::from(t)));
        let (st, ct) = at.sin_cos();
        let (st, ct) = (f64::from(store(st)), f64::from(store(ct)));
        let (sp, cp) = ap.sin_cos();
        let (sp, cp) = (f64::from(store(sp)), f64::from(store(cp)));
        let v = st * rt;
        let u = rt - ct * rt;
        let (dx, dy) = (f64::from(self.move_dir_2d.x), f64::from(self.move_dir_2d.y));
        let w = rp - cp * rp;
        Vec3::new(
            store(dx * v - dy * u),
            store(v * dy + u * dx),
            store(w * f64::from(self.pitch_cos) + rp * sp * f64::from(self.pitch_sin)),
        )
    }

    /// Where the flags carry the body `ms` from its anchor (`0x987d00`, `0x987b50`): the turn
    /// bits write the facing and the pitch bits the pitch, then the move bits, the climb and
    /// the turn or pitch pick the path. A turn counts only off the ground's fall, a pitch only
    /// without a climb. Returns the displacement and the plotted flags (`flags & 0xc0100f`).
    pub fn plot(&mut self, ms: u32) -> (Vec3, u32) {
        if ms == 0 {
            return (Vec3::default(), self.flags & PLOTTED);
        }
        let t64 = fild_u32(ms) * f64::from(MS_TO_S);
        let t = store(t64);
        let mut kind = 0u32;
        if self.flags & (LEFT | RIGHT) != 0 {
            self.facing = store(self.plot_facing(t));
            if self.flags & FALLING == 0 {
                kind = 2;
            }
        }
        if self.flags & (PITCH_UP | PITCH_DOWN) != 0 {
            self.pitch = store(self.plot_pitch(t));
            kind |= if self.flags & (ASCENDING | DESCENDING) == 0 {
                8
            } else {
                0x10
            };
        } else if self.flags & (ASCENDING | DESCENDING) != 0 {
            kind |= 0x10;
        }
        if self.flags & 0x3 != 0 {
            kind |= 1;
        }
        if self.flags & (STRAFE_LEFT | STRAFE_RIGHT) != 0 {
            kind |= 4;
        }
        // `0x987bf5`: the case table at `0x987ce4` into the paths at `0x987cc8`.
        let d = match kind {
            1 | 4 | 5 | 12 => self.plot_straight(t),
            3 | 6 | 7 | 14 | 19 | 22 | 23 => self.plot_turning(t),
            9 | 13 => self.plot_pitching(t),
            11 | 15 => self.plot_spiral(t),
            17 | 20 | 21 => self.plot_ascend_descend(t),
            16 | 18 => {
                // `0x987c03`: the time left on the stack is the unrounded one unless a turn or
                // pitch plot reloaded it.
                let t = if self.flags & 0xf0 != 0 {
                    f64::from(t)
                } else {
                    t64
                };
                let v = t * f64::from(self.current_speed);
                let z = if self.flags & ASCENDING != 0 { v } else { -v };
                Vec3::new(0.0, 0.0, store(z))
            }
            _ => Vec3::default(),
        };
        (d, self.flags & PLOTTED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flags::FORWARD;
    use crate::math::Vec2;

    fn runner() -> MoveBlock {
        MoveBlock {
            flags: FORWARD,
            current_speed: 7.0,
            turn_rate: std::f32::consts::PI,
            pitch_rate: std::f32::consts::PI,
            move_dir: Vec3::new(1.0, 0.0, 0.0),
            move_dir_2d: Vec2::new(1.0, 0.0),
            pitch_cos: 1.0,
            ..MoveBlock::default()
        }
    }

    #[test]
    fn a_straight_run_goes_speed_times_the_clients_seconds() {
        let mut b = runner();
        let (d, plotted) = b.plot(1000);
        // `0.001f` is not `0.001`: a second is `1000 · 0.0010000000474974513`.
        assert_eq!(
            d.x,
            store(1.0 * store(1000.0 * f64::from(MS_TO_S)) as f64 * 7.0)
        );
        assert_eq!((d.y, d.z), (0.0, 0.0));
        assert_eq!(plotted, FORWARD);
    }

    #[test]
    fn a_turn_in_place_writes_the_facing_and_plots_nothing() {
        let mut b = MoveBlock {
            flags: LEFT,
            ..runner()
        };
        let (d, plotted) = b.plot(500);
        assert_eq!(d, Vec3::default());
        assert_eq!(plotted, 0);
        assert!((b.facing - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
    }

    #[test]
    fn a_right_turn_from_north_wraps_into_zero_to_two_pi() {
        let mut b = MoveBlock {
            flags: RIGHT,
            ..runner()
        };
        b.plot(500);
        assert!((b.facing - 3.0 * std::f32::consts::FRAC_PI_2).abs() < 1e-5);
    }

    #[test]
    fn a_turning_run_draws_an_arc_at_three_quarters_of_the_turn_rate() {
        let mut b = MoveBlock {
            flags: FORWARD | LEFT,
            ..runner()
        };
        let (d, _) = b.plot(1000);
        let rate = std::f64::consts::PI * 0.75;
        let r = 7.0 / rate;
        // The arc's chord: forward `r·sin`, left `r − r·cos`.
        assert!((f64::from(d.x) - r * rate.sin()).abs() < 1e-4, "{d:?}");
        assert!(
            (f64::from(d.y) - (r - r * rate.cos())).abs() < 1e-4,
            "{d:?}"
        );
    }

    #[test]
    fn a_turn_in_a_fall_keeps_the_straight_path() {
        let mut b = MoveBlock {
            flags: FORWARD | LEFT | FALLING,
            ..runner()
        };
        let (d, plotted) = b.plot(1000);
        assert_eq!(d.y, 0.0);
        assert_eq!(plotted, FORWARD | FALLING);
    }

    #[test]
    fn an_ascent_alone_climbs_at_the_speed_and_with_a_move_at_45_degrees() {
        let mut b = MoveBlock {
            flags: ASCENDING,
            ..runner()
        };
        let (d, _) = b.plot(1000);
        assert_eq!((d.x, d.y), (0.0, 0.0));
        assert!((d.z - 7.0).abs() < 1e-4);
        b.flags = ASCENDING | FORWARD;
        let (d, _) = b.plot(1000);
        assert!((d.x - d.z).abs() < 1e-6 && (d.z - 7.0 / 2f32.sqrt()).abs() < 1e-4);
        b.flags = DESCENDING | FORWARD;
        let (d, _) = b.plot(1000);
        assert!((d.x + d.z).abs() < 1e-6);
    }

    #[test]
    fn no_time_plots_nothing() {
        let mut b = runner();
        assert_eq!(b.plot(0), (Vec3::default(), FORWARD));
    }
}
