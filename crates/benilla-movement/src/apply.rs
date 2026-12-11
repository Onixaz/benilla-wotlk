//! A frame's movement for the unit the client moves: the frame's span cut to 250 ms, the rest
//! given up as skipped time; the span cut again at the heartbeat's deadline; each piece plotted
//! from the anchor ([`crate::plot`]) and resolved against the world ([`Resolve::frame`]).

use crate::frame::in_world;
use crate::math::Vec3;
use crate::plot::PLOTTED;
use crate::resolve::Resolve;
use crate::x87::store;

/// The longest span a frame moves the unit; the rest is skipped (`0x6f0a12`, `0xfa`).
pub const MAX_SPAN_MS: u32 = 250;
/// The flags that run the movement at all: the plotted ones, the turns and pitches, and hover.
const RUNS: u32 = 0x40c0_10ff;
/// The block's internal bit with which the unit's movement does not run (`0x6f0ad9`).
const HELD: u32 = 0x200;
/// `MOVEMENTFLAG_HOVER`.
const HOVER: u32 = 0x4000_0000;
/// `MOVEMENTFLAG_ROOT`.
const ROOT: u32 = 0x800;
/// The second-word bits of an interpolated move, turn or pitch, which blend toward a relayed
/// status; never on the unit the client moves.
const INTERPOLATED: u16 = 0x1c00;
/// The margin the move's start must lie inside the world by (`0xa4040c`, `2.0`, read at `0x6eac43`).
const START_MARGIN: f32 = 2.0;

/// What a frame's update did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Update {
    /// The ms given up to the 250 ms cap.
    pub skipped: u32,
    /// A step in it ended a fall.
    pub landed: bool,
    /// The time the heartbeat went at, when one did.
    pub heartbeat: Option<u32>,
}

impl Resolve<'_, '_> {
    /// The unit's update for the frame from `last` to `now` (`0x6f09f0`), for the unit the
    /// client moves with no spline: a span over 250 ms gives up the rest ([`crate::resolve::Unit::skip_time`]);
    /// the span is cut at the heartbeat's `deadline` while a plotted flag moves the body, and
    /// the heartbeat goes once the body's time reaches it ([`crate::resolve::Unit::heartbeat`]).
    /// The internal held bit (`0x200`) moves nothing and pushes the deadline instead.
    pub fn update(&mut self, now: u32, last: u32) -> Update {
        let mut out = Update::default();
        let mut span = now.wrapping_sub(last);
        let mut at = last;
        if span > MAX_SPAN_MS {
            let skip = span - MAX_SPAN_MS;
            at = at.wrapping_add(skip);
            self.unit.skip_time(self.block, skip);
            out.skipped = skip;
            span = MAX_SPAN_MS;
        } else if span == 0 {
            return out;
        }
        let mut done = 0u32;
        while done < span {
            let mut piece = span - done;
            if self.block.flags & PLOTTED != 0 && self.block.live_spline().is_none() {
                // `0x6f0aa8`: unsigned, so a deadline behind the body leaves the piece whole.
                let to_deadline = self.unit.heartbeat_deadline().wrapping_sub(at);
                if to_deadline < piece {
                    piece = to_deadline;
                }
            }
            at = at.wrapping_add(piece);
            if piece != 0 {
                let f = self.block.flags;
                if f & RUNS != 0 {
                    if f & HELD != 0 {
                        self.unit.delay_heartbeat(piece);
                    } else {
                        out.landed |= self.apply(at, piece);
                        let b = &*self.block;
                        // `0x6f0b28`: signed, the heartbeat goes once the deadline is reached.
                        if b.flags & PLOTTED != 0
                            && b.live_spline().is_none()
                            && (at.wrapping_sub(self.unit.heartbeat_deadline()) as i32) >= 0
                        {
                            self.unit.heartbeat(self.block, at);
                            out.heartbeat = Some(at);
                        }
                    }
                }
            }
            done = done.wrapping_add(piece);
            if piece == 0 {
                break;
            }
        }
        out
    }

    /// Moves the body through `ms` ending at `time` (`0x6eac40`): from a start inside the world,
    /// while a plotted flag, a turn or pitch or an unrooted hover runs, each pass adds its ms to
    /// the anchor's clock, plots the flags from the anchor (which writes the facing and pitch)
    /// and moves the body there ([`Self::request_move`]); a pass with nothing plotted and no
    /// hover ends it. Whether a fall ended.
    pub fn apply(&mut self, time: u32, ms: u32) -> bool {
        if !in_world(self.block.position, START_MARGIN) || ms == 0 {
            return false;
        }
        let mut landed = false;
        let mut done = 0u32;
        while done < ms {
            let f = self.block.flags;
            if f & 0x00c0_10ff == 0 && (f & HOVER == 0 || f & ROOT != 0) {
                break;
            }
            let left = ms - done;
            let b = &mut *self.block;
            b.anchor_elapsed_ms = b.anchor_elapsed_ms.wrapping_add(left);
            let elapsed = b.anchor_elapsed_ms;
            let (d, plotted) = b.plot(elapsed);
            if plotted == 0 && b.flags & HOVER == 0 {
                return landed;
            }
            debug_assert!(
                b.flags2 & INTERPOLATED == 0,
                "an interpolated move on our unit"
            );
            let (used, fell) = self.request_move(time.wrapping_sub(left), left, d);
            landed |= fell;
            done = done.wrapping_add(used);
        }
        landed
    }

    /// Moves the body toward its anchor plus `plot` (`0x6e9e20`), for the unit the client moves:
    /// the frame's resolution from where it stands ([`Self::frame`]). Returns the ms it used
    /// and whether a fall ended.
    pub fn request_move(&mut self, time: u32, ms: u32, plot: Vec3) -> (u32, bool) {
        let a = self.block.anchor_position;
        let p = self.block.position;
        // `0x6e9e38`: the target is kept on the stack (`fst`), so the delta is one rounding.
        let delta = Vec3::new(
            store((f64::from(plot.x) + f64::from(a.x)) - f64::from(p.x)),
            store((f64::from(a.y) + f64::from(plot.y)) - f64::from(p.y)),
            store((f64::from(a.z) + f64::from(plot.z)) - f64::from(p.z)),
        );
        let before = self.unit.traces_frames().then_some(*self.block);
        let f = self.frame(time, ms, delta);
        if let Some(before) = before {
            self.unit.framed(&before, time, ms, delta, self.block, &f);
        }
        (f.used, f.landed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MoveBlock;
    use crate::flags::FORWARD;
    use crate::gather::Gather;
    use crate::lists::FacetLists;
    use crate::math::{Bounds, Facet, Plane};
    use crate::query::Mover;
    use crate::resolve::{StepEvents, Unit};

    #[derive(Default)]
    struct Log {
        skipped: u32,
        deadline: u32,
        beats: Vec<u32>,
    }

    impl Unit for Log {
        fn set_transport(&mut self, _: &mut MoveBlock, _: u64) -> bool {
            false
        }
        fn skip_time(&mut self, _: &MoveBlock, ms: u32) {
            self.skipped += ms;
            self.deadline = self.deadline.wrapping_add(ms);
        }
        fn heartbeat_deadline(&self) -> u32 {
            self.deadline
        }
        fn delay_heartbeat(&mut self, ms: u32) {
            self.deadline += ms;
        }
        fn heartbeat(&mut self, _: &MoveBlock, time: u32) {
            self.beats.push(time);
            self.deadline = time + 500;
        }
        fn fall_reset(&mut self, _: &MoveBlock, _: u32) {}
        fn pending_actions(&mut self, b: &mut MoveBlock) -> bool {
            b.apply_pending().0 != 0
        }
        fn step_events(&mut self, _: &MoveBlock, _: &StepEvents) {}
    }

    fn floor(f: &mut Vec<Facet>, i: &mut Vec<u64>) {
        let z = 0.0;
        f.push(Facet {
            plane: Plane::new(Vec3::new(0.0, 0.0, 1.0), -z),
            v: [
                Vec3::new(-1000.0, -1000.0, z),
                Vec3::new(1000.0, -1000.0, z),
                Vec3::new(0.0, 1000.0, z),
            ],
        });
        i.push(1);
    }

    fn runner() -> MoveBlock {
        let mut b = MoveBlock {
            run_speed: 7.0,
            walk_speed: 2.5,
            run_back_speed: 4.5,
            collision_radius: 0.3,
            collision_height: 2.0,
            step_height: 1.0,
            turn_rate: std::f32::consts::PI,
            ..MoveBlock::default()
        };
        b.start_move(true, false);
        b
    }

    fn run(b: &mut MoveBlock, unit: &mut Log, now: u32, last: u32) -> Update {
        let mut lists = FacetLists::default();
        let mut world = |_: &Bounds, _: &Bounds, _: u32, f: &mut Vec<Facet>, i: &mut Vec<u64>| {
            floor(f, i);
            true
        };
        let mut r = Resolve {
            block: b,
            lists: &mut lists,
            gather: Gather {
                mover: Mover {
                    locally_controlled: true,
                    active_mover: true,
                    ghost: false,
                },
                transport: None,
                world: &mut world,
            },
            unit,
        };
        r.update(now, last)
    }

    #[test]
    fn a_frame_runs_the_plot_from_the_anchor() {
        let mut b = runner();
        let mut unit = Log {
            deadline: 10_000,
            ..Log::default()
        };
        let u = run(&mut b, &mut unit, 1100, 1000);
        assert_eq!(u, Update::default());
        assert_eq!(b.anchor_elapsed_ms, 100);
        assert!((b.position.x - 0.7).abs() < 1e-4, "{:?}", b.position);
        assert_eq!(b.flags & FORWARD, FORWARD);
    }

    #[test]
    fn a_long_frame_moves_250_ms_and_gives_up_the_rest() {
        let mut b = runner();
        let mut unit = Log {
            deadline: 10_000,
            ..Log::default()
        };
        let u = run(&mut b, &mut unit, 2000, 1000);
        assert_eq!(u.skipped, 750);
        assert_eq!(unit.skipped, 750);
        assert_eq!(unit.deadline, 10_750);
        assert_eq!(b.anchor_elapsed_ms, 250);
    }

    #[test]
    fn the_frame_is_cut_at_the_heartbeat_and_the_heartbeat_goes_there() {
        let mut b = runner();
        let mut unit = Log {
            deadline: 1040,
            ..Log::default()
        };
        let u = run(&mut b, &mut unit, 1100, 1000);
        assert_eq!(u.heartbeat, Some(1040));
        assert_eq!(unit.beats, [1040]);
        assert_eq!(unit.deadline, 1540);
        assert_eq!(b.anchor_elapsed_ms, 100);
    }

    #[test]
    fn a_still_body_runs_nothing() {
        let mut b = runner();
        b.force_stop_move();
        let mut unit = Log::default();
        let before = b;
        run(&mut b, &mut unit, 1100, 1000);
        assert_eq!(b, before);
    }
}
