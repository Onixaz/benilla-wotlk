//! The server-authored path walk ([`Spline`], `SMSG_MONSTER_MOVE`): the descriptor the animation
//! reads, and the pose of a deck path or a body the movement layer does not move.

use benilla_session::net::motion::spline::SwimStamp;
use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_movement::spline::BACKWARD_PATH;
use benilla_protocol::{CreateSpline, EntityKind, MonsterMoveFacing, SplineArc, SplineCycle};
use bevy::prelude::*;

use crate::units::entities::CollisionHeight;

use super::body::SwimOwed;
use benilla_session::net::{NetEntity, ObjectStore};

/// A server-dictated path (`SMSG_MONSTER_MOVE`) in raw WoW coordinates, walked at constant speed
/// over `duration` from `start`; present only while the unit is on it. Sparse, as it comes and
/// goes with every path.
#[derive(Component, Debug, Clone)]
#[component(storage = "SparseSet")]
#[require(MoveEventCue)]
pub(crate) struct Spline {
    pub(crate) points: Vec<[f32; 3]>,
    pub(crate) start: Instant,
    pub(crate) duration: Duration,
    /// The server's spline id, echoed in `CMSG_MOVE_SPLINE_DONE` when the spline drives our own
    /// body; the server accepts only its newest id (vmangos `MovementHandler.cpp:807`).
    pub(crate) id: u32,
    /// The `FLYING` bit was clear: a walk, drawn level; a flying path takes its attitude.
    pub(crate) grounded: bool,
    /// The transport of a path no movement body runs, a vehicle seat's or a create's on a deck,
    /// whose points are deck-local: sampled into the rider's [`crate::game_world::transport::TransportRider`]
    /// pose.
    pub(crate) deck: Option<u64>,
    /// `SPLINEFLAG_PARABOLIC`: the jump arc over the path, airborne from its effect start
    /// (`0x98ca00`), off the terrain and in the Fall or Jump special.
    pub(crate) arc: Option<SplineArc>,
    /// `SPLINEFLAG_ORIENTATION_FIXED` (`0x4000`): the facing is not taken from the path tangent
    /// (`0x98cbd8`), so a knockback flies backwards.
    pub(crate) facing_fixed: bool,
    /// `SPLINEFLAG_FALLING` (`0x200`), with the Z the drop starts from: the unit's own Z when the
    /// path lands, where 12340 keeps an older fall start (`0x98838a`; `docs/DEVIATIONS.md`, "Bugs
    /// in 12340"). Z drops from it by the fall curve from rest and stops at the end's
    /// (`0x987d20`) and the facing stays (`0x98ca00`).
    pub(crate) fall_from: Option<f32>,
    /// Spline flag `0x8000000`: the walk runs the unit backward (`0x98c770`), faced half a turn
    /// from the tangent (`0x98ca00`).
    pub(crate) backward: bool,
    /// Catmull-Rom evaluation, else straight segments: `flags & 0x42000` (`0x6f15c3`, `0x98c7b0`).
    pub(crate) catmull_rom: bool,
    /// The facing the unit takes when the walk ends (`0x6eb0b0`'s done branch).
    pub(crate) end_facing: MonsterMoveFacing,
    /// `SPLINEFLAG_CYCLIC`: the walk loops ([`Spline::wrap`]) and never ends; `None` runs once.
    pub(crate) cycle: Option<Cycle>,
}

/// A looping [`Spline`]'s state (`0x98ca00`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cycle {
    /// `SPLINEFLAG_ENTER_CYCLE`: the first wrap drops the path's entry (`0x98c940`).
    pub(crate) enter: bool,
    /// The Catmull-Rom control before the path; without one the first point doubles.
    pub(crate) lead: Option<[f32; 3]>,
    /// The Catmull-Rom control past the path; without one the last point doubles.
    pub(crate) tail: Option<[f32; 3]>,
    /// The running lap's duration modifier (`spline+0x204`).
    pub(crate) duration_mod: f32,
    /// The next lap's, adopted at the wrap (`spline+0x208`).
    pub(crate) duration_mod_next: f32,
}

impl From<SplineCycle> for Cycle {
    fn from(c: SplineCycle) -> Self {
        Self {
            enter: c.enter,
            lead: None,
            tail: c.tail,
            duration_mod: 1.0,
            duration_mod_next: 1.0,
        }
    }
}

/// The id of a spline the server ended with a stop, owed in `CMSG_MOVE_SPLINE_DONE`. vmangos arms
/// the pending ack for a player or a player-possessed unit (`MoveSplineInit.cpp:131`,
/// `Unit.cpp:9325`) and drops every movement packet from it until an ack carries this id, not the
/// interrupted path's (`MovementHandler.cpp:295`). [`crate::player::server_ride`] consumes it.
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct SplineStopped(pub(crate) u32);

/// One applied `SMSG_MONSTER_MOVE` or `_TRANSPORT`: the handler `0x73c8e0` re-picks the base at
/// `0x73d28c` on every applied move, whether it starts a path, snaps or stops. Each receipt
/// stamps a fresh sequence so a repeat still counts as a re-pick event.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MonsterMoveCue(pub(crate) u64);

impl MonsterMoveCue {
    /// A fresh stamp for one applied move.
    pub(crate) fn next() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// The stamp of the unit's last move event that re-picks its base (`0x73ac30`), 0 for none yet, and
/// what the event's pick found.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
#[require(crate::units::creature_anim::ModelAsked)]
pub(crate) struct MoveEventCue(
    pub(crate) u64,
    pub(crate) crate::units::creature_anim::move_event::Found,
);

impl MoveEventCue {
    /// A fresh stamp for one event.
    #[cfg(test)]
    pub(crate) fn next() -> Self {
        Self::finding(Default::default())
    }

    /// A fresh stamp for one event whose pick found `found`.
    pub(crate) fn finding(found: crate::units::creature_anim::move_event::Found) -> Self {
        Self(Self::stamp(), found)
    }

    /// A fresh stamp.
    pub(crate) fn stamp() -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// Takes what an update told of the unit: its last event, or its landing alone (stamp 0), which
    /// leaves the event it holds, ahead of that landing. An event keeps the landing before it.
    pub(crate) fn tell(&mut self, told: Self) {
        if told.0 == 0 {
            self.1.landed = told.1.landed;
            self.1.past_landing = false;
        } else {
            let landed = told.1.landed.or(self.1.landed);
            *self = told;
            self.1.landed = landed;
        }
    }
}

impl Spline {
    /// Average speed in yd/s (path length over duration); [`crate::units::creature_anim`] picks
    /// Walk or Run from it.
    pub(crate) fn speed(&self) -> f32 {
        let length: f32 = self
            .points
            .windows(2)
            .map(|w| {
                let (dx, dy, dz) = (w[1][0] - w[0][0], w[1][1] - w[0][1], w[1][2] - w[0][2]);
                (dx * dx + dy * dy + dz * dz).sqrt()
            })
            .sum();
        length / self.lap().as_secs_f32().max(1e-3)
    }

    /// One lap's length: the duration under its modifier, rounded to ms (`0x98ca5b`).
    pub(crate) fn lap(&self) -> Duration {
        match &self.cycle {
            Some(c) => {
                let ms = self.duration.as_millis() as f32 * c.duration_mod;
                Duration::from_millis((ms + 0.5) as u64)
            }
            None => self.duration,
        }
    }

    /// Whether the walk is over: no lap left, or a one-shot past its lap (`0x98ca97`, `0x98cac7`).
    fn finished(&self, now: Instant) -> bool {
        let lap = self.lap();
        lap.is_zero() || (self.cycle.is_none() && now.saturating_duration_since(self.start) >= lap)
    }

    /// Runs off the laps `now` has passed, each adopting the next modifier (`0x98cad5`).
    pub(super) fn wrap(&mut self, now: Instant) {
        loop {
            let lap = self.lap();
            if lap.is_zero() || now.saturating_duration_since(self.start) < lap {
                return;
            }
            self.start += lap;
            let Some(cycle) = self.cycle.as_mut() else {
                return;
            };
            // The entry drops out, the point before the new start its lead, both modifiers at 1.
            if std::mem::take(&mut cycle.enter) {
                cycle.duration_mod_next = 1.0;
                if self.points.len() > 2 {
                    self.points.remove(0);
                    cycle.lead = Some(self.points[self.points.len() - 2]);
                }
            }
            cycle.duration_mod = std::mem::replace(&mut cycle.duration_mod_next, 1.0);
        }
    }

    /// `SMSG_FLIGHT_SPLINE_SYNC`: the next lap's modifier, toward the server (`0x98b5d0`).
    pub(crate) fn sync_next_lap(&mut self, progress: f32, now: Instant) {
        let elapsed_ms = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0;
        let duration_ms = self.duration.as_millis() as f32;
        if let Some(cycle) = self.cycle.as_mut() {
            cycle.duration_mod_next =
                next_lap_modifier(progress, elapsed_ms, duration_ms, cycle.duration_mod);
        }
    }

    /// Elapsed over the lap, clamped to `0..=1`; past a cyclic lap's end it reads on (`0x98ccc2`).
    fn progress(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32()
            / self.lap().as_secs_f32().max(1e-3);
        let t = if self.cycle.is_some() && t > 1.0 {
            t - 1.0
        } else {
            t
        };
        t.clamp(0.0, 1.0)
    }

    /// The arc's height over the path at `now` (`0x987d20`): `(T − s)·a/2·e −
    /// a/2·e²`, `e` the seconds past the effect start `s`, zero outside it.
    fn arc_height(&self, now: Instant) -> f32 {
        let Some((e, arc)) = self.arc_elapsed(now) else {
            return 0.0;
        };
        let a = arc.vertical_acceleration;
        (self.arc_span(arc) * a * 0.5 - 0.5 * a * e) * e
    }

    /// The seconds the arc has flown at `now`, while it flies: past its effect start, before the
    /// path's end.
    fn arc_elapsed(&self, now: Instant) -> Option<(f32, SplineArc)> {
        let arc = self.arc?;
        let t = now.saturating_duration_since(self.start);
        let start = Duration::from_millis(u64::from(arc.effect_start_ms));
        (t > start && t < self.duration).then(|| ((t - start).as_secs_f32(), arc))
    }

    /// The arc's flight time `T − s` in seconds.
    fn arc_span(&self, arc: SplineArc) -> f32 {
        self.duration.as_secs_f32() - arc.effect_start_ms as f32 * 0.001
    }

    /// A falling path's Z at `now` (`0x987d20`): the fall start's Z less the fall from rest
    /// ([`fall_distance`]), never below the end's; the path's own Z at the first instant and past
    /// the end, as the reference returns its input there. `None` for any other path.
    fn fall_z(&self, now: Instant) -> Option<f32> {
        let from = self.fall_from?;
        let last = self.points.last()?;
        let t = now.saturating_duration_since(self.start);
        if t.is_zero() || t >= self.duration {
            return None;
        }
        Some((from - fall_distance(t.as_secs_f32())).max(last[2]))
    }

    /// Whether a falling path is still above its end: the reference marks the path done once Z
    /// meets the end (`0x98ca00`).
    pub(crate) fn falling_in_air(&self, now: Instant) -> bool {
        let end = self.points.last().map(|p| p[2]);
        self.fall_z(now).zip(end).is_some_and(|(z, end)| z > end)
    }

    /// The vertical speed (yd/s, up, so negative) of a falling path still above its end: the
    /// fall from rest (`0x986f00`), `g·t` up to terminal speed. `None` once landed or for any
    /// other path.
    pub(crate) fn fall_vertical_speed(&self, now: Instant) -> Option<f32> {
        use crate::player::{GRAVITY, TERMINAL_VELOCITY};
        if !self.falling_in_air(now) {
            return None;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f32();
        Some(-(GRAVITY * t).min(TERMINAL_VELOCITY))
    }

    /// The vertical speed (yd/s, up) while the arc flies, else `None`: the reference's in-air bit
    /// (`0x6e96c0`), which keeps the unit falling for the animation and off the terrain.
    pub(crate) fn airborne(&self, now: Instant) -> Option<f32> {
        let (e, arc) = self.arc_elapsed(now)?;
        let a = arc.vertical_acceleration;
        Some(self.arc_span(arc) * a * 0.5 - a * e)
    }

    /// Elapsed over duration, clamped to `0..=1`; the inspector's motion line reads it.
    pub(crate) fn elapsed_frac(&self) -> f32 {
        self.progress(Instant::now())
    }

    /// Raw-WoW position, facing (`None` when vertical) and pitch `asin(dz/len)` at `now`, at
    /// constant speed. Segments are located by chord length here in both modes; the reference uses
    /// the chord on a linear path only and a Catmull-Rom segment's length in 20 steps. The evaluator
    /// lerps a linear path and runs a uniform Catmull-Rom on a [`Spline::catmull_rom`] one.
    pub(crate) fn sample(&self, now: Instant) -> ([f32; 3], Option<f32>, f32) {
        let pts = self.points.as_slice();
        if pts.len() < 2 {
            return (pts.first().copied().unwrap_or([0.0; 3]), None, 0.0);
        }
        let seg = |a: [f32; 3], b: [f32; 3]| {
            let (dx, dy, dz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
            (dx * dx + dy * dy + dz * dz).sqrt()
        };
        let lengths: Vec<f32> = pts.windows(2).map(|w| seg(w[0], w[1])).collect();
        let total: f32 = lengths.iter().sum();
        if total <= f32::EPSILON {
            return (pts[0], None, 0.0);
        }
        let ends = self.cycle.as_ref().map_or([None; 2], |c| [c.lead, c.tail]);
        let mut want = self.progress(now) * total;
        for (i, &len) in lengths.iter().enumerate() {
            if want <= len || i + 1 == lengths.len() {
                let t = if len > f32::EPSILON {
                    (want / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (pos, dir) = if !self.catmull_rom {
                    let (a, b) = (pts[i], pts[i + 1]);
                    let pos = [
                        a[0] + (b[0] - a[0]) * t,
                        a[1] + (b[1] - a[1]) * t,
                        a[2] + (b[2] - a[2]) * t,
                    ];
                    let dir = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                    (pos, dir)
                } else {
                    catmull_rom(pts, ends, i, t)
                };
                let (dx, dy, dz) = (dir[0], dir[1], dir[2]);
                // A falling path keeps the facing, as a fixed one does (`0x98cbd8`).
                let facing =
                    (!self.facing_fixed && self.fall_from.is_none() && dx * dx + dy * dy > 1e-6)
                        .then(|| {
                            let yaw = dy.atan2(dx);
                            if self.backward {
                                (yaw - PI).rem_euclid(TAU)
                            } else {
                                yaw
                            }
                        });
                let z = self.fall_z(now).unwrap_or(pos[2] + self.arc_height(now));
                let pos = [pos[0], pos[1], z];
                let dlen = (dx * dx + dy * dy + dz * dz).sqrt();
                let pitch = if dlen > f32::EPSILON {
                    (dz / dlen).clamp(-1.0, 1.0).asin()
                } else {
                    0.0
                };
                return (pos, facing, pitch);
            }
            want -= len;
        }
        (*pts.last().unwrap(), None, 0.0)
    }

    /// The facing a backward path that sets none leaves: the kept one less π, on every step
    /// (`0x98cc29`-`0x98cc53`).
    fn turned_kept(&self, kept: f32) -> Option<f32> {
        self.backward.then(|| (kept - PI).rem_euclid(TAU))
    }

    /// The flying `(pitch, bank)` in radians: pitch is the tangent's climb; bank is
    /// `2·sign(cross)·acos(t̂·d̂)` between the XY tangent and the XY direction to the point 1000 ms
    /// ahead (0 under the `2.384e-7` eps), held to ±π/2 (`0x98ca00` through `0x482940`),
    /// unsmoothed. Only a walk the movement layer does not move reads it.
    pub(crate) fn flight_attitude(&self, now: Instant) -> (f32, f32) {
        let (pos, facing, pitch) = self.sample(now);
        let Some(f) = facing else {
            return (pitch, 0.0);
        };
        let (look, ..) = self.sample(now + Duration::from_millis(1000));
        let (dx, dy) = (look[0] - pos[0], look[1] - pos[1]);
        let dlen = (dx * dx + dy * dy).sqrt();
        if dlen <= 2.384e-7 {
            return (pitch, 0.0);
        }
        // The bank is taken from the travel direction, not the turned facing (`0x98cc82`).
        let travel = if self.backward { f + PI } else { f };
        let (tx, ty) = (travel.cos(), travel.sin());
        let (ux, uy) = (dx / dlen, dy / dlen);
        let dot = (tx * ux + ty * uy).clamp(-1.0, 1.0);
        let cross = tx * uy - ty * ux;
        let theta = if cross < 0.0 { -dot.acos() } else { dot.acos() } * 2.0;
        let bank = theta.clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2);
        (pitch, bank)
    }
}

/// How far a body falls from rest in `t` seconds (`0x986f00` with no start speed): `g/2·t²` up to
/// terminal speed, then linear at it.
fn fall_distance(t: f32) -> f32 {
    use crate::player::{GRAVITY, TERMINAL_VELOCITY};
    if GRAVITY * t > TERMINAL_VELOCITY {
        let accel = TERMINAL_VELOCITY / GRAVITY;
        return TERMINAL_VELOCITY * (t - accel) + 0.5 * GRAVITY * accel * accel;
    }
    0.5 * GRAVITY * t * t
}

/// Uniform Catmull-Rom position and tangent on `pts[i] → pts[i+1]`; a missing end control doubles.
fn catmull_rom(
    pts: &[[f32; 3]],
    ends: [Option<[f32; 3]>; 2],
    i: usize,
    u: f32,
) -> ([f32; 3], [f32; 3]) {
    let p0 = match i {
        0 => ends[0].unwrap_or(pts[0]),
        _ => pts[i - 1],
    };
    let p1 = pts[i];
    let p2 = pts[i + 1];
    let p3 = pts
        .get(i + 2)
        .copied()
        .or(ends[1])
        .unwrap_or(pts[pts.len() - 1]);
    let (u2, u3) = (u * u, u * u * u);
    let mut pos = [0.0f32; 3];
    let mut dir = [0.0f32; 3];
    for a in 0..3 {
        // The standard uniform C-R basis: p(u) = ½·(2P₁ + (−P₀+P₂)u + (2P₀−5P₁+4P₂−P₃)u² +
        // (−P₀+3P₁−3P₂+P₃)u³); dir is its analytic d/du.
        let c1 = p2[a] - p0[a];
        let c2 = 2.0 * p0[a] - 5.0 * p1[a] + 4.0 * p2[a] - p3[a];
        let c3 = -p0[a] + 3.0 * p1[a] - 3.0 * p2[a] + p3[a];
        pos[a] = 0.5 * (2.0 * p1[a] + c1 * u + c2 * u2 + c3 * u3);
        dir[a] = 0.5 * (c1 + 2.0 * c2 * u + 3.0 * c3 * u2);
    }
    (pos, dir)
}

/// The [`Spline`] for one `SMSG_MONSTER_MOVE` along `path` (`[start, …, endpoint]`), or `None`
/// for a stop, a zero duration or a path under two points.
pub(in crate::net) fn monster_move_spline(
    path: Vec<[f32; 3]>,
    spline_id: u32,
    stop: bool,
    duration_ms: u32,
    flying: bool,
    deck: Option<u64>,
    arc: Option<SplineArc>,
    facing_fixed: bool,
    fall_from: Option<f32>,
    end_facing: MonsterMoveFacing,
    cycle: Option<SplineCycle>,
    backward: bool,
) -> Option<Spline> {
    if stop || duration_ms == 0 || path.len() < 2 {
        return None;
    }
    Some(Spline {
        points: path,
        start: Instant::now(),
        duration: Duration::from_millis(u64::from(duration_ms)),
        id: spline_id,
        // `flying` is the decoder's `Flying | Catmullrom`.
        grounded: !flying,
        catmull_rom: flying,
        backward,
        end_facing,
        deck,
        arc,
        facing_fixed,
        fall_from,
        cycle: cycle.map(Cycle::from),
    })
}

/// The [`Spline`] a unit is already riding in its create block, back-dated by
/// [`CreateSpline::time_passed_ms`]; `None` for a degenerate path, a zero duration, a finished
/// one-shot, or anything under `WOW_CREATE_SPLINE=off`.
pub(in crate::net) fn create_spline(spline: CreateSpline) -> Option<Spline> {
    if !create_spline_enabled()
        || spline.duration_ms == 0
        || spline.path.len() < 2
        || (!spline.cyclic && spline.time_passed_ms >= spline.duration_ms)
    {
        return None;
    }
    let passed = Duration::from_millis(u64::from(spline.time_passed_ms));
    let fall_from = spline.falling.then(|| spline.path[0][2]);
    let cycle = spline.cyclic.then_some(Cycle {
        enter: spline.enter_cycle,
        lead: Some(spline.phantoms[0]),
        tail: Some(spline.phantoms[1]),
        duration_mod: spline.duration_mods[0],
        duration_mod_next: spline.duration_mods[1],
    });
    Some(Spline {
        points: spline.path,
        // `checked_sub`: a spline older than the monotonic clock's origin would panic on `-`.
        start: Instant::now()
            .checked_sub(passed)
            .unwrap_or_else(Instant::now),
        duration: Duration::from_millis(u64::from(spline.duration_ms)),
        id: spline.id,
        grounded: !spline.flying,
        catmull_rom: spline.catmull_rom,
        backward: spline.flags & BACKWARD_PATH != 0,
        end_facing: spline.final_facing,
        // The create block's spline tail names no transport; its path is in world coordinates.
        deck: None,
        arc: spline.arc,
        facing_fixed: spline.facing_fixed,
        // Deviation: 12340 takes a created unit's fall start from its movement block, its Z plus
        // the fall over the block's fall time (`0x988990`); the path's first point is where that
        // drop began.
        fall_from,
        cycle,
    })
}

/// One `csp` trace line per create block with a live spline, in either `WOW_CREATE_SPLINE` leg;
/// `left` is the yards still ahead at create time.
pub(in crate::net) fn trace_create_spline(guid: u64, spline: Option<&CreateSpline>) {
    if !benilla_assets::trace::enabled() {
        return;
    }
    let Some(s) = spline else { return };
    let length: f32 = s
        .path
        .windows(2)
        .map(|w| {
            let (dx, dy, dz) = (w[1][0] - w[0][0], w[1][1] - w[0][1], w[1][2] - w[0][2]);
            (dx * dx + dy * dy + dz * dz).sqrt()
        })
        .sum();
    let ridden = s.time_passed_ms as f32 / s.duration_ms.max(1) as f32;
    let left = length * (1.0 - ridden).clamp(0.0, 1.0);
    benilla_assets::trace::line(
        "csp",
        &format!(
            "{guid:#x} nodes={} len={length:.2} left={left:.2} t={}/{} world {} end={:?}{}{}{}",
            s.path.len(),
            s.time_passed_ms,
            s.duration_ms,
            if s.catmull_rom { "catmull" } else { "linear" },
            s.final_facing,
            if s.flying { " flying" } else { "" },
            if s.cyclic { " cyclic" } else { "" },
            if create_spline_enabled() {
                ""
            } else {
                " DROPPED(WOW_CREATE_SPLINE=off)"
            },
        ),
    );
}

/// One `mmv` trace line per `SMSG_MONSTER_MOVE`: the jump to the new path's start, `xy` the
/// desync and `z` only our terrain against the wire's; `arc=` a parabola's acceleration.
pub(in crate::net) fn trace_move_snap(
    guid: u64,
    from: Option<[f32; 3]>,
    start: [f32; 3],
    stop: bool,
    duration_ms: u32,
    arc: Option<SplineArc>,
    facing_fixed: bool,
    falling: bool,
) {
    if !benilla_assets::trace::enabled() {
        return;
    }
    let snap = from.map_or("xy=? z=?".to_string(), |f| {
        let (dx, dy, dz) = (start[0] - f[0], start[1] - f[1], start[2] - f[2]);
        format!("xy={:.2} z={dz:+.2}", (dx * dx + dy * dy).sqrt())
    });
    benilla_assets::trace::line(
        "mmv",
        &format!(
            "{guid:#x} {snap} start=[{:.2},{:.2},{:.2}] dur={duration_ms}{}{}{}{}",
            start[0],
            start[1],
            start[2],
            if stop { " stop" } else { "" },
            arc.map_or(String::new(), |a| format!(
                " arc={:.2}@{}",
                a.vertical_acceleration, a.effect_start_ms
            )),
            if facing_fixed { " fixed" } else { "" },
            if falling { " fall" } else { "" },
        ),
    );
}

/// `WOW_CREATE_SPLINE=off` drops every create-block spline, freezing a unit at first sight until
/// its next `SMSG_MONSTER_MOVE`: an A/B lever for [`create_spline`].
fn create_spline_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("WOW_CREATE_SPLINE").is_ok_and(|v| matches!(v.as_str(), "off" | "0"))
    })
}

/// Writes every path-walking entity's translation and rotation from its [`Spline`] each frame;
/// scale is left alone.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(in crate::net) fn sample_splines(
    mut commands: Commands,
    mut q: Query<(
        Entity,
        &mut Spline,
        &mut Transform,
        Has<CreatureSwimming>,
        // For the `spl` trace only; the sampler never gates on it.
        Option<&benilla_session::net::Guid>,
        // A deck path's destination; `transport::compose_riders` carries it to the world later.
        Option<&mut crate::game_world::transport::TransportRider>,
        // A unit the movement layer moves: its walk only tells the animation.
        Has<super::UnitBody>,
        // The unit we drive, whose path off a vehicle is the mover's own block's.
        Has<benilla_session::net::Embodied>,
        &mut MoveEventCue,
        Option<&super::super::UnitMoveModes>,
    )>,
    mut trace_next: Local<f32>,
    time: Res<Time>,
) {
    let now = Instant::now();
    // The `spl` trace ticks once a second for the whole population, so its lines share an instant.
    let tracing = benilla_assets::trace::enabled_for("spl");
    let tick = tracing && time.elapsed_secs() >= *trace_next;
    if tick {
        *trace_next = time.elapsed_secs() + SPL_TRACE_SECS;
    }
    for (entity, mut spline, mut t, swimming, guid, rider, bodied, driven, mut cue, modes) in &mut q
    {
        if (bodied || driven) && spline.deck.is_none() {
            continue;
        }
        // Written only on a wrap: `Mut` stays clean for a walker.
        if spline.cycle.is_some() && now.saturating_duration_since(spline.start) >= spline.lap() {
            spline.wrap(now);
            if tracing {
                benilla_assets::trace::line(
                    "spl",
                    &format!(
                        "{:#x} WRAP lap={:.3} nodes={} mods={:?}",
                        guid.map_or(0, |g| g.0),
                        spline.lap().as_secs_f32(),
                        spline.points.len(),
                        spline.cycle.map(|c| [c.duration_mod, c.duration_mod_next]),
                    ),
                );
            }
        }
        let (wow_pos, facing, pitch) = spline.sample(now);
        // A deck path's sample is the rider's transport-local pose, composed later this frame.
        if let Some(deck) = spline.deck {
            // Written as a world pose it would sit near the map origin, so a missing or mismatched
            // rider freezes the unit for the frame instead.
            let done = spline.finished(now);
            if let Some(mut rider) = rider.filter(|r| r.transport_guid == deck) {
                rider.local_pos = wow_pos;
                if let Some(f) = facing.or_else(|| spline.turned_kept(rider.local_orientation)) {
                    rider.local_orientation = f;
                }
                // A deck path's end angle and spot are deck-local, like its points (`0x6eb11b`,
                // `0x6eb17f`); the bearing to a unit is taken in the world.
                if done {
                    if let MonsterMoveFacing::Target(_) = spline.end_facing {
                        commands
                            .entity(entity)
                            .try_insert(super::facing::WalkEndFacing(spline.end_facing));
                    } else if let Some(a) =
                        super::facing::resolve_facing(spline.end_facing, wow_pos, |_| None)
                    {
                        rider.local_orientation = a;
                    }
                }
            }
            if done {
                commands.entity(entity).try_remove::<Spline>();
                tell_walked(&spline, swimming, modes, &mut cue);
            }
            continue;
        }
        // The transform as the last frame left it: a `was=` that is not last frame's sample means
        // another system writes this transform.
        let was = tick.then(|| bevy_to_wow(t.translation));
        t.translation = wow_to_bevy(wow_pos);
        if let Some(f) = facing {
            // A flying spline takes the full attitude, a swimming unit its travel pitch, a walker
            // none; roll composes innermost, about the travel axis.
            let (pitch, bank) = if !spline.grounded {
                spline.flight_attitude(now)
            } else if swimming {
                (pitch, 0.0)
            } else {
                (0.0, 0.0)
            };
            t.rotation = if pitch != 0.0 || bank != 0.0 {
                Quat::from_rotation_y(f)
                    * Quat::from_rotation_x(pitch)
                    * Quat::from_rotation_z(bank)
            } else {
                Quat::from_rotation_y(f)
            };
        } else if let Some(f) = spline.turned_kept(super::yaw_of(t.rotation)) {
            t.rotation = Quat::from_rotation_y(f);
        }
        if let Some(was) = was {
            trace_ride(guid.map_or(0, |g| g.0), &spline, wow_pos, was, now);
        }
        // A finished path drops its spline: `creature_anim` reads the spline's presence as moving.
        if spline.finished(now) {
            // The done branch stops the move (`0x6eb0b0` → `0x98bd10` clears forward and back), so
            // the per-frame draw (`0x71fd80`) puts the body level from this frame; the pitch is kept
            // but not drawn.
            let level = Quat::from_rotation_y(super::yaw_of(t.rotation));
            if t.rotation != level {
                t.rotation = level;
            }
            if tracing {
                benilla_assets::trace::line(
                    "spl",
                    &format!("{:#x} DONE — spline dropped", guid.map_or(0, |g| g.0)),
                );
            }
            // try_: a streamed unit can despawn in the same frame, before the commands apply.
            commands.entity(entity).try_remove::<Spline>();
            tell_walked(&spline, swimming, modes, &mut cue);
            if !matches!(spline.end_facing, MonsterMoveFacing::None) {
                commands
                    .entity(entity)
                    .try_insert(super::facing::WalkEndFacing(spline.end_facing));
            }
        }
    }
}

/// The end of a walk no movement block runs, told as a block's path running out is (`0x6eb0b0`):
/// its move stopped (`0x6eb0f8`), a landing or an event.
fn tell_walked(
    spline: &Spline,
    swimming: bool,
    modes: Option<&super::super::UnitMoveModes>,
    cue: &mut MoveEventCue,
) {
    use benilla_movement::{flags as mf, spline as path};
    let mut flags = 0;
    if spline.arc.is_some() {
        flags |= path::PARABOLIC;
    }
    if spline.fall_from.is_some() {
        flags |= path::FALLS;
    }
    let word = modes.map_or(0, |m| m.0.bits()) & !(mf::FORWARD | mf::BACKWARD);
    let stopped = benilla_movement::block::MoveBlock {
        flags: word | if swimming { mf::SWIMMING } else { 0 },
        ..Default::default()
    };
    let mut told = crate::units::creature_anim::move_event::Repicks::default();
    let moved = if spline.backward {
        mf::BACKWARD
    } else {
        mf::FORWARD
    };
    told.path_ended(flags, moved, &stopped);
    if let Some(told) = told.take() {
        cue.tell(told);
    }
}

/// `0x98b5d0`: the progress gap, wrapped into half a lap, re-times the next lap within `0.5..=2`.
pub(super) fn next_lap_modifier(
    progress: f32,
    elapsed_ms: f32,
    duration_ms: f32,
    modifier: f32,
) -> f32 {
    let lap = duration_ms * modifier;
    if lap < 0.01 {
        return 1.0;
    }
    let mut delta = progress - elapsed_ms / lap;
    if delta > 0.5 {
        delta -= 1.0;
    }
    if delta < -0.5 {
        delta += 1.0;
    }
    ((duration_ms - (delta * duration_ms).trunc()) / duration_ms).clamp(0.5, 2.0)
}

/// How often the `spl` tag samples a live ride; one second keeps a busy zone off the trace mutex.
const SPL_TRACE_SECS: f32 = 1.0;

/// One `spl` trace line per live [`Spline`] per [`SPL_TRACE_SECS`]: what is drawn, and in `was=`
/// how far the transform had moved from it coming in.
fn trace_ride(guid: u64, spline: &Spline, pos: [f32; 3], was: [f32; 3], now: Instant) {
    let elapsed = now.saturating_duration_since(spline.start).as_secs_f32();
    let (dx, dy, dz) = (pos[0] - was[0], pos[1] - was[1], pos[2] - was[2]);
    let drift = (dx * dx + dy * dy + dz * dz).sqrt();
    benilla_assets::trace::line(
        "spl",
        &format!(
            "{guid:#x} t={elapsed:.1}/{:.1} pos=[{:.2},{:.2},{:.2}] was={drift:.3} spd={:.2} nodes={} {}{}",
            spline.lap().as_secs_f32(),
            pos[0],
            pos[1],
            pos[2],
            spline.speed(),
            spline.points.len(),
            if spline.grounded { "ground" } else { "flying" },
            if spline.cycle.is_some() { " cyclic" } else { "" },
        ),
    );
}

/// Whether benilla derives this body's swim state in [`mark_swimming_creatures`]. The reference never asks the kind: it links any unit a
/// `SMSG_MONSTER_MOVE` names, and the per-frame vertical-zero gate reads only the mover's flags.
/// So: every `Unit`; a `Player` a server spline has moved or whose create or movement block gave
/// it a body, until the relay takes it back (`derived_before` is [`super::UnitBody`]'s presence);
/// never the body we steer
/// ([`benilla_session::net::Embodied`]); nothing else. A relayed player's Z comes grounded by its own client,
/// and a down-ray would flatten its dead-reckoned jump arc; its swim is decided on its own block
/// as its frame's update moves it ([`super::move_remote_units`]).
pub(crate) fn ground_derived(
    kind: EntityKind,
    splined: bool,
    derived_before: bool,
    embodied: bool,
    relayed: bool,
) -> bool {
    if embodied {
        return false;
    }
    match kind {
        EntityKind::Unit => true,
        EntityKind::Player => !relayed && (splined || derived_before),
        _ => false,
    }
}

type SwimMarkQuery = (
    Entity,
    &'static NetEntity,
    Ref<'static, Transform>,
    Option<&'static CollisionHeight>,
    Option<Ref<'static, ObjectStore>>,
    Has<CreatureSwimming>,
    &'static mut SwimStamp,
    // [`ground_derived`]'s other inputs.
    Has<Spline>,
    // The body carries the flags the swim gates read, too, and takes the decision's verbs.
    Option<&'static mut super::UnitBody>,
    Has<benilla_session::net::Embodied>,
    Has<crate::net::RemoteMotion>,
    // Flight and swim opcodes change the flags without moving the unit; they write this too, and
    // a stop of the decision clears its swim.
    Option<Mut<'static, super::UnitMoveModes>>,
    Has<crate::game_world::transport::TransportRider>,
    // Out of view: with no body the mark feeds only the swim clips, which a parked rig skips.
    Has<benilla_world::rig_anim::AnimParked>,
);

/// A server-moved body ([`ground_derived`]) past the swim boundary, which no packet carries for
/// one. The reference runs its depth decision on every listed mover (`0x6f0bba`) and sets SWIMMING
/// itself on a unit it does not steer.
///
/// The decision reads `UNIT_FIELD_FLAGS` on both legs ([`crate::player::may_swim`]): a unit with
/// none of the three bits walks the lakebed, where vmangos paths it (`Object.cpp:2007`). Depth uses
/// the unit's own collision height; the point the reference measures it from is untraced. A unit
/// aboard a transport never swims (`0x730d75`), and [`held_swim`] names the units the decision
/// leaves as they are. The splash (`sound::water`) sits outside the flag gate, as in the reference.
#[derive(Component)]
pub(crate) struct CreatureSwimming;

/// The reference's swim depth decision for one creature of height `h`, with `depth` `None` over
/// no liquid:
///
/// ```text
/// enter iff  flags ∧ 0.75·h < depth                   (53-bit line, strict, NaN no)
/// stay  iff  flags ∧ liquid ∧ ¬(f32(0.75·h − 1/36) > depth)   (NaN stays)
/// ```
///
/// The player's own tests: [`crate::player::deep_enough_to_start`] and
/// [`crate::player::deep_enough_to_stay`].
/// A false flag term forces a stop at any depth, not only a refused start.
fn creature_swim_state(marked: bool, depth: Option<f32>, h: f32, unit_flags: u32) -> bool {
    if !crate::player::may_swim(unit_flags) {
        return false; // both legs: without a permit a unit can neither start nor stay
    }
    if marked {
        crate::player::deep_enough_to_stay(depth, h)
    } else {
        depth.is_some_and(|d| crate::player::deep_enough_to_start(d, h))
    }
}

/// The decision's verdict on a body's own block that it does not leave alone ([`held_swim`]) and
/// that rides no transport: whether it swims after, from its swim bit, the depth `None` over no
/// liquid, its height and `UNIT_FIELD_FLAGS`. The start leg waits out a rising take-off
/// (`0x730dd5`).
pub(in crate::net) fn block_swims(
    b: &benilla_movement::block::MoveBlock,
    depth: Option<f32>,
    h: f32,
    unit_flags: u32,
) -> bool {
    let was = b.flags & benilla_movement::flags::SWIMMING != 0;
    creature_swim_state(was, depth, h, unit_flags) && (was || !benilla_movement::fall::rising(b))
}

/// The swim state of a unit the decision leaves alone, which is its flags word's: one whose second
/// word has `0x4` (`0x730d1f`), and a swimmer that is flying too (`0x730e83`). `None` for a unit
/// the depth decides. A take-off clears the swim (`0x989890`) and a swim start the flight
/// (`0x989660`), so only a word the server sent with both holds a swimmer out of the water.
pub(in crate::net) fn held_swim(flags: u32, flags2: u16) -> Option<bool> {
    use benilla_movement::flags::{FLYING, SWIMMING};
    let swims = flags & SWIMMING != 0;
    let held = flags2 & crate::player::SKIPS_SWIM_DECISION != 0 || (swims && flags & FLYING != 0);
    held.then_some(swims)
}

/// Maintains [`CreatureSwimming`] on every [`ground_derived`] body from the liquid over its feet, magma
/// and slime included (`0x730d3d`).
///
/// A unit with a movement block ([`super::UnitBody`]) is decided on its block's own swim bit, the
/// word the reference reads (`0x730d96`), and its verdict moves the block
/// ([`super::body::swim_decided`]): a stop starts a fall, which the next decisions follow until
/// the unit is deep enough to swim again, at three quarters of its height. It is decided as its
/// movement arrives ([`SwimOwed`]; twice for a new player) and then after each update that moves it
/// (`0x6f0bba`), in view or not; a still one is left where it is. That verdict is a queued verb,
/// which the next update runs ahead of its move (`0x6efed2`), so this runs before the bodies move,
/// on where the last update left them. Since the block moves on it,
/// that verdict waits for the unit's room, the ground there and its descriptors, which the
/// reference reads before it applies a create's movement (`0x4d6d3b` before `0x4d6d63`).
pub(in crate::net) fn mark_swimming_creatures(
    mut commands: Commands,
    mut units: Query<SwimMarkQuery>,
    world: benilla_world::world_point::WorldPoint,
    facets: benilla_world::terrain_stream::WorldFacets,
    // The dry decisions, for the splash line (`sound::water`); absent where nothing splashes.
    mut dry: Option<ResMut<crate::player::DryDecisions>>,
) {
    // Another set of surfaces drops every stamp held before this run; one set in this run stands.
    let liquids_changed = world.liquids_changed();
    for (
        e,
        net,
        t,
        collision,
        store,
        marked,
        mut stamp,
        splined,
        mut body,
        embodied,
        relayed,
        mut modes,
        aboard,
        parked,
    ) in &mut units
    {
        let derived = ground_derived(net.kind, splined, body.is_some(), embodied, relayed);
        if let Some(b) = body.as_mut().filter(|_| derived) {
            let held = held_swim(b.block.flags, b.block.flags2).is_some();
            let rides = aboard && !held;
            if rides {
                // Off the deck it is asked again.
                if b.swim_owed != SwimOwed::Status {
                    b.swim_owed = SwimOwed::Status;
                }
                // The walk still decides a rider it moves (`0x6f0bba`): a transport only refuses
                // the swim (`0x730d75`), and the dry branch runs the splash line whatever that
                // refused. Here only that line is run; the swim stays off.
                let swims = b.block.flags & benilla_movement::flags::SWIMMING != 0;
                if swims || dry.is_none() {
                    if b.walked {
                        b.walked = false;
                    }
                } else if let Some(dry) = dry.as_mut().filter(|_| b.walked) {
                    let wow = bevy_to_wow(t.translation);
                    let claim = world.claim_at(benilla_world::world_point::Subject::Unit(e), wow);
                    if claim != benilla_world::liquid::LiquidClaim::Unknown
                        && facets.map().loaded_at(wow[0], wow[1])
                    {
                        let depth = world
                            .liquid_at_claimed(claim, wow)
                            .map_or(0.0, |hit| hit.surface_z - wow[2]);
                        dry.0.push(crate::player::DryDecision {
                            unit: crate::player::Decided::Unit(e),
                            depth,
                            h: collision.copied().unwrap_or_default().0,
                            create: false,
                        });
                        b.walked = false;
                    }
                }
            } else if b.swim_owed != SwimOwed::None || b.walked {
                let own = collision.copied().unwrap_or_default();
                // The heights the decisions owed read, in order; one decision past them. A block
                // the create left still is decided in the constructor first (`0x73fb44` ->
                // `0x6eb9a6`), on the constructor's height (`0x6ebd75`).
                let ctor = Some(CollisionHeight::default());
                let heights = match b.swim_owed {
                    SwimOwed::Create { still: true } => [ctor, ctor],
                    SwimOwed::Create { still: false } => [ctor, None],
                    SwimOwed::CreatePlayer { still: true } => [ctor, Some(own)],
                    _ => [Some(own), None],
                };
                if held {
                    (b.swim_owed, b.walked) = (SwimOwed::None, false);
                } else if let Some(store) = store.as_ref() {
                    let wow = bevy_to_wow(t.translation);
                    let claim = world.claim_at(benilla_world::world_point::Subject::Unit(e), wow);
                    if claim != benilla_world::liquid::LiquidClaim::Unknown
                        && facets.map().loaded_at(wow[0], wow[1])
                    {
                        let depth = world
                            .liquid_at_claimed(claim, wow)
                            .map(|hit| hit.surface_z - wow[2]);
                        // The decisions on the constructor's height run before the unit has its
                        // splash sound (`0x73f718` zeroes it, `0x73fef2` sets it): the
                        // constructor's and a creature's create (`0x73fd0b`). A player's init
                        // (`0x6e8397`) runs after, on its own height.
                        let silent = match b.swim_owed {
                            SwimOwed::Create { still: true } => 2,
                            SwimOwed::Create { still: false }
                            | SwimOwed::CreatePlayer { still: true } => 1,
                            _ => 0,
                        };
                        // The constructor's own decision reads no liquid: the unit's map entity is
                        // made after the constructor (`0x4d401a`, then `0x743760` -> `0x7438b0`),
                        // so `0x77f1e0` finds none (`0x77f1e8`) and its depth is 0 (`0x730d42`).
                        // Dry, its splash line cannot cross and stores 0; swimming, it stops the
                        // swim at once (`0x730e8f` -> `0x721290` -> `0x7212f0` -> `0x6eb020`),
                        // which the create's decision then finds stopped.
                        let constructed = usize::from(matches!(
                            b.swim_owed,
                            SwimOwed::Create { still: true }
                                | SwimOwed::CreatePlayer { still: true }
                        ));
                        // The walk's verdict is queued (`0x6f0bba`); one as its movement arrives
                        // runs at once (`0x6eb9a6`), with no event.
                        let queued = match b.swim_owed {
                            SwimOwed::None => true,
                            SwimOwed::Status => {
                                b.block.flags & benilla_movement::flags::KEEPS_LISTED != 0
                            }
                            SwimOwed::Create { .. } | SwimOwed::CreatePlayer { .. } => false,
                        };
                        (b.swim_owed, b.walked) = (SwimOwed::None, false);
                        for (i, height) in heights.into_iter().flatten().enumerate() {
                            let was = b.block.flags & benilla_movement::flags::SWIMMING != 0;
                            let read = if i < constructed { None } else { depth };
                            if let Some(dry) = dry.as_mut().filter(|_| !was) {
                                dry.0.push(crate::player::DryDecision {
                                    unit: crate::player::Decided::Unit(e),
                                    depth: read.unwrap_or(0.0),
                                    h: height.0,
                                    create: i < silent,
                                });
                            }
                            let swims = block_swims(&b.block, read, height.0, store.0.unit_flags());
                            if swims != was {
                                super::body::swim_decided(b, swims);
                                // A start at once takes the body off the movers list unless
                                // something keeps it there (`0x721210` -> `0x6ebf70` ->
                                // `0x6eaf50`), as after the constructor's stop listed it.
                                if swims && !queued {
                                    super::body::unlist(b, true, &mut facets.source());
                                }
                                // The queued verb's own move event (`0x6eff05`, `0x6efaaa`).
                                b.repick.event(queued);
                                // One word in the reference: the stop clears the granted swim too.
                                if let Some(m) = modes.as_mut().filter(|_| !swims) {
                                    if m.0.intersects(
                                        crate::units::creature_anim::move_flags::SWIMMING,
                                    ) {
                                        m.0.remove(
                                            crate::units::creature_anim::move_flags::SWIMMING,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // The mark is the block's swim, once its movement was decided.
            if rides || b.swim_owed == SwimOwed::None {
                let swims = !rides && b.block.flags & benilla_movement::flags::SWIMMING != 0;
                if swims && !marked {
                    commands.entity(e).insert(CreatureSwimming);
                } else if !swims && marked {
                    commands.entity(e).remove::<CreatureSwimming>();
                }
            }
            continue;
        }
        let evaluated = stamp.0;
        // What this visit does to the stamp: set it, drop it, or leave it.
        let (mut set, mut dropped) = (false, false);
        let due = !evaluated
            || t.is_changed()
            || world.room_changed(e)
            || store.as_ref().is_some_and(|s| s.is_changed())
            || modes.as_ref().is_some_and(|m| m.is_changed());
        let mut decided = None;
        if due {
            if parked && !embodied {
                // A parked unit drops its stamp, so the frame it wakes re-asks the water it
                // stands in.
                dropped = true;
            } else if !derived {
                // A kind no input can admit (a GameObject) is stamped once, so the gate drops
                // it; a player can join the set standing still, and stays unstamped. GameObjects
                // don't swim; a relayed player's block is decided as it moves.
                set = !evaluated && !matches!(net.kind, EntityKind::Unit | EntityKind::Player);
            } else if aboard {
                dropped = true;
                decided = Some(false);
            } else {
                // The unit's own room decides whose liquid answers (an interior's, not the ADT
                // water over it). An unsettled claim may not enter swim, but a stale mark may
                // always clear; unstamped, it is retried until the claim lands.
                // The room is looked up once, for this test and the liquid query both.
                let wow = bevy_to_wow(t.translation);
                let claim = world.claim_at(benilla_world::world_point::Subject::Unit(e), wow);
                if marked || claim != benilla_world::liquid::LiquidClaim::Unknown {
                    set = !evaluated;
                    let depth = world
                        .liquid_at_claimed(claim, wow)
                        .map(|hit| hit.surface_z - wow[2]);
                    let h = collision.copied().unwrap_or_default().0;
                    // Flags read 0 until the descriptor block lands; a changed `ObjectStore`
                    // re-asks then.
                    let flags = store.as_ref().map_or(0, |s| s.0.unit_flags());
                    decided = Some(creature_swim_state(marked, depth, h, flags));
                    // A unit with no movement block, which the reference never has: its
                    // decisions are these, and none is known for a create's.
                    if let Some(dry) = dry.as_mut().filter(|_| !marked) {
                        dry.0.push(crate::player::DryDecision {
                            unit: crate::player::Decided::Unit(e),
                            depth: depth.unwrap_or(0.0),
                            h,
                            create: false,
                        });
                    }
                }
            }
        }
        match decided {
            Some(true) if !marked => {
                commands.entity(e).insert(CreatureSwimming);
            }
            Some(false) if marked => {
                commands.entity(e).remove::<CreatureSwimming>();
            }
            _ => {}
        }
        let stamped = set || (evaluated && !dropped && !liquids_changed);
        if stamped != evaluated {
            stamp.0 = stamped;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::{GRAVITY, TERMINAL_VELOCITY};

    /// The swim stamp is set and cleared as units move, so it is a field the entity is born
    /// with: stamping and clearing leave the unit in the archetype it had.
    #[test]
    fn stamping_a_unit_moves_no_archetype() {
        let mut world = World::new();
        let unit = world
            .spawn(NetEntity {
                kind: EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            })
            .id();
        let born = world.entity(unit).archetype().id();
        assert!(!world.get::<SwimStamp>(unit).expect("born with the stamp").0);
        world.get_mut::<SwimStamp>(unit).unwrap().0 = true;
        assert_eq!(world.entity(unit).archetype().id(), born);
        assert_eq!(
            world.archetypes().len(),
            2,
            "the empty archetype and the unit's own"
        );
    }

    /// A spline `frac` of the way through its ride: 10 s duration, started `frac·10 s` ago.
    fn spline_at(points: Vec<[f32; 3]>, grounded: bool, frac: f32) -> (Spline, Instant) {
        let spline = Spline {
            deck: None,
            arc: None,
            facing_fixed: false,
            fall_from: None,
            points,
            start: Instant::now() - Duration::from_secs_f32(10.0 * frac),
            duration: Duration::from_secs(10),
            id: 7,
            grounded,
            catmull_rom: !grounded,
            end_facing: benilla_protocol::MonsterMoveFacing::None,
            cycle: None,
            backward: false,
        };
        let now = Instant::now();
        (spline, now)
    }

    /// A backward walk faces its tangent less π (`0x98cc29`); a fixed or falling one keeps the
    /// facing. A flying one banks by its travel, not the turned facing.
    #[test]
    fn a_backward_path_faces_away_from_its_tangent() {
        let line = vec![[0.0, 0.0, 0.0], [0.0, 10.0, 0.0]];
        let (mut s, now) = spline_at(line, true, 0.5);
        s.backward = true;
        let facing = s.sample(now).1.expect("faced");
        assert!((facing - 3.0 * PI / 2.0).abs() < 1e-5, "{facing}");
        s.facing_fixed = true;
        assert_eq!(s.sample(now).1, None);
        s.facing_fixed = false;
        s.fall_from = Some(0.0);
        assert_eq!(s.sample(now).1, None);
        assert_eq!(s.turned_kept(1.0), Some(1.0 + PI));
        s.backward = false;
        assert_eq!(s.turned_kept(1.0), None);

        let turn = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
        let (mut s, now) = spline_at(turn, false, 0.48);
        let forward = s.flight_attitude(now);
        s.backward = true;
        let back = s.flight_attitude(now);
        assert!(forward.1.abs() > 0.1, "banked: {forward:?}");
        assert!((forward.1 - back.1).abs() < 1e-4, "{forward:?} {back:?}");
    }

    /// A knockback (`MoveKnockbackFrom`: 2 yd high over 10 s, `a = 8h/T²`) arcs over the chord,
    /// keeps its facing, and is airborne only while the arc flies.
    #[test]
    fn a_knockback_arc_rises_over_the_chord_and_keeps_its_facing() {
        let knockback = |frac| {
            let (mut s, now) = spline_at(vec![[0.0, 0.0, 0.0], [-10.0, 0.0, 0.0]], true, frac);
            s.arc = Some(SplineArc {
                vertical_acceleration: 2.0 * 8.0 / 100.0,
                effect_start_ms: 0,
            });
            s.facing_fixed = true;
            (s, now)
        };
        let (s, now) = knockback(0.5);
        let (pos, facing, _) = s.sample(now);
        assert!((pos[0] + 5.0).abs() < 0.05, "{pos:?}");
        assert!((pos[2] - 2.0).abs() < 0.01, "the peak: {pos:?}");
        assert_eq!(facing, None, "the facing is fixed, not the path's");
        assert!(s.airborne(now).is_some_and(|vz| vz.abs() < 0.01));
        let (s, now) = knockback(0.1);
        assert!(s.airborne(now).is_some_and(|vz| vz > 0.5), "rising");
        assert!(s.sample(now).0[2] > 0.5);
        let (s, now) = knockback(1.0);
        assert_eq!(s.airborne(now), None, "landed");
        assert_eq!(s.sample(now).0[2], 0.0);
    }

    /// A corpse's drop (`MoveFall`, `SPLINEFLAG_FALLING`): Z falls from rest, not along the chord,
    /// stops at the end's, keeps the facing, and the clamp waits only while it is in the air.
    #[test]
    fn a_falling_path_drops_by_the_fall_curve_and_lands_on_its_end() {
        let fall = |frac| {
            let (mut s, now) = spline_at(vec![[0.0, 0.0, 20.0], [1.0, 0.0, 0.0]], true, frac);
            s.fall_from = Some(20.0);
            (s, now)
        };
        // 0.5 s in: g/2·t² = 2.41 yd down, where the chord would be 1 yd down.
        let (s, now) = fall(0.05);
        let (pos, facing, _) = s.sample(now);
        assert!(
            (pos[2] - (20.0 - 0.5 * GRAVITY * 0.25)).abs() < 0.05,
            "{pos:?}"
        );
        assert_eq!(facing, None, "the facing stays");
        assert!(s.falling_in_air(now));
        // 2 s in it would have fallen 38.6 yd: it rests on the end.
        let (s, now) = fall(0.2);
        assert_eq!(s.sample(now).0[2], 0.0);
        assert!(!s.falling_in_air(now), "landed: the clamp takes it back");
        // An unflagged path walks the chord and is never in the air.
        let (mut s, now) = fall(0.05);
        s.fall_from = None;
        assert!((s.sample(now).0[2] - 19.0).abs() < 0.05);
        assert!(!s.falling_in_air(now));
    }

    /// The fall from rest (`0x986f00`) is `g/2·t²`, then linear at terminal speed, and continuous.
    #[test]
    fn the_fall_distance_caps_at_terminal_speed() {
        assert!((fall_distance(1.0) - 9.645_553).abs() < 1e-4);
        let knee = TERMINAL_VELOCITY / GRAVITY;
        assert!((fall_distance(knee - 1e-4) - fall_distance(knee + 1e-4)).abs() < 0.02);
        let one_more = fall_distance(knee + 2.0) - fall_distance(knee + 1.0);
        assert!((one_more - TERMINAL_VELOCITY).abs() < 1e-3);
    }

    /// An arc's effect start keeps the path on the ground until it passes.
    #[test]
    fn an_arc_flies_only_after_its_effect_start() {
        let (mut s, now) = spline_at(vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]], true, 0.2);
        s.arc = Some(SplineArc {
            vertical_acceleration: 1.0,
            effect_start_ms: 5_000,
        });
        assert_eq!(s.airborne(now), None);
        assert_eq!(s.sample(now).0[2], 0.0);
        assert!(s.sample(now).1.is_some(), "facing along the path");
    }

    /// A ground path is a straight lerp: mid first leg of an L it sits on the chord, facing along.
    #[test]
    fn ground_path_samples_linearly() {
        let pts = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
        let (s, now) = spline_at(pts, true, 0.25); // half of segment 0 (20 yd total)
        let (pos, facing, pitch) = s.sample(now);
        assert!(
            (pos[0] - 5.0).abs() < 0.05 && pos[1].abs() < 1e-3,
            "{pos:?}"
        );
        assert!(facing.unwrap().abs() < 1e-3);
        assert_eq!(pitch, 0.0);
    }

    /// A flying path passes through every waypoint: at the chord-length boundary it is the corner.
    #[test]
    fn flying_path_passes_through_waypoints() {
        let pts = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
        let (s, now) = spline_at(pts, false, 0.5); // exactly the corner (10 of 20 yd)
        let (pos, _, _) = s.sample(now);
        assert!(
            (pos[0] - 10.0).abs() < 0.05 && pos[1].abs() < 0.05,
            "corner waypoint expected, got {pos:?}"
        );
    }

    /// A flying path curves off the straight chord mid-segment, where a ground path stays on it.
    #[test]
    fn flying_path_bends_off_the_chord() {
        let pts = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
        let (s, now) = spline_at(pts, false, 0.25);
        let (pos, _, _) = s.sample(now);
        assert!(
            pos[1].abs() > 0.1,
            "expected a curved deviation off the y=0 chord, got {pos:?}"
        );
    }

    /// The sampler follows the spline's mode, not its Flying bit: a ground walk sent Catmull-Rom
    /// (`0x40000`) curves, and stays terrain-clamped (`0x6f15c3`).
    #[test]
    fn a_catmull_rom_ground_walk_curves() {
        let pts = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
        let (mut s, now) = spline_at(pts, true, 0.25);
        assert!(s.sample(now).0[1].abs() < 1e-4, "linear stays on the chord");
        s.catmull_rom = true;
        assert!(s.sample(now).0[1].abs() > 0.1, "Catmull-Rom bends off it");
        assert!(s.grounded);
    }

    /// A create spline's mode is `Flying | Catmullrom`, and its final facing rides to the walk.
    #[test]
    fn a_create_spline_keeps_its_mode_and_final_facing() {
        let s = create_spline(CreateSpline {
            path: vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.0]],
            id: 7,
            time_passed_ms: 0,
            duration_ms: 12_000,
            flying: false,
            cyclic: false,
            enter_cycle: false,
            duration_mods: [1.0, 1.0],
            phantoms: [[0.0; 3]; 2],
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            final_facing: MonsterMoveFacing::Angle(2.0),
            catmull_rom: true,
            flags: 0,
            effect_start_ms: 0,
        })
        .expect("a live walk");
        assert!(s.catmull_rom && s.grounded);
        assert!(matches!(s.end_facing, MonsterMoveFacing::Angle(a) if a == 2.0));
    }

    /// A backward path with a fixed facing turns the kept one half way round on every step, as the
    /// mover's does (`0x98cc29`), in the world and on a deck.
    #[test]
    fn a_fixed_backward_path_turns_the_kept_facing_each_step() {
        const SHIP: u64 = 5;
        for deck in [None, Some(SHIP)] {
            let mut app = App::new();
            app.init_resource::<Time>()
                .add_systems(Update, sample_splines);
            let (mut s, _) = spline_at(vec![[0.0; 3], [10.0, 0.0, 0.0]], true, 0.1);
            s.duration = Duration::from_secs(1000);
            (s.backward, s.facing_fixed, s.deck) = (true, true, deck);
            let unit = app
                .world_mut()
                .spawn((s, Transform::from_rotation(Quat::from_rotation_y(1.0))))
                .id();
            if deck.is_some() {
                app.world_mut().entity_mut(unit).insert(
                    crate::game_world::transport::TransportRider {
                        transport_guid: SHIP,
                        local_pos: [0.0; 3],
                        local_orientation: 1.0,
                        seat: -1,
                    },
                );
            }
            for turned in [1.0 + PI, 1.0] {
                app.update();
                let yaw = match app
                    .world()
                    .get::<crate::game_world::transport::TransportRider>(unit)
                {
                    Some(rider) => rider.local_orientation,
                    None => {
                        super::super::yaw_of(app.world().get::<Transform>(unit).unwrap().rotation)
                    }
                };
                let off = (yaw - turned + PI).rem_euclid(TAU) - PI;
                assert!(off.abs() < 1e-4, "{deck:?}: {yaw} {turned}");
            }
        }
    }

    /// A create's walk runs backward on its flags' backward bit (`0x6f1240`).
    #[test]
    fn a_created_backward_walk_is_backward() {
        let s = create_spline(CreateSpline {
            path: vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.0]],
            id: 7,
            time_passed_ms: 0,
            duration_ms: 12_000,
            flying: false,
            cyclic: false,
            enter_cycle: false,
            duration_mods: [1.0, 1.0],
            phantoms: [[0.0; 3]; 2],
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            final_facing: MonsterMoveFacing::Angle(2.0),
            catmull_rom: true,
            flags: BACKWARD_PATH,
            effect_start_ms: 0,
        })
        .expect("a live walk");
        assert!(s.backward);
    }

    /// A walk that ends hands its final facing on; one with none leaves nothing.
    #[test]
    fn a_finished_walk_leaves_its_final_facing() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_systems(Update, sample_splines);
        let walk = |end_facing| {
            let (mut s, _) = spline_at(vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]], true, 2.0);
            s.end_facing = end_facing;
            s
        };
        let faced = app
            .world_mut()
            .spawn((Transform::default(), walk(MonsterMoveFacing::Angle(1.0))))
            .id();
        let plain = app
            .world_mut()
            .spawn((Transform::default(), walk(MonsterMoveFacing::None)))
            .id();
        app.update();
        let w = app.world();
        assert!(w.get::<Spline>(faced).is_none(), "the walk is over");
        assert!(matches!(
            w.get::<super::super::facing::WalkEndFacing>(faced).map(|f| f.0),
            Some(MonsterMoveFacing::Angle(a)) if a == 1.0
        ));
        assert!(w
            .get::<super::super::facing::WalkEndFacing>(plain)
            .is_none());
    }

    /// A deck path ends facing its spot, in the deck's frame, or its unit, from the world into it
    /// (`0x6eb0f6`); a unit not there keeps the walk's facing, a backward fixed one its turned one.
    #[test]
    fn a_deck_walk_ends_facing_in_the_decks_frame() {
        use super::super::facing::apply_walk_end_facing;
        use crate::game_world::transport::TransportRider;
        use benilla_session::net::GuidIndex;
        use std::f32::consts::FRAC_PI_2;
        const SHIP: u64 = 5;
        const ASHORE: u64 = 6;
        const ABOARD: u64 = 7;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<GuidIndex>()
            .add_systems(Update, (sample_splines, apply_walk_end_facing).chain());
        let deck = Transform::from_translation(wow_to_bevy([100.0, 200.0, 10.0]))
            .with_rotation(Quat::from_rotation_y(1.0));
        let on_deck =
            |p: [f32; 3]| Transform::from_translation(deck.transform_point(wow_to_bevy(p)));
        let rider = |local_pos| TransportRider {
            transport_guid: SHIP,
            local_pos,
            local_orientation: 0.5,
            seat: -1,
        };
        let ship = app.world_mut().spawn(deck).id();
        // Off the deck's left, in the world.
        let ashore = app.world_mut().spawn(on_deck([4.0, -3.0, 0.0])).id();
        // Behind the path's end, its world pose not composed yet.
        let aboard = app
            .world_mut()
            .spawn((Transform::default(), rider([1.0, 0.0, 0.0])))
            .id();
        app.world_mut().resource_mut::<GuidIndex>().0.extend([
            (SHIP, ship),
            (ASHORE, ashore),
            (ABOARD, aboard),
        ]);
        let cases = [
            (MonsterMoveFacing::Spot([4.0, 3.0, 0.0]), false, FRAC_PI_2),
            (MonsterMoveFacing::Target(ASHORE), false, -FRAC_PI_2),
            (MonsterMoveFacing::Target(ABOARD), false, PI),
            (MonsterMoveFacing::Target(0x99), false, 0.0),
            (MonsterMoveFacing::Angle(2.0), false, 2.0),
            (MonsterMoveFacing::Spot([4.0, 3.0, 0.0]), true, FRAC_PI_2),
            (MonsterMoveFacing::Target(0x99), true, 0.5 - PI),
        ];
        let units = cases.map(|(end_facing, turned, want)| {
            let (mut s, _) = spline_at(vec![[0.0; 3], [4.0, 0.0, 0.0]], true, 2.0);
            (s.deck, s.end_facing) = (Some(SHIP), end_facing);
            (s.backward, s.facing_fixed) = (turned, turned);
            let e = app
                .world_mut()
                .spawn((s, Transform::default(), rider([0.0; 3])))
                .id();
            (e, end_facing, want)
        });
        app.update();
        for (e, end_facing, want) in units {
            let yaw = app
                .world()
                .get::<TransportRider>(e)
                .unwrap()
                .local_orientation;
            let off = (yaw - want + PI).rem_euclid(TAU) - PI;
            assert!(off.abs() < 1e-4, "{end_facing:?}: {yaw}, want {want}");
        }
    }

    /// A flyer that ends its path on a climb hovers level (`0x6eb0b0` stops the move, `0x71fd80`
    /// then draws no pitch), keeping its heading; mid-ride it is pitched along the climb.
    #[test]
    fn a_flight_that_ends_on_a_climb_hovers_level() {
        use bevy::math::EulerRot;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_systems(Update, sample_splines);
        let climb = |frac| spline_at(vec![[0.0, 0.0, 0.0], [10.0, 10.0, 10.0]], false, frac).0;
        let riding = app
            .world_mut()
            .spawn((Transform::default(), climb(0.5)))
            .id();
        let done = app
            .world_mut()
            .spawn((Transform::default(), climb(2.0)))
            .id();
        app.update();
        let euler = |e| {
            app.world()
                .get::<Transform>(e)
                .unwrap()
                .rotation
                .to_euler(EulerRot::YXZ)
        };
        let heading = std::f32::consts::FRAC_PI_4;
        let (yaw, pitch, _) = euler(riding);
        assert!((yaw - heading).abs() < 1e-3, "riding heading: {yaw}");
        assert!(pitch > 0.5, "pitched along the climb mid-ride: {pitch}");
        assert!(
            app.world().get::<Spline>(done).is_none(),
            "the flight is over"
        );
        let (yaw, pitch, roll) = euler(done);
        assert!((yaw - heading).abs() < 1e-3, "the heading is kept: {yaw}");
        assert_eq!((pitch, roll), (0.0, 0.0), "hovers level");
    }

    /// A walk no movement block runs tells its end as a block's does (`0x6eb1bf`-`0x6eb1f5`), a deck
    /// path's too, and nothing before it.
    #[test]
    fn a_walks_end_is_told_as_a_paths_is() {
        for deck in [None, Some(5)] {
            for (arc, falls, frac, event, loud) in [
                (true, false, 2.0, false, Some(true)),
                (false, true, 2.0, false, Some(false)),
                (false, false, 2.0, true, None),
                (true, false, 0.1, false, None),
            ] {
                let mut app = App::new();
                app.add_plugins(MinimalPlugins)
                    .add_systems(Update, sample_splines);
                let (mut s, _) = spline_at(vec![[0.0, 0.0, 2.0], [5.0, 0.0, 0.0]], true, frac);
                s.deck = deck;
                s.arc = arc.then_some(SplineArc {
                    vertical_acceleration: 0.2,
                    effect_start_ms: 0,
                });
                s.fall_from = falls.then_some(2.0);
                let e = app.world_mut().spawn((Transform::default(), s)).id();
                app.update();
                let cue = app.world().get::<super::MoveEventCue>(e).unwrap();
                let what = format!("{deck:?} arc {arc} falls {falls} at {frac}");
                assert_eq!(cue.0 != 0, event, "{what}");
                assert_eq!(cue.1.landed.map(|l| l.loud), loud, "{what}");
                assert!(cue.1.landed.is_none_or(|l| l.flags.is_empty()), "{what}");
            }
        }
    }

    /// A cyclic path never ends: the spline stays and no end facing is owed.
    #[test]
    fn a_cyclic_walk_outlives_its_lap() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_systems(Update, sample_splines);
        let (mut s, _) = spline_at(vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]], true, 2.0);
        s.end_facing = MonsterMoveFacing::Angle(1.0);
        s.cycle = Some(super::Cycle {
            enter: false,
            lead: None,
            tail: None,
            duration_mod: 1.0,
            duration_mod_next: 1.0,
        });
        let start = s.start;
        let e = app.world_mut().spawn((Transform::default(), s)).id();
        app.update();
        let w = app.world();
        let s = w.get::<Spline>(e).expect("the loop runs on");
        assert!(s.start > start, "the wrap moved its start up");
        assert!(w.get::<super::super::facing::WalkEndFacing>(e).is_none());
    }

    /// A create block's cyclic ride keeps its wire modifiers and controls, and past its lap wraps.
    #[test]
    fn a_created_cyclic_ride_past_its_lap_still_rides() {
        let s = create_spline(CreateSpline {
            path: vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [0.0, 0.0, 0.0]],
            id: 1,
            time_passed_ms: 6_000,
            duration_ms: 5_000,
            flying: true,
            cyclic: true,
            enter_cycle: false,
            duration_mods: [1.5, 0.75],
            phantoms: [[5.0, 0.0, 0.0], [5.0, 5.0, 0.0]],
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            final_facing: MonsterMoveFacing::None,
            catmull_rom: true,
            flags: 0,
            effect_start_ms: 0,
        })
        .expect("a loop is never finished");
        let c = s.cycle.expect("cyclic");
        assert_eq!(c.lead, Some([5.0, 0.0, 0.0]));
        assert_eq!(c.tail, Some([5.0, 5.0, 0.0]));
        assert_eq!((c.duration_mod, c.duration_mod_next), (1.5, 0.75));
        assert_eq!(s.lap(), Duration::from_millis(7_500));
    }

    /// A walk that ends in the frame its unit despawns, the despawn applied first, does not panic
    /// (#924); neither does the end-facing pass on a unit despawned the same way.
    #[test]
    fn a_walk_ending_as_its_unit_despawns_does_not_panic() {
        use super::super::facing::{apply_walk_end_facing, WalkEndFacing};
        use bevy::ecs::schedule::ScheduleBuildSettings;
        #[derive(Resource)]
        struct Doomed(Vec<Entity>);
        fn despawn(mut commands: Commands, doomed: Res<Doomed>) {
            for &e in &doomed.0 {
                commands.entity(e).despawn();
            }
        }
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<benilla_session::net::GuidIndex>()
            .add_systems(
                Update,
                (despawn, sample_splines, apply_walk_end_facing).chain(),
            );
        // One sync point at the schedule's end applies the despawn ahead of the walk's commands.
        app.edit_schedule(Update, |s| {
            s.set_build_settings(ScheduleBuildSettings {
                auto_insert_apply_deferred: false,
                ..default()
            });
        });
        let (mut walk, _) = spline_at(vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]], true, 2.0);
        walk.end_facing = MonsterMoveFacing::Angle(1.0);
        let walking = app.world_mut().spawn((Transform::default(), walk)).id();
        let facing = app
            .world_mut()
            .spawn((
                Transform::default(),
                WalkEndFacing(MonsterMoveFacing::Angle(1.0)),
            ))
            .id();
        app.insert_resource(Doomed(vec![walking, facing]));
        app.update();
        assert!(app.world().get_entity(walking).is_err());
        assert!(app.world().get_entity(facing).is_err());
    }

    /// A straight climb pitches by the tangent (45° here) and never banks: θ = 2·acos(1) = 0.
    #[test]
    fn a_straight_climb_pitches_by_the_tangent_and_never_banks() {
        let pts = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 10.0]];
        let (s, now) = spline_at(pts, false, 0.3);
        let (pitch, bank) = s.flight_attitude(now);
        assert!(
            (pitch - std::f32::consts::FRAC_PI_4).abs() < 0.05,
            "45° climb tangent, got pitch {pitch}"
        );
        assert_eq!(bank, 0.0, "no bank on a straight path");
    }

    /// A left turn (`cross > 0`) banks positive, a right turn negative, both inside the snap.
    #[test]
    fn a_turn_banks_into_itself() {
        let left = vec![[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [30.0, 30.0, 0.0]];
        let (s, now) = spline_at(left, false, 0.42);
        let (_, bank) = s.flight_attitude(now);
        assert!(
            bank > 0.1 && bank < std::f32::consts::FRAC_PI_2,
            "left turn leans left, unsnapped — got {bank}"
        );
        let right = vec![[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [30.0, -30.0, 0.0]];
        let (s, now) = spline_at(right, false, 0.42);
        let (_, bank) = s.flight_attitude(now);
        assert!(
            bank < -0.1 && bank > -std::f32::consts::FRAC_PI_2,
            "right turn leans right, unsnapped — got {bank}"
        );
    }

    /// A create-block spline joins the walk in progress: 9 s into a 12 s, 20-yd path is 15 yd in.
    #[test]
    fn a_create_spline_joins_the_walk_in_progress() {
        let s = create_spline(CreateSpline {
            path: vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.0]],
            id: 7,
            time_passed_ms: 9_000,
            duration_ms: 12_000,
            flying: false,
            cyclic: false,
            enter_cycle: false,
            duration_mods: [1.0, 1.0],
            phantoms: [[0.0; 3]; 2],
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            final_facing: benilla_protocol::MonsterMoveFacing::None,
            catmull_rom: false,
            flags: 0,
            effect_start_ms: 0,
        })
        .expect("a live walk");
        let (pos, facing, _) = s.sample(Instant::now());
        assert!(
            (pos[0] - 15.0).abs() < 0.05 && pos[1].abs() < 1e-3,
            "expected three quarters along, got {pos:?}"
        );
        assert!(facing.unwrap().abs() < 1e-3, "facing down the path");
        assert!(s.grounded, "no Flying bit ⇒ terrain-clamped");
    }

    /// A finished or degenerate create-block ride is no walk.
    #[test]
    fn a_finished_or_degenerate_create_spline_is_no_walk() {
        let spline = |time_passed_ms, duration_ms, path: Vec<[f32; 3]>| CreateSpline {
            path,
            id: 1,
            time_passed_ms,
            duration_ms,
            flying: false,
            cyclic: false,
            enter_cycle: false,
            duration_mods: [1.0, 1.0],
            phantoms: [[0.0; 3]; 2],
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            final_facing: benilla_protocol::MonsterMoveFacing::None,
            catmull_rom: false,
            flags: 0,
            effect_start_ms: 0,
        };
        let straight = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
        assert!(create_spline(spline(5_000, 5_000, straight.clone())).is_none());
        assert!(create_spline(spline(0, 0, straight)).is_none());
        assert!(create_spline(spline(0, 5_000, vec![[1.0, 2.0, 3.0]])).is_none());
    }

    /// Near a hairpin the doubled angle passes π/2 and the bank holds there, never upside down
    /// (`0x482940` with ±π/2).
    #[test]
    fn a_hairpin_holds_the_bank_at_a_quarter_roll() {
        let pts = vec![[0.0, 0.0, 0.0], [80.0, 0.0, 0.0], [0.0, 4.0, 0.0]];
        let (s, now) = spline_at(pts, false, 0.47);
        let (_, bank) = s.flight_attitude(now);
        assert_eq!(
            bank.abs(),
            std::f32::consts::FRAC_PI_2,
            "the bank is held to ±π/2, got {bank}"
        );
    }
}

/// [`creature_swim_state`] at a sea giant's numbers: with no swim flag it wades at any depth
/// (without `CREATURE_STATIC_FLAG_CAN_SWIM` vmangos clears `UNIT_FLAG_USE_SWIM_ANIMATION`,
/// `Creature.cpp:517`); with any one of the three gate bits it swims.
#[cfg(test)]
mod swim_gate {
    use super::creature_swim_state;
    use crate::player::{swim_enter_depth, swim_exit_depth};

    /// The Shore Strider from the DBCs: display 4945 → CreatureModelData 35 (`SeaGiant.mdx`),
    /// `collisionHeight` 2.083, `CreatureDisplayInfo.scale` 1.75, `modelScale` 1.0.
    const SEA_GIANT_H: f32 = 2.083 * 1.75;

    const NO_FLAGS: u32 = 0;
    const USE_SWIM_ANIMATION: u32 = 0x8000;
    const PLAYER_CONTROLLED: u32 = 0x8;
    const PET_IN_COMBAT: u32 = 0x800;

    /// The sea giant's swim line as an f32 depth, 2.73393750191 (the line itself is 2.73393756151).
    fn boundary() -> f32 {
        swim_enter_depth(SEA_GIANT_H) as f32
    }

    #[test]
    fn a_sea_giant_walks_the_lakebed_however_deep_the_water() {
        let boundary = boundary();
        // Just past the boundary, then far past it.
        for depth in [boundary + 0.01, boundary * 2.0, 100.0] {
            assert!(
                !creature_swim_state(false, Some(depth), SEA_GIANT_H, NO_FLAGS),
                "a unit with no swim flag must never enter swim (depth {depth})"
            );
        }
    }

    /// Any one of the three bits admits the unit on the same depth law.
    #[test]
    fn a_flagged_unit_still_enters_on_the_same_depth_law() {
        let boundary = boundary();
        for flags in [
            USE_SWIM_ANIMATION,
            PLAYER_CONTROLLED,
            PET_IN_COMBAT,
            USE_SWIM_ANIMATION | PLAYER_CONTROLLED | PET_IN_COMBAT,
        ] {
            assert!(
                creature_swim_state(false, Some(boundary + 0.01), SEA_GIANT_H, flags),
                "flags {flags:#x} deep enough → swims"
            );
            assert!(
                !creature_swim_state(false, Some(boundary), SEA_GIANT_H, flags),
                "flags {flags:#x} at the boundary → not yet (the compare is STRICT)"
            );
        }
    }

    /// Leaving keeps the 1/36-yd band and is inclusive at its edge, where entering is strict.
    #[test]
    fn leaving_keeps_its_hysteresis_and_is_inclusive_where_entering_is_strict() {
        let stay = swim_exit_depth(SEA_GIANT_H);
        let flags = USE_SWIM_ANIMATION;
        assert!(
            creature_swim_state(true, Some(stay), SEA_GIANT_H, flags),
            "exactly at the lower edge it holds (the stay compare is inclusive)"
        );
        assert!(
            !creature_swim_state(true, Some(stay - 1e-4), SEA_GIANT_H, flags),
            "below the band it leaves"
        );
        assert!(
            !creature_swim_state(true, None, SEA_GIANT_H, flags),
            "no liquid at all leaves"
        );
    }

    /// The creature's start and stay read the line unrounded, as the player's do (`0x730d90`-
    /// `0x730db6`): at a human male's height, a depth of 0x3fbf6ba1 (1.49547207355) is under
    /// the stay line f32(1.52324992418 - 1/36) = 1.49547219276 and stops, which the line rounded
    /// first keeps; at h 2.0310004 the depth 0x3fc2f9de (1.52325034142) is past the line
    /// 1.52325028181 and starts. A NaN depth keeps a swimmer and starts nobody.
    #[test]
    fn a_creature_s_lines_are_unrounded_and_a_nan_depth_keeps_it() {
        let flags = USE_SWIM_ANIMATION;
        let at = |bits: u32| Some(f32::from_bits(bits));
        let human_male = 2.031;
        assert!(creature_swim_state(
            true,
            at(0x3fbf_6ba2),
            human_male,
            flags
        ));
        assert!(
            !creature_swim_state(true, at(0x3fbf_6ba1), human_male, flags),
            "stops"
        );
        let h = f32::from_bits(0x4001_fbe9);
        assert!(!creature_swim_state(false, at(0x3fc2_f9dd), h, flags));
        assert!(
            creature_swim_state(false, at(0x3fc2_f9de), h, flags),
            "starts"
        );
        assert!(
            creature_swim_state(true, Some(f32::NAN), human_male, flags),
            "NaN stays"
        );
        assert!(
            !creature_swim_state(false, Some(f32::NAN), human_male, flags),
            "NaN starts not"
        );
    }

    /// Losing the flag mid-water (a charm ending) stops the swim at any depth.
    #[test]
    fn losing_the_flag_mid_water_stops_the_swim_at_any_depth() {
        assert!(
            creature_swim_state(true, Some(100.0), SEA_GIANT_H, PLAYER_CONTROLLED),
            "charmed and deep: swimming"
        );
        assert!(
            !creature_swim_state(true, Some(100.0), SEA_GIANT_H, NO_FLAGS),
            "charm ends, still 100 yd down: the reference stops it anyway"
        );
    }

    /// Flags 0 before the descriptor block lands cannot enter; the real flags then can.
    #[test]
    fn an_unresolved_descriptor_cannot_enter_but_is_not_stuck() {
        assert!(!creature_swim_state(
            false,
            Some(100.0),
            SEA_GIANT_H,
            NO_FLAGS
        ));
        assert!(creature_swim_state(
            false,
            Some(100.0),
            SEA_GIANT_H,
            USE_SWIM_ANIMATION
        ));
    }
}

/// A Player walked by a ground spline across a hollow is grounded like a creature, and the bodies
/// that must not be; the trench floor is flat under the whole mid-path window.
#[cfg(test)]
mod server_moved_players {
    use std::time::{Duration, Instant};

    use benilla_assets::coords::wow_to_bevy;
    use benilla_protocol::EntityKind;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    use super::super::body::SwimOwed;
    use super::{ground_derived, CreatureSwimming, Spline};
    use crate::net::RemoteMotion;
    use crate::units::entities::CollisionHeight;
    use benilla_session::net::NetEntity;

    /// The rims the waypoints stand on.
    const RIM_Z: f32 = 10.0;

    /// The two waypoints, raw WoW, both on a rim: the chord is level at [`RIM_Z`].
    const RIM_A: [f32; 3] = [0.0, 9.0, RIM_Z];
    const RIM_B: [f32; 3] = [0.0, -9.0, RIM_Z];

    /// A dry world, and one `kind` body half-way between the two rims.
    fn dry(kind: EntityKind) -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
        ));
        benilla_world::world_point::init_world_point_resources(app.world_mut());
        let body = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind,
                    display_id: None,
                    scale: 1.0,
                },
                // Mid-chord: what the sampler writes half-way between the two rims.
                Transform::from_translation(wow_to_bevy([0.0, 0.0, RIM_Z])),
            ))
            .id();
        app.update();
        (app, body)
    }

    /// A plain ground walk, as `SMSG_MONSTER_MOVE` sends for a bot or a charged or feared player.
    fn walking(app: &mut App, e: Entity) {
        app.world_mut().entity_mut(e).insert(Spline {
            deck: None,
            arc: None,
            facing_fixed: false,
            fall_from: None,
            points: vec![RIM_A, RIM_B],
            start: Instant::now(),
            duration: Duration::from_secs(4),
            id: 77,
            grounded: true,
            catmull_rom: false,
            end_facing: benilla_protocol::MonsterMoveFacing::None,
            cycle: None,
            backward: false,
        });
    }

    fn relayed() -> RemoteMotion {
        RemoteMotion {
            wow_pos: [0.0, 0.0, RIM_Z],
            orientation: 0.0,
            flags: crate::units::creature_anim::move_flags::FORWARD,
            pitch: 0.0,
            speed: 7.0,
            base_speed: None,
            vertical_velocity: 0.0,
            air: None,
            jump_xy_vel: [0.0; 2],
            fall_start_z: None,
            fall: None,
            pending: std::collections::VecDeque::new(),
            relay: Default::default(),
            last_apply_ms: 0.0,
            last_apply_pos: [0.0; 3],
        }
    }

    /// The swim mark walks the derived population: a dry world unmarks a splined player but not a
    /// relayed one, whose flag is the wire's. PLAYER_CONTROLLED (bit 3) is on every player object.
    #[test]
    fn the_swim_mark_reaches_a_bot_and_not_a_relayed_player() {
        let (mut app, bot) = dry(EntityKind::Player);
        walking(&mut app, bot);
        app.world_mut().entity_mut(bot).insert(CreatureSwimming);

        let stream = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::from_translation(wow_to_bevy([0.0, 0.0, RIM_Z])),
                CreatureSwimming,
                relayed(),
            ))
            .id();

        app.world_mut()
            .run_system_once(super::mark_swimming_creatures)
            .expect("run the swim mark");

        assert!(
            app.world().get::<CreatureSwimming>(bot).is_none(),
            "a splined player is the mark's to derive — dry ground unmarks it"
        );
        assert!(
            app.world().get::<CreatureSwimming>(stream).is_some(),
            "a relayed player's swim state is the wire's; the mark must not touch it"
        );
        assert!(
            crate::player::may_swim(0x8),
            "PLAYER_CONTROLLED alone admits a player to the depth decision"
        );
    }

    /// A creature with the swim animation (`0x8000`) swims in every kind of liquid past the line
    /// over its feet, and leaves each where it is shallow.
    #[test]
    fn a_creature_swims_in_magma_and_slime_as_in_water() {
        use benilla_formats::LiquidKind::*;
        for kind in [Still, Ocean, Slime, Magma] {
            for (over_feet, swims) in [(3.0, true), (1.0, false)] {
                let (mut app, body) = dry(EntityKind::Unit);
                app.world_mut().entity_mut(body).insert((
                    benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                        &[(benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8000)],
                    )),
                    benilla_world::wmo_portal::UnitWmoRoom::default(),
                ));
                benilla_world::world_point::lay_liquid_for_tests(
                    app.world_mut(),
                    kind,
                    RIM_Z + over_feet,
                );
                app.world_mut()
                    .run_system_once(super::mark_swimming_creatures)
                    .expect("run the swim mark");
                assert_eq!(
                    app.world().get::<CreatureSwimming>(body).is_some(),
                    swims,
                    "{kind:?} {over_feet} yd over the feet"
                );
            }
        }
    }

    /// One run of the mark for a unit `h` tall that may swim, its feet at `z` under still water
    /// laid at `level`: through its movement block's path when it has one (`body`, the block's
    /// flags), else through the marker's own, `marked` or not. Says whether it swims after.
    fn decided_at(level: f32, z: f32, h: f32, body: Option<u32>, marked: bool) -> bool {
        let (mut app, unit) = dry(EntityKind::Unit);
        // A map with no tile answers every ask.
        app.insert_resource(benilla_world::terrain_stream::FacetMap::new(
            false,
            |_, _| false,
        ));
        let mut entity = app.world_mut().entity_mut(unit);
        entity.insert((
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                0x8000,
            )])),
            benilla_world::wmo_portal::UnitWmoRoom::default(),
            crate::net::UnitMoveModes::default(),
            CollisionHeight(h),
            Transform::from_translation(wow_to_bevy([0.0, 0.0, z])),
        ));
        if let Some(flags) = body {
            let mut b = crate::net::UnitBody::default();
            b.block.flags = flags;
            b.swim_owed = SwimOwed::Status;
            entity.insert(b);
        }
        if marked {
            entity.insert(CreatureSwimming);
        }
        benilla_world::world_point::lay_liquid_for_tests(
            app.world_mut(),
            benilla_formats::LiquidKind::Still,
            level,
        );
        app.world_mut()
            .run_system_once(super::mark_swimming_creatures)
            .expect("run the swim mark");
        app.world().get::<CreatureSwimming>(unit).is_some()
    }

    /// Both of the mark's paths, a unit with a movement block and one without, read the line
    /// unrounded (`0x730d90`-`0x730db6`), at the unit's own height. Water at 2 yd and the feet at
    /// `2 - depth` give each depth exactly. A swimmer 2.031 tall stays at 1.49547219276
    /// (0x3fbf6ba2), its stay line, and stops an ulp under it; one 2.0310004 tall starts at
    /// 1.52325034142 (0x3fc2f9de), past its line 1.52325028181, and not an ulp under.
    #[test]
    fn both_paths_of_the_mark_read_the_line_unrounded() {
        use benilla_movement::flags::SWIMMING;
        let at = |h: f32, depth: u32, body: Option<u32>, marked: bool| {
            let depth = f32::from_bits(depth);
            decided_at(2.0, 2.0 - depth, h, body, marked)
        };
        let (stays, starts) = (2.031, f32::from_bits(0x4001_fbe9));
        for (path, swimmer, walker) in [
            ("block", (Some(SWIMMING), false), (Some(0), false)),
            ("marker", (None, true), (None, false)),
        ] {
            let ((sb, sm), (wb, wm)) = (swimmer, walker);
            assert!(at(stays, 0x3fbf_6ba2, sb, sm), "{path}: at the stay line");
            assert!(
                !at(stays, 0x3fbf_6ba1, sb, sm),
                "{path}: under it, it stops"
            );
            assert!(
                at(starts, 0x3fc2_f9de, wb, wm),
                "{path}: past the line, it starts"
            );
            assert!(!at(starts, 0x3fc2_f9dd, wb, wm), "{path}: short of it");
        }
    }

    /// A creature that may swim, 3 yd under water, with its body's two flags words, and the mark.
    fn submerged(flags: u32, flags2: u16) -> (App, Entity, bevy::ecs::system::SystemId) {
        let (mut app, unit) = dry(EntityKind::Unit);
        let mut body = crate::net::UnitBody::default();
        body.block.flags = flags;
        body.block.flags2 = flags2;
        body.swim_owed = SwimOwed::Status;
        // A map with no tile answers every ask.
        app.insert_resource(benilla_world::terrain_stream::FacetMap::new(
            false,
            |_, _| false,
        ));
        app.world_mut().entity_mut(unit).insert((
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                0x8000,
            )])),
            benilla_world::wmo_portal::UnitWmoRoom::default(),
            crate::net::UnitMoveModes::default(),
            body,
        ));
        benilla_world::world_point::lay_liquid_for_tests(
            app.world_mut(),
            benilla_formats::LiquidKind::Still,
            RIM_Z + 3.0,
        );
        let mark = app
            .world_mut()
            .register_system(super::mark_swimming_creatures);
        (app, unit, mark)
    }

    /// Runs the mark, a listed unit moved by the update before it, and says whether the unit swims.
    fn swims_after(app: &mut App, unit: Entity, mark: bevy::ecs::system::SystemId) -> bool {
        if let Some(mut body) = app.world_mut().get_mut::<crate::net::UnitBody>(unit) {
            body.walked |= body.listed;
        }
        app.world_mut().run_system(mark).expect("run the swim mark");
        app.world().get::<CreatureSwimming>(unit).is_some()
    }

    /// Puts the unit's feet `up` yd over the rim.
    fn lift(app: &mut App, unit: Entity, up: f32) {
        app.world_mut()
            .get_mut::<Transform>(unit)
            .expect("the unit has a transform")
            .translation = wow_to_bevy([0.0, 0.0, RIM_Z + up]);
    }

    /// The second word's `0x4` leaves the swim bit as the server sent it, under water and out
    /// (`0x730d1f`).
    #[test]
    fn a_creature_with_the_second_word_s_0x4_keeps_the_swim_it_was_sent() {
        use benilla_movement::flags::SWIMMING;
        for (flags, swims) in [(0, false), (SWIMMING, true)] {
            let (mut app, unit, mark) = submerged(flags, 0x4);
            assert_eq!(swims_after(&mut app, unit, mark), swims, "under water");
            lift(&mut app, unit, 10.0);
            assert_eq!(swims_after(&mut app, unit, mark), swims, "over it");
        }
    }

    /// A rider doesn't swim however deep its deck is, and swims from the frame it leaves the deck,
    /// without a move of its own (`0x730d75`).
    #[test]
    fn a_creature_aboard_a_transport_does_not_swim() {
        let (mut app, unit, mark) = submerged(0, 0);
        assert!(swims_after(&mut app, unit, mark), "in the water");
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::game_world::transport::TransportRider {
                transport_guid: 9,
                local_pos: [0.0; 3],
                local_orientation: 0.0,
                seat: -1,
            });
        lift(&mut app, unit, 0.0);
        assert!(!swims_after(&mut app, unit, mark), "aboard");
        assert!(!swims_after(&mut app, unit, mark), "and it stays so");
        app.world_mut()
            .entity_mut(unit)
            .remove::<crate::game_world::transport::TransportRider>();
        assert!(swims_after(&mut app, unit, mark), "overboard");
    }

    /// A swimmer sent as flying too keeps swimming over the water (`0x730e83`), until its flight
    /// starts anew: a take-off clears the swim (`0x989890`). One sent as flying alone swims by its
    /// depth.
    #[test]
    fn a_flying_swimmer_swims_on_until_it_takes_off() {
        use benilla_movement::flags::{CAN_FLY, FLYING, SWIMMING};
        let (mut app, unit, mark) = submerged(CAN_FLY | FLYING | SWIMMING, 0);
        lift(&mut app, unit, 10.0);
        assert!(swims_after(&mut app, unit, mark), "held over the water");
        // The opcode's two writes, with the unit where it was.
        let mut entity = app.world_mut().entity_mut(unit);
        assert!(entity
            .get_mut::<crate::net::UnitBody>()
            .expect("the unit has a body")
            .block
            .start_flight());
        entity.insert(crate::net::UnitMoveModes(
            crate::units::creature_anim::move_flags::FLYING,
        ));
        assert!(!swims_after(&mut app, unit, mark), "in the air");

        let (mut app, unit, mark) = submerged(CAN_FLY | FLYING, 0);
        assert!(swims_after(&mut app, unit, mark), "a flyer under water");
        app.world_mut()
            .get_mut::<crate::net::UnitBody>(unit)
            .expect("the unit has a body")
            .listed = true;
        lift(&mut app, unit, 10.0);
        assert!(!swims_after(&mut app, unit, mark), "and out of it");
    }

    /// The walk's verdict is a queued event that re-picks the base (`0x6eff05`, `0x6efaaa` ->
    /// `0x73ed10`); one a still unit's movement brings runs at once with none (`0x6eb9a6`).
    #[test]
    fn a_walked_creature_s_swim_verdict_re_picks() {
        let due = |app: &App, unit| {
            let body = app.world().get::<crate::net::UnitBody>(unit);
            body.expect("the unit has a body").repick.due()
        };
        let (mut app, unit, mark) = submerged(0, 0);
        assert!(swims_after(&mut app, unit, mark));
        assert!(!due(&app, unit), "at once");
        app.world_mut()
            .get_mut::<crate::net::UnitBody>(unit)
            .expect("the unit has a body")
            .listed = true;
        assert!(swims_after(&mut app, unit, mark));
        assert!(!due(&app, unit), "unchanged");
        lift(&mut app, unit, 10.0);
        assert!(!swims_after(&mut app, unit, mark));
        assert!(due(&app, unit), "the walk's stop");

        let (mut app, unit, mark) = submerged(benilla_movement::flags::FORWARD, 0);
        assert!(swims_after(&mut app, unit, mark));
        assert!(due(&app, unit), "a mover's start");
    }

    /// The update's last move of a unit decides its swim too, though it took the unit off the movers
    /// list (`0x6f0b78` before `0x6f0bba`); a unit listed since and not yet moved is not decided.
    #[test]
    fn the_last_step_of_a_walk_is_decided_and_a_walk_not_begun_is_not() {
        let set = |app: &mut App, unit, listed, walked| {
            let mut body = app
                .world_mut()
                .get_mut::<crate::net::UnitBody>(unit)
                .expect("the unit has a body");
            (body.listed, body.walked) = (listed, walked);
        };
        let run = |app: &mut App, unit, mark| {
            app.world_mut().run_system(mark).expect("run the swim mark");
            app.world().get::<CreatureSwimming>(unit).is_some()
        };
        let (mut app, unit, mark) = submerged(0, 0);
        assert!(run(&mut app, unit, mark), "as it arrives");
        lift(&mut app, unit, 10.0);
        set(&mut app, unit, true, false);
        assert!(run(&mut app, unit, mark), "listed, not moved");
        set(&mut app, unit, false, true);
        assert!(!run(&mut app, unit, mark), "its last step ashore");
        assert!(!block(&app, unit).walked, "decided once");
    }

    /// The unit's feet `depth` yd under the test water's surface (3 yd over the rim).
    fn at_depth(app: &mut App, unit: Entity, depth: f32) {
        lift(app, unit, 3.0 - depth);
    }

    fn block(app: &App, unit: Entity) -> crate::net::UnitBody {
        app.world()
            .get::<crate::net::UnitBody>(unit)
            .expect("the unit has a body")
            .clone()
    }

    /// A still unit the server sent swimming, put in shallower than its stay line
    /// (`0.75·h − 1/36`), stops swimming and falls from rest, listed, with the granted swim gone
    /// (`0x730ead` -> `0x721290` -> `0x98bff0`); deep enough to swim, the next decision starts
    /// its swim and ends the fall (`0x730de8` -> `0x721210` -> `0x989660`). One put in at or
    /// under its stay line keeps swimming where it is.
    #[test]
    fn a_still_swimmer_put_in_too_shallow_sinks_to_its_swim_line() {
        use crate::units::creature_anim::move_flags as mvf;
        use benilla_movement::flags::{FALLING, SWIMMING};
        let line = crate::player::swim_enter_depth(crate::player::DEFAULT_COLLISION_HEIGHT) as f32;
        let stay = crate::player::swim_exit_depth(crate::player::DEFAULT_COLLISION_HEIGHT);

        let (mut app, unit, mark) = submerged(SWIMMING, 0);
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::UnitMoveModes(mvf::SWIMMING));
        at_depth(&mut app, unit, stay - 0.01);
        assert!(!swims_after(&mut app, unit, mark), "too shallow");
        let b = block(&app, unit);
        assert_eq!(b.block.flags & (SWIMMING | FALLING), FALLING, "it falls");
        assert!(b.listed, "on the movers list");
        assert_eq!(b.block.fall_velocity, 0.0, "from rest");
        let granted = app.world().get::<crate::net::UnitMoveModes>(unit).unwrap();
        assert!(
            !granted.0.intersects(mvf::SWIMMING),
            "the word's swim is gone"
        );

        // The fall nears the line, then passes it.
        at_depth(&mut app, unit, line - 0.002);
        assert!(!swims_after(&mut app, unit, mark), "short of the line");
        at_depth(&mut app, unit, line + 0.01);
        assert!(swims_after(&mut app, unit, mark), "past it");
        let b = block(&app, unit);
        assert_eq!(
            b.block.flags & (SWIMMING | FALLING),
            SWIMMING,
            "the fall ends"
        );

        let (mut app, unit, mark) = submerged(SWIMMING, 0);
        at_depth(&mut app, unit, stay + 0.001);
        assert!(swims_after(&mut app, unit, mark), "within the band");
        let b = block(&app, unit);
        assert_eq!(
            b.block.flags & (SWIMMING | FALLING),
            SWIMMING,
            "it stays put"
        );
        assert!(!b.listed, "and still");
    }

    /// A new unit's create decision reads the default height (`0x73fd0b` before `0x73febf`), after
    /// the constructor's over no liquid stopped the swim it was sent still (`0x730e8f`): a tall
    /// swimmer over its own line swims again and, off the movers list (`0x6ebf70` -> `0x6eaf50`),
    /// goes on swimming where the server put it; a small one the default's line leaves stopped
    /// swims on in its own box a frame later. Its next status, and each frame that moves it, reads
    /// its own height.
    #[test]
    fn a_new_unit_is_decided_once_on_the_default_height() {
        use benilla_movement::flags::{FALLING, SWIMMING};
        let word = |app: &App, unit: Entity| block(app, unit).block.flags & (SWIMMING | FALLING);
        let new = |height: f32, depth: f32, owed: SwimOwed| {
            let (mut app, unit, mark) = submerged(SWIMMING, 0);
            at_depth(&mut app, unit, depth);
            let mut e = app.world_mut().entity_mut(unit);
            e.insert(CollisionHeight(height));
            e.get_mut::<crate::net::UnitBody>().unwrap().swim_owed = owed;
            (app, unit, mark)
        };
        // Tall, over its own line of 6 yd and under the default's.
        let (mut app, unit, mark) = new(8.0, 2.5, SwimOwed::Create { still: true });
        assert!(swims_after(&mut app, unit, mark), "the default's line");
        assert!(!block(&app, unit).listed, "off the list again");
        app.world_mut()
            .get_mut::<benilla_session::net::ObjectStore>(unit)
            .unwrap()
            .set_changed();
        lift(&mut app, unit, 0.5);
        assert!(swims_after(&mut app, unit, mark), "still, it is left be");
        assert_eq!(word(&app, unit), SWIMMING);
        // A later status of the same unit sinks it.
        let (mut app, unit, mark) = new(8.0, 2.5, SwimOwed::Status);
        assert!(!swims_after(&mut app, unit, mark), "its own line");
        assert_eq!(word(&app, unit), FALLING);
        // Small, under its own line of 0.375 yd and over the default's.
        let (mut app, unit, mark) = new(0.5, 1.0, SwimOwed::Create { still: true });
        assert!(!swims_after(&mut app, unit, mark), "the default's line");
        assert_eq!(word(&app, unit), FALLING);
        assert!(swims_after(&mut app, unit, mark), "its own, a frame on");
        assert_eq!(word(&app, unit), SWIMMING);
    }

    /// The dry decisions the mark handed to the splash in one run, emptied; a listed unit was moved
    /// by the update before it.
    fn dried(app: &mut App, mark: bevy::ecs::system::SystemId) -> Vec<crate::player::DryDecision> {
        let mut bodies = app.world_mut().query::<&mut crate::net::UnitBody>();
        for mut body in bodies.iter_mut(app.world_mut()) {
            body.walked |= body.listed;
        }
        app.world_mut().run_system(mark).expect("run the swim mark");
        std::mem::take(
            &mut app
                .world_mut()
                .resource_mut::<crate::player::DryDecisions>()
                .0,
        )
    }

    /// The splash line runs in the unit's swim decisions and in no other frame (`0x730ded`, in
    /// `0x730d10` alone): a create's on the constructor's height and without a sound
    /// (`0x73fd0b` before `0x73febf` and `0x73fef2`), a listed body's on its own height in each
    /// frame (`0x6f0bba`), none for a still body that is moved, and none for a decision that finds
    /// the body swimming (`0x730db9`).
    #[test]
    fn the_splash_line_runs_in_a_creature_s_decisions_alone() {
        use crate::player::{Decided, DryDecision, DEFAULT_COLLISION_HEIGHT};
        use benilla_movement::flags::SWIMMING;
        let near = |got: &[DryDecision], want: &[(f32, f32, bool)], case: &str| {
            assert_eq!(got.len(), want.len(), "{case}: {got:?}");
            for (g, &(depth, h, create)) in got.iter().zip(want) {
                assert!((g.depth - depth).abs() < 1e-4, "{case}: {got:?}");
                assert_eq!((g.h, g.create), (h, create), "{case}");
            }
        };
        let (mut app, unit, mark) = submerged(0, 0);
        app.init_resource::<crate::player::DryDecisions>();
        // 0.5 yd tall: its own splash line is at 0.2 yd, the constructor's at 0.81.
        app.world_mut()
            .entity_mut(unit)
            .insert(CollisionHeight(0.5));
        app.world_mut()
            .get_mut::<crate::net::UnitBody>(unit)
            .unwrap()
            .swim_owed = SwimOwed::Create { still: false };
        at_depth(&mut app, unit, 0.5);
        let got = dried(&mut app, mark);
        assert!(got.iter().all(|d| d.unit == Decided::Unit(unit)));
        near(&got, &[(0.5, DEFAULT_COLLISION_HEIGHT, true)], "the create");
        // Still and off the list, a move makes no decision.
        at_depth(&mut app, unit, 0.1);
        near(&dried(&mut app, mark), &[], "moved, unlisted");
        // Listed, each frame is decided, moved or not.
        app.world_mut()
            .get_mut::<crate::net::UnitBody>(unit)
            .unwrap()
            .listed = true;
        near(&dried(&mut app, mark), &[(0.1, 0.5, false)], "listed");
        near(
            &dried(&mut app, mark),
            &[(0.1, 0.5, false)],
            "listed, unmoved",
        );
        // A status's decision on a swimmer has no dry branch.
        {
            let mut e = app.world_mut().entity_mut(unit);
            let mut body = e.get_mut::<crate::net::UnitBody>().unwrap();
            body.block.flags |= SWIMMING;
            body.swim_owed = SwimOwed::Status;
        }
        near(&dried(&mut app, mark), &[], "swimming");
    }

    /// A player created still is decided twice: in the constructor on its height (`0x73fb44` ->
    /// `0x6eb9a6`, `0x6ebd75`), with no splash sound yet (`0x73f718` before `0x73fef2`) and at
    /// depth 0, since its map entity, which holds the liquid, is made after the constructor
    /// (`0x743760` -> `0x7438b0`; `0x77f1e8`); then by its init on its own height at the create's
    /// depth (`0x6e8397`), which may cross and sound. One created moving has only the init's.
    #[test]
    fn a_still_player_s_constructor_decision_is_silent() {
        use crate::player::DEFAULT_COLLISION_HEIGHT;
        for (still, want) in [
            (true, vec![(DEFAULT_COLLISION_HEIGHT, true), (0.5, false)]),
            (false, vec![(0.5, false)]),
        ] {
            let (mut app, unit, mark) = submerged(0, 0);
            app.init_resource::<crate::player::DryDecisions>();
            app.world_mut()
                .entity_mut(unit)
                .insert(CollisionHeight(0.5));
            app.world_mut()
                .get_mut::<crate::net::UnitBody>(unit)
                .unwrap()
                .swim_owed = SwimOwed::CreatePlayer { still };
            at_depth(&mut app, unit, 0.5);
            let got = dried(&mut app, mark);
            let seen: Vec<_> = got.iter().map(|d| (d.h, d.create)).collect();
            assert_eq!(seen, want, "still {still}: {got:?}");
            let depths: Vec<_> = got.iter().map(|d| d.depth).collect();
            let want_depths: &[f32] = if still { &[0.0, 0.5] } else { &[0.5] };
            assert!(
                depths.len() == want_depths.len()
                    && depths
                        .iter()
                        .zip(want_depths)
                        .all(|(a, b)| (a - b).abs() < 1e-4),
                "the constructor's reads no liquid: {got:?}"
            );
        }
    }

    /// A unit created still is decided in its constructor over no liquid (`0x73fb44` ->
    /// `0x6eb9a6`; no map entity yet, `0x77f1e8`): dry, at depth 0, which crosses nothing; swimming,
    /// it stops the swim at once (`0x730e8f` -> `0x721290` -> `0x6eb020`), so the create's decision
    /// (`0x73fd0b`, a player's init `0x6e8397`) finds it dry, runs the splash line at the real
    /// depth and may start the swim again. One created moving has the create's decision alone.
    #[test]
    fn a_still_create_s_constructor_decision_reads_no_liquid() {
        use crate::player::DEFAULT_COLLISION_HEIGHT as CTOR;
        use benilla_movement::flags::{FALLING, SWIMMING};
        // (sent swimming, owed, own height, depth) -> (depth, height, silent) handed on, swims after.
        type Case = (u32, SwimOwed, f32, f32, &'static [(f32, f32, bool)], bool);
        let cases: [Case; 8] = [
            // Dry and still: the constructor's at depth 0, then the create's, both silent.
            (
                0,
                SwimOwed::Create { still: true },
                0.5,
                0.5,
                &[(0.0, CTOR, true), (0.5, CTOR, true)],
                false,
            ),
            (
                0,
                SwimOwed::Create { still: false },
                0.5,
                0.5,
                &[(0.5, CTOR, true)],
                false,
            ),
            // Sent swimming, 1 yd deep: stopped, then dry on the default's line (0.81 under 1.0),
            // too shallow for its start (1.52).
            (
                SWIMMING,
                SwimOwed::Create { still: true },
                0.5,
                1.0,
                &[(1.0, CTOR, true)],
                false,
            ),
            (
                SWIMMING,
                SwimOwed::Create { still: false },
                0.5,
                1.0,
                &[],
                false,
            ),
            // Sent swimming, 2.5 yd deep: stopped, then started again.
            (
                SWIMMING,
                SwimOwed::Create { still: true },
                8.0,
                2.5,
                &[(2.5, CTOR, true)],
                true,
            ),
            (
                SWIMMING,
                SwimOwed::Create { still: false },
                8.0,
                2.5,
                &[],
                true,
            ),
            // A player: its init's on its own height sounds.
            (
                SWIMMING,
                SwimOwed::CreatePlayer { still: true },
                2.0,
                2.5,
                &[(2.5, 2.0, false)],
                true,
            ),
            (
                SWIMMING,
                SwimOwed::CreatePlayer { still: false },
                2.0,
                2.5,
                &[],
                true,
            ),
        ];
        for (flags, owed, own, depth, want, swims) in cases {
            let case = format!("{owed:?} flags {flags:#x} own {own} depth {depth}");
            let (mut app, unit, mark) = submerged(flags, 0);
            app.init_resource::<crate::player::DryDecisions>();
            at_depth(&mut app, unit, depth);
            let mut e = app.world_mut().entity_mut(unit);
            e.insert(CollisionHeight(own));
            e.get_mut::<crate::net::UnitBody>().unwrap().swim_owed = owed;
            let got = dried(&mut app, mark);
            let seen: Vec<_> = got.iter().map(|d| (d.depth, d.h, d.create)).collect();
            assert_eq!(seen.len(), want.len(), "{case}: {got:?}");
            for (g, w) in seen.iter().zip(want) {
                assert!((g.0 - w.0).abs() < 1e-4, "{case}: {got:?}");
                assert_eq!((g.1, g.2), (w.1, w.2), "{case}: {got:?}");
            }
            let b = block(&app, unit);
            let word = b.block.flags & (SWIMMING | FALLING);
            assert_eq!(word & SWIMMING != 0, swims, "{case}");
            if swims {
                assert_eq!(word, SWIMMING, "{case}: the start ends the fall");
            }
            if flags == SWIMMING && !swims {
                assert_eq!(word, FALLING, "{case}: the stop's fall");
            }
            if swims {
                assert!(!b.listed, "{case}: a start at once unlists");
            }
        }
    }

    /// A rider may not swim (`0x730d75`), but the walk still decides one it moves, and its dry
    /// branch runs the splash line (`0x730ded`) whatever the start test refused: on its own height,
    /// only while it is listed.
    #[test]
    fn a_listed_rider_s_decision_runs_the_splash_line() {
        let (mut app, unit, mark) = submerged(0, 0);
        app.init_resource::<crate::player::DryDecisions>();
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::game_world::transport::TransportRider {
                transport_guid: 9,
                local_pos: [0.0; 3],
                local_orientation: 0.0,
                seat: -1,
            });
        at_depth(&mut app, unit, 1.0);
        assert!(dried(&mut app, mark).is_empty(), "a still rider");
        app.world_mut()
            .get_mut::<crate::net::UnitBody>(unit)
            .unwrap()
            .listed = true;
        let got = dried(&mut app, mark);
        assert_eq!(got.len(), 1, "a moving rider: {got:?}");
        assert!(
            (got[0].depth - 1.0).abs() < 1e-4 && !got[0].create,
            "{got:?}"
        );
        assert!(
            app.world().get::<CreatureSwimming>(unit).is_none(),
            "and it does not swim"
        );
    }

    /// While the tile under it is still being read, a unit's decision waits: with no liquid there
    /// yet it would stop its swim.
    #[test]
    fn a_swimmer_waits_for_the_ground_to_load() {
        use benilla_movement::flags::SWIMMING;
        use benilla_world::terrain_stream::FacetMap;
        let (mut app, unit, mark) = submerged(SWIMMING, 0);
        app.insert_resource(FacetMap::new(false, |_, _| true));
        at_depth(&mut app, unit, 1.0);
        assert!(!swims_after(&mut app, unit, mark), "no mark yet");
        assert_ne!(block(&app, unit).block.flags & SWIMMING, 0, "unmoved");
        app.insert_resource(FacetMap::new(false, |_, _| false));
        assert!(!swims_after(&mut app, unit, mark), "decided");
        assert_eq!(block(&app, unit).block.flags & SWIMMING, 0, "it sinks");
    }

    /// A body waits for its descriptors before its block moves on a verdict: with no
    /// `UNIT_FIELD_FLAGS` yet it would read as barred from swimming and fall.
    #[test]
    fn a_swimmer_without_descriptors_keeps_its_swim_until_they_land() {
        use benilla_movement::flags::SWIMMING;
        let (mut app, unit, mark) = submerged(SWIMMING, 0);
        app.world_mut()
            .entity_mut(unit)
            .remove::<benilla_session::net::ObjectStore>();
        assert!(!swims_after(&mut app, unit, mark), "no mark yet");
        assert_ne!(
            block(&app, unit).block.flags & SWIMMING,
            0,
            "the block swims on"
        );
    }

    /// The decision runs for a unit out of view too (`0x6f0bba` has no view test): a parked rig
    /// skips it only for a unit with no body.
    #[test]
    fn a_unit_out_of_view_stops_and_starts_its_swim() {
        use benilla_movement::flags::{FALLING, SWIMMING};
        use benilla_world::rig_anim::AnimParked;
        let (mut app, unit, mark) = submerged(SWIMMING, 0);
        app.world_mut().entity_mut(unit).insert(AnimParked);
        at_depth(&mut app, unit, 1.0);
        assert!(!swims_after(&mut app, unit, mark), "too shallow");
        let b = block(&app, unit);
        assert_eq!(b.block.flags & (SWIMMING | FALLING), FALLING, "it sinks");
        assert!(b.listed);
        at_depth(&mut app, unit, 1.6);
        assert!(swims_after(&mut app, unit, mark), "past its line");
        let b = block(&app, unit);
        assert_eq!(
            b.block.flags & (SWIMMING | FALLING),
            SWIMMING,
            "the fall ends"
        );

        app.world_mut()
            .entity_mut(unit)
            .remove::<(crate::net::UnitBody, CreatureSwimming)>();
        assert!(!swims_after(&mut app, unit, mark), "no body, no clips");
        app.world_mut().entity_mut(unit).remove::<AnimParked>();
        assert!(swims_after(&mut app, unit, mark), "it wakes to its swim");
    }

    /// A body still rising from a take-off doesn't start to swim however deep it is, and does
    /// once past its apex (`0x986ea0` at `0x730dd5`).
    #[test]
    fn a_rising_body_starts_to_swim_past_its_apex() {
        use benilla_movement::flags::{FALLING, SWIMMING};
        let (mut app, unit, mark) = submerged(0, 0);
        {
            let mut entity = app.world_mut().entity_mut(unit);
            let mut body = entity.get_mut::<crate::net::UnitBody>().unwrap();
            assert!(body.block.start_falling(-7.0), "a jump");
            body.block.fall_time_ms = 300;
            body.listed = true;
        }
        assert!(!swims_after(&mut app, unit, mark), "rising");
        app.world_mut()
            .get_mut::<crate::net::UnitBody>(unit)
            .unwrap()
            .block
            .fall_time_ms = 400;
        lift(&mut app, unit, 0.0);
        assert!(swims_after(&mut app, unit, mark), "past the apex");
        let b = block(&app, unit);
        assert_eq!(b.block.flags & (SWIMMING | FALLING), SWIMMING);
    }

    /// A GameObject is stamped on its first visit, so the mark's gate stops walking it each frame.
    #[test]
    fn a_gameobject_leaves_the_swim_mark_after_one_visit() {
        let (mut app, go) = dry(EntityKind::GameObject);
        app.world_mut()
            .run_system_once(super::mark_swimming_creatures)
            .expect("run the swim mark");
        assert!(app
            .world()
            .get::<benilla_session::net::motion::spline::SwimStamp>(go)
            .is_some_and(|s| s.0));
    }

    /// A stamp holds while the entity and the world's liquids stay put and through a move of the
    /// entity itself; a surface that comes drops it, and the next visit stamps it again.
    #[test]
    fn a_stamp_holds_until_a_liquid_comes() {
        let (mut app, go) = dry(EntityKind::GameObject);
        let mark = app
            .world_mut()
            .register_system(super::mark_swimming_creatures);
        let stamped = |app: &App| {
            app.world()
                .get::<benilla_session::net::motion::spline::SwimStamp>(go)
                .is_some_and(|s| s.0)
        };
        let run = |app: &mut App| app.world_mut().run_system(mark).expect("run the swim mark");
        run(&mut app);
        assert!(stamped(&app), "the first visit stamps");
        run(&mut app);
        assert!(stamped(&app), "nothing moved: the stamp holds");
        app.world_mut()
            .get_mut::<Transform>(go)
            .expect("the body has a transform")
            .translation
            .x += 1.0;
        run(&mut app);
        assert!(
            stamped(&app),
            "a kind the mark never admits keeps its stamp when it moves"
        );
        benilla_world::world_point::lay_liquid_for_tests(
            app.world_mut(),
            benilla_formats::LiquidKind::Still,
            RIM_Z,
        );
        run(&mut app);
        assert!(
            !stamped(&app),
            "another surface: every stamp held before this run drops"
        );
        run(&mut app);
        assert!(stamped(&app), "and the next visit stamps again");
    }

    /// The subject rule as a table, with a GameObject and the ways a Player leaves the set.
    #[test]
    fn the_subject_rule() {
        let unit = |splined, memo, embodied, relayed| {
            ground_derived(EntityKind::Unit, splined, memo, embodied, relayed)
        };
        let player = |splined, memo, embodied, relayed| {
            ground_derived(EntityKind::Player, splined, memo, embodied, relayed)
        };
        // A creature is ours walking or idle.
        assert!(unit(true, true, false, false));
        assert!(unit(false, false, false, false));
        // A possessed creature is the controller's.
        assert!(!unit(true, true, true, false));
        assert!(!unit(false, false, true, false));

        assert!(player(true, false, false, false), "a bot's first path");
        assert!(
            player(false, true, false, false),
            "and every frame after it"
        );
        assert!(
            !player(false, false, false, false),
            "before anything moves it"
        );
        assert!(!player(true, true, true, false), "the body we steer");
        assert!(!player(true, true, false, true), "under the relay stream");

        for kind in [EntityKind::GameObject, EntityKind::Corpse] {
            assert!(
                !ground_derived(kind, true, true, false, false),
                "{kind:?} sits at the Z it was authored at"
            );
        }
    }
}
