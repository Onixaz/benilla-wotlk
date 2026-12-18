//! A frame's movement for a unit: the frame's span cut to 250 ms, the rest given up as skipped
//! time; the span cut again at the queued status and, for our own body, the heartbeat's
//! deadline; each piece plotted from the anchor ([`crate::plot`]) or the spline, and resolved
//! against the world ([`Resolve::frame`]).

use crate::blend::BLENDS;
use crate::block::{MoveBlock, SNAP_DISTANCE_SQ, SPLINE_DONE, SPLINE_FALLS, SPLINE_FLIES};
use crate::fall::start_height_for;
use crate::flags::FALLING;
use crate::frame::in_world;
use crate::math::Vec3;
use crate::plot::PLOTTED;
use crate::resolve::{Executed, Resolve};
use crate::spline::{ANIMATING, ANIMATION, JUMPED, PARABOLIC};
use crate::x87::{fild_u32, store, MS_TO_S};

/// The longest span a frame moves the unit; the rest is skipped (`0x6f0a12`, `0xfa`).
pub const MAX_SPAN_MS: u32 = 250;
/// The flags that run the movement at all: the plotted ones, the turns and pitches, and hover.
const RUNS: u32 = 0x40c0_10ff;
/// The flags that keep a pass of the move going: the plotted ones, the turns and pitches
/// (`0x6eacdd`).
const PASSES: u32 = 0x00c0_10ff;
/// The block's internal bit with which the unit's movement does not run (`0x6f0ad9`).
const HELD: u32 = 0x200;
/// `MOVEMENTFLAG_HOVER`.
const HOVER: u32 = 0x4000_0000;
/// `MOVEMENTFLAG_ROOT`.
const ROOT: u32 = 0x800;
/// A spline's ground speed toward its point past which the body is put there, squared
/// (`0xa32834`, 60 yd/s).
const SPLINE_SNAP_SPEED_SQ: f32 = 3600.0;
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

/// Where a frame's update stands between its pieces ([`Resolve::run_span`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    /// The ms the update moves.
    span: u32,
    /// The time the last piece ended at.
    at: u32,
    /// The ms moved so far.
    done: u32,
    /// What the update did so far.
    pub out: Update,
    /// The piece and the queued time whose commands stopped, to go on from.
    paused: Option<(u32, Option<u32>)>,
}

impl Resolve<'_, '_> {
    /// The unit's update for the frame from `last` to `now` (`0x6f09f0`): a span over 250 ms
    /// gives up the rest ([`crate::resolve::Unit::skip_time`]); the span is cut at the queued
    /// status's time, and for our own body at the heartbeat's `deadline` while a plotted flag
    /// moves it with no spline, where the heartbeat goes ([`crate::resolve::Unit::heartbeat`]).
    /// The transport bit (`0x200`) moves nothing and pushes the deadline instead. The queued
    /// commands run after each piece ([`crate::resolve::Unit::run_commands`]).
    pub fn update(&mut self, now: u32, last: u32) -> Update {
        let Some(mut span) = self.begin(now, last) else {
            return Update::default();
        };
        while !self.run_span(&mut span) {}
        span.out
    }

    /// [`Self::update`]'s head (`0x6f0a12`): the span from `last` to `now`, a span over 250 ms
    /// giving up the rest; `None` for an empty one.
    pub fn begin(&mut self, now: u32, last: u32) -> Option<Span> {
        let mut s = Span {
            span: now.wrapping_sub(last),
            at: last,
            ..Span::default()
        };
        if s.span > MAX_SPAN_MS {
            let skip = s.span - MAX_SPAN_MS;
            s.at = s.at.wrapping_add(skip);
            self.unit.skip_time(self.block, skip);
            s.out.skipped = skip;
            s.span = MAX_SPAN_MS;
        } else if s.span == 0 {
            return None;
        }
        Some(s)
    }

    /// [`Self::update`]'s pieces from where `s` stands: false when the unit's commands stopped
    /// ([`crate::resolve::Unit::yields`]), to go on from those commands at the same time on the
    /// next call; true when the update is done.
    pub fn run_span(&mut self, s: &mut Span) -> bool {
        let active = self.gather.mover.active_mover;
        if let Some((piece, due)) = s.paused.take() {
            match self.commands(s, piece, due) {
                Some(true) => {}
                Some(false) => return true,
                None => return false,
            }
        }
        while s.done < s.span {
            let mut piece = s.span - s.done;
            // `0x6f0a5e`: a queued status due already cuts the piece to nothing.
            if let Some(q) = self.unit.queued() {
                let to = (q.time.wrapping_sub(s.at) as i32).max(0) as u32;
                piece = piece.min(to);
            }
            if active && self.block.flags & PLOTTED != 0 && self.block.live_spline().is_none() {
                // `0x6f0aa8`: unsigned, so a deadline behind the body leaves the piece whole.
                let to_deadline = self.unit.heartbeat_deadline().wrapping_sub(s.at);
                if to_deadline < piece {
                    piece = to_deadline;
                }
            }
            s.at = s.at.wrapping_add(piece);
            let at = s.at;
            if piece != 0 {
                let f = self.block.flags;
                if f & RUNS != 0 {
                    if f & HELD != 0 {
                        self.unit.delay_heartbeat(piece);
                    } else {
                        s.out.landed |= self.apply(at, piece);
                        let b = &*self.block;
                        // `0x6f0b28`: signed, the heartbeat goes once the deadline is reached.
                        if active
                            && b.flags & PLOTTED != 0
                            && b.live_spline().is_none()
                            && (at.wrapping_sub(self.unit.heartbeat_deadline()) as i32) >= 0
                        {
                            self.unit.heartbeat(self.block, at);
                            s.out.heartbeat = Some(at);
                        }
                    }
                }
                s.done = s.done.wrapping_add(piece);
            }
            let due = self.unit.queued().map(|q| q.time);
            match self.commands(s, piece, due) {
                Some(true) => {}
                Some(false) => return true,
                None => return false,
            }
        }
        true
    }

    /// The commands after a piece (`0x6ef860` at `0x6f0b58`): `Some(true)` to go on, `Some(false)`
    /// when the update ends, `None` when the unit stopped them, `s` keeping where.
    fn commands(&mut self, s: &mut Span, piece: u32, due: Option<u32>) -> Option<bool> {
        let executed = self.unit.run_commands(self.block, s.at);
        if self.unit.yields() {
            s.paused = Some((piece, due));
            return None;
        }
        match executed {
            Executed::Unlisted => return Some(false),
            Executed::Stopped => {
                // `0x6f0b9d`-`0x6f0ba6`: the active mover's deadline moves by the span not run.
                if self.gather.mover.active_mover {
                    self.unit.delay_heartbeat(s.span - s.done);
                }
                return Some(false);
            }
            Executed::Listed => {}
        }
        // A piece of nothing that ran no command would never end.
        Some(!(piece == 0 && self.unit.queued().map(|q| q.time) == due))
    }

    /// Moves the body through `ms` ending at `time` (`0x6eac40`): from a start inside the world,
    /// while a plotted flag, a turn or pitch or an unrooted hover runs, each pass adds its ms to
    /// the anchor's clock and aims where the spline puts the body ([`Self::spline_piece`]), or
    /// where the flags carry it from the anchor ([`MoveBlock::plot`] at
    /// [`MoveBlock::plot_time`]) blended toward the queued status
    /// ([`MoveBlock::blend`]), then moves it there ([`Self::request_move`]); a pass with nothing
    /// plotted and no hover ends it. A body 3 yd or more off its live spline is put back on it
    /// ([`MoveBlock::put_on_spline`]). Whether a fall ended.
    pub fn apply(&mut self, time: u32, ms: u32) -> bool {
        if !self.unit.traces_applies() {
            return self.apply_move(time, ms);
        }
        let before = *self.block;
        self.unit.applying(&before);
        let landed = self.apply_move(time, ms);
        self.unit.applied(&before, time, ms, self.block);
        landed
    }

    /// [`Self::apply`]'s move.
    fn apply_move(&mut self, time: u32, ms: u32) -> bool {
        if !in_world(self.block.position, START_MARGIN) || ms == 0 {
            return false;
        }
        let active = self.gather.mover.active_mover;
        let mut spline_at = self
            .block
            .spline
            .filter(|s| s.flags & SPLINE_DONE == 0)
            .map(|s| s.position);
        let mut landed = false;
        let mut done = 0u32;
        while done < ms {
            let f = self.block.flags;
            // `0x6eacdd`: a turn or pitch alone still runs a pass, whose plot writes the facing.
            if f & PASSES == 0 && (f & HOVER == 0 || f & ROOT != 0) {
                break;
            }
            let left = ms - done;
            let b = &mut *self.block;
            b.anchor_elapsed_ms = b.anchor_elapsed_ms.wrapping_add(left);
            let mut blended = false;
            let d = if self.block.live_spline().is_some() {
                let Some(out) = self.spline_piece(time, left) else {
                    return landed;
                };
                spline_at = Some(out);
                let a = self.block.anchor_position;
                Vec3::new(
                    store(f64::from(out.x) - f64::from(a.x)),
                    store(f64::from(out.y) - f64::from(a.y)),
                    store(f64::from(out.z) - f64::from(a.z)),
                )
            } else {
                let b = &mut *self.block;
                let start = b.plot_time(left, active);
                let (mut d, plotted) = b.plot(start);
                if plotted == 0 && b.flags & HOVER == 0 {
                    return landed;
                }
                if b.flags2 & BLENDS != 0 {
                    let a = b.anchor_position;
                    let mut target = Vec3::new(
                        store(f64::from(a.x) + f64::from(d.x)),
                        store(f64::from(a.y) + f64::from(d.y)),
                        store(f64::from(a.z) + f64::from(d.z)),
                    );
                    let next = self.unit.queued();
                    let b = &mut *self.block;
                    if b.blend(next.as_ref(), time.wrapping_sub(left), left, &mut target) {
                        blended = true;
                        d = Vec3::new(
                            store(f64::from(target.x) - f64::from(a.x)),
                            store(f64::from(target.y) - f64::from(a.y)),
                            store(f64::from(target.z) - f64::from(a.z)),
                        );
                    }
                }
                d
            };
            let (used, fell) = self.request_move(time.wrapping_sub(left), left, d);
            landed |= fell;
            done = done.wrapping_add(used);
            if blended {
                self.block.update_anchors(false);
            }
        }
        if !in_world(self.block.position, START_MARGIN) {
            return landed;
        }
        if let Some(at) = spline_at.filter(|_| self.block.live_spline().is_some()) {
            self.block.put_on_spline(at, false);
        }
        if self
            .block
            .live_spline()
            .is_some_and(|f| f & SPLINE_FLIES != 0)
        {
            self.block.update_anchors(false);
        }
        landed
    }

    /// A pass of a spline's move (`0x6e9c30`): where the spline puts the body after `ms` ending
    /// at `time`; a parabolic spline's jump leaving the ground and an animation spline's tier
    /// starting are told to the unit (`0x6e9cfb`, `0x6e9d35`). A body a plotted flag moves faster than 60 yd/s on the ground toward it, or 3
    /// yd or more from it, is put there with no collision, a fall carrying the spline's clock
    /// or restarting from the new height, and the move ends (`None`).
    fn spline_piece(&mut self, time: u32, ms: u32) -> Option<Vec3> {
        let live = |b: &MoveBlock, flag: u32| b.live_spline().is_some_and(|f| f & flag != 0);
        let jumped = |b: &MoveBlock| b.flags2 & JUMPED != 0 && live(b, PARABOLIC);
        let animating = |b: &MoveBlock| b.flags2 & ANIMATING != 0 && live(b, ANIMATION);
        let (was_jumping, was_animating) = (jumped(self.block), animating(self.block));
        let out = self.unit.spline_point(self.block, time, ms)?;
        if !was_jumping && jumped(self.block) {
            self.unit.spline_jumped(self.block, time);
        }
        if !was_animating && animating(self.block) {
            let anim = self.block.live_spline().unwrap_or(0) as u8;
            self.unit.spline_animation(anim);
        }
        let b = &mut *self.block;
        if b.flags & PLOTTED == 0 {
            return Some(out);
        }
        let p = b.position;
        let (dx, dy, dz) = (
            f64::from(out.x) - f64::from(p.x),
            f64::from(out.y) - f64::from(p.y),
            f64::from(out.z) - f64::from(p.z),
        );
        let ground = dy * dy + dx * dx;
        let t = fild_u32(ms) * f64::from(MS_TO_S);
        // `0x6e9d8a`, `0x6e9d9d`: only ordered speeds and distances at or under the limits
        // collide.
        let speed = ground / (t * t);
        if !(speed > f64::from(SPLINE_SNAP_SPEED_SQ) || speed.is_nan()) {
            let d = ground + dz * dz;
            if !(d > f64::from(SNAP_DISTANCE_SQ) || d.is_nan()) {
                return Some(out);
            }
        }
        b.position = out;
        if b.flags & FALLING != 0 {
            match b.spline {
                Some(s) if s.flags & SPLINE_DONE == 0 && s.flags & SPLINE_FALLS != 0 => {
                    b.fall_time_ms = s.fall_time_ms;
                }
                _ => b.fall_start_z = store(start_height_for(b, b.fall_time_ms)),
            }
        }
        None
    }

    /// Moves the body toward its anchor plus `plot` (`0x6e9e20`): the frame's resolution from
    /// where it stands ([`Self::frame`]), except for a unit we do not drive whose spline was not
    /// drawn, which takes the target with no collision and ends any fall but a spline's own.
    /// Returns the ms it used and whether a fall ended.
    pub fn request_move(&mut self, time: u32, ms: u32, plot: Vec3) -> (u32, bool) {
        let a = self.block.anchor_position;
        let p = self.block.position;
        // `0x6e9e38`: the target is kept on the stack (`fst`), so the delta is one rounding.
        let tx = f64::from(plot.x) + f64::from(a.x);
        let ty = f64::from(a.y) + f64::from(plot.y);
        let tz = f64::from(a.z) + f64::from(plot.z);
        if !self.gather.mover.active_mover
            && self.block.live_spline().is_some()
            && !self.unit.drawn()
        {
            let b = &mut *self.block;
            if b.spline.is_some_and(|s| s.flags & SPLINE_FALLS == 0) {
                b.stop_falling();
            }
            b.anchor_elapsed_ms = b.anchor_elapsed_ms.wrapping_add(ms);
            b.position = Vec3::new(store(tx), store(ty), store(tz));
            return (ms, false);
        }
        let delta = Vec3::new(
            store(tx - f64::from(p.x)),
            store(ty - f64::from(p.y)),
            store(tz - f64::from(p.z)),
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
        fn step_events(&mut self, _: &mut MoveBlock, _: &StepEvents) {}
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
    fn a_turn_in_place_turns_the_body_and_moves_it_nowhere() {
        let mut b = runner();
        b.force_stop_move();
        b.flags |= crate::flags::LEFT;
        let at = b.position;
        let mut unit = Log::default();
        run(&mut b, &mut unit, 1100, 1000);
        assert_eq!(b.anchor_elapsed_ms, 100);
        assert_eq!(b.position, at);
        assert!((b.facing - 0.1 * b.turn_rate).abs() < 1e-5, "{}", b.facing);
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

    /// A unit we do not drive: its spline's points, whether it was drawn, its queue.
    #[derive(Default)]
    struct Watched {
        drawn: bool,
        point: Vec3,
        queue: Vec<crate::blend::Status>,
        ran: Vec<u32>,
        lift: u16,
        jumps: Vec<u32>,
        anims: Vec<u8>,
    }

    impl Unit for Watched {
        fn set_transport(&mut self, _: &mut MoveBlock, _: u64) -> bool {
            false
        }
        fn skip_time(&mut self, _: &MoveBlock, _: u32) {}
        fn fall_reset(&mut self, _: &MoveBlock, _: u32) {}
        fn pending_actions(&mut self, b: &mut MoveBlock) -> bool {
            b.apply_pending().0 != 0
        }
        fn step_events(&mut self, _: &mut MoveBlock, _: &StepEvents) {}
        fn drawn(&self) -> bool {
            self.drawn
        }
        fn spline_point(&mut self, b: &mut MoveBlock, _: u32, _: u32) -> Option<Vec3> {
            b.flags2 |= self.lift;
            Some(self.point)
        }
        fn spline_jumped(&mut self, _: &MoveBlock, time: u32) {
            self.jumps.push(time);
        }
        fn spline_animation(&mut self, anim: u8) {
            self.anims.push(anim);
        }
        fn queued(&self) -> Option<crate::blend::Status> {
            self.queue.first().copied()
        }
        fn run_commands(&mut self, b: &mut MoveBlock, time: u32) -> Executed {
            while self.queue.first().is_some_and(|q| q.time <= time) {
                let q = self.queue.remove(0);
                b.take_status(&q, crate::blend::RELAYED);
                self.ran.push(time);
            }
            Executed::Listed
        }
    }

    /// Runs `0x6f09f0` for a watched unit from `last` to `now`; how many facet queries it made.
    fn watch(b: &mut MoveBlock, unit: &mut Watched, now: u32, last: u32) -> u32 {
        let mut lists = FacetLists::default();
        let mut asked = 0u32;
        let mut world = |_: &Bounds, _: &Bounds, _: u32, f: &mut Vec<Facet>, i: &mut Vec<u64>| {
            asked += 1;
            floor(f, i);
            true
        };
        let mut r = Resolve {
            block: b,
            lists: &mut lists,
            gather: Gather {
                mover: Mover::default(),
                transport: None,
                world: &mut world,
            },
            unit,
        };
        r.update(now, last);
        asked
    }

    fn on_spline(at: Vec3) -> MoveBlock {
        let mut b = runner();
        b.position = at;
        b.update_anchors(false);
        b.spline = Some(crate::block::SplineFall {
            time_ms: 1000,
            position: at,
            ..Default::default()
        });
        b.spline_length = 7.0;
        b
    }

    #[test]
    fn an_undrawn_spline_body_takes_its_point_with_no_collision() {
        let mut b = on_spline(Vec3::new(0.0, 0.0, 3.0));
        let mut unit = Watched {
            point: Vec3::new(0.1, 0.0, 3.0),
            ..Watched::default()
        };
        assert_eq!(watch(&mut b, &mut unit, 1016, 1000), 0);
        assert_eq!(b.position, Vec3::new(0.1, 0.0, 3.0));
    }

    #[test]
    fn a_spline_tells_the_unit_once_when_its_jump_or_tier_starts() {
        for (flags, lift) in [(PARABOLIC, JUMPED), (ANIMATION | 4, ANIMATING)] {
            let mut b = on_spline(Vec3::new(0.0, 0.0, 3.0));
            b.spline.as_mut().unwrap().flags = flags;
            let mut unit = Watched {
                point: Vec3::new(0.1, 0.0, 3.0),
                lift,
                ..Watched::default()
            };
            watch(&mut b, &mut unit, 1016, 1000);
            watch(&mut b, &mut unit, 1032, 1016);
            if lift == JUMPED {
                assert_eq!((unit.jumps, unit.anims), (vec![1016], vec![]));
            } else {
                assert_eq!((unit.jumps, unit.anims), (vec![], vec![4]));
            }
        }
    }

    #[test]
    fn a_drawn_spline_body_walks_to_its_point_on_the_floor() {
        let mut b = on_spline(Vec3::new(0.0, 0.0, 0.0));
        let mut unit = Watched {
            drawn: true,
            point: Vec3::new(0.1, 0.0, 0.5),
            ..Watched::default()
        };
        assert!(watch(&mut b, &mut unit, 1016, 1000) > 0);
        assert!((b.position.x - 0.1).abs() < 1e-4, "{:?}", b.position);
        assert_eq!(b.position.z, 0.0, "the walk keeps the floor's height");
    }

    #[test]
    fn a_spline_point_3_yd_off_or_too_fast_is_taken_with_no_collision() {
        for point in [Vec3::new(0.0, 3.0, 0.0), Vec3::new(1.0, 0.0, 0.0)] {
            let mut b = on_spline(Vec3::new(0.0, 0.0, 0.0));
            let mut unit = Watched {
                drawn: true,
                point,
                ..Watched::default()
            };
            assert_eq!(watch(&mut b, &mut unit, 1016, 1000), 0, "{point:?}");
            assert_eq!(b.position, point);
        }
    }

    #[test]
    fn the_update_stops_at_a_queued_status_and_runs_it_there() {
        let mut b = runner();
        let mut unit = Watched {
            queue: vec![crate::blend::Status {
                time: 1040,
                position: Vec3::new(5.0, 0.0, 0.0),
                ..Default::default()
            }],
            ..Watched::default()
        };
        watch(&mut b, &mut unit, 1100, 1000);
        assert_eq!(unit.ran, [1040]);
        assert_eq!(
            b.position,
            Vec3::new(5.0, 0.0, 0.0),
            "the status stopped the move"
        );
        assert_eq!(b.flags & FORWARD, 0);
    }

    #[test]
    fn a_relayed_runner_moves_with_no_heartbeat() {
        let mut b = runner();
        let mut unit = Watched::default();
        watch(&mut b, &mut unit, 1100, 1000);
        assert!((b.position.x - 0.7).abs() < 1e-4, "{:?}", b.position);
    }
}
