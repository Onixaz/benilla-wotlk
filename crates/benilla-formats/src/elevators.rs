//! `TransportAnimation.dbc` and `TransportRotation.dbc`, the keyframe paths and orientation keys
//! of type-11 transports (elevators and trams), and the reference's cycle evaluators over them, in
//! WoW coordinates. The server sends one anchor, the create block's `UPDATE_FLAG_TRANSPORT` clock
//! (time since creation, modulo the period), and the client animates the car: bracket the
//! keyframes around `(anchor + elapsed) % period`, lerp their offsets, turn them by
//! `GAMEOBJECT_PARENTROTATION` and add the spawn position (`0x70daa0`); with two or more
//! orientation keys, slerp them and turn the result by the same parent rotation (`0x70dc10`).
//! `TransportID` and `GameObjectsID` are the `gameobject_template` entry; `SequenceID` is the car's
//! animation over each span ([`elevator_sequence`]).
//!
//! A car with a non-zero `GAMEOBJECT_LEVEL` does not loop: the level is a stop on its path and its
//! GO state picks which side of the stop it runs ([`LiftStops`]).

use std::collections::HashMap;

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{f32_at, parse, u32_at};
use crate::Chain;

const TRANSPORT_ANIMATION: &str = "DBFilesClient\\TransportAnimation.dbc";
const TRANSPORT_ROTATION: &str = "DBFilesClient\\TransportRotation.dbc";

/// One `TransportAnimation.dbc` row, a keyframe on a type-11 transport's local path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ElevatorKeyframe {
    /// Cumulative cycle time in ms; the last frame's is the period.
    pub time_ms: u32,
    /// Offset from the spawn point in WoW axes, before the spawn rotation.
    pub pos: [f32; 3],
    /// `SequenceID`: the animation the car's model plays from this keyframe to the next.
    pub sequence: u16,
}

/// `TransportAnimation.dbc` grouped by `TransportID`, each path's frames sorted by `TimeIndex`.
pub struct ElevatorPaths {
    by_entry: HashMap<u32, Vec<ElevatorKeyframe>>,
}

impl ElevatorPaths {
    /// A template entry's keyframes in time order: at least two, the first at `time_ms == 0`.
    pub fn entry(&self, template_entry: u32) -> Option<&[ElevatorKeyframe]> {
        self.by_entry.get(&template_entry).map(Vec::as_slice)
    }

    /// Every car's path, in no order.
    pub fn paths(&self) -> impl Iterator<Item = &[ElevatorKeyframe]> {
        self.by_entry.values().map(Vec::as_slice)
    }

    /// The number of transport entries with a path.
    pub fn len(&self) -> usize {
        self.by_entry.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_entry.is_empty()
    }
}

pub(crate) fn transport_animation_schema() -> Schema {
    let mut s = Schema::new("TransportAnimation");
    for name in ["ID", "TransportID", "TimeIndex"] {
        s.add_field(SchemaField::new(name, FieldType::UInt32));
    }
    for name in ["PosX", "PosY", "PosZ"] {
        s.add_field(SchemaField::new(name, FieldType::Float32));
    }
    s.add_field(SchemaField::new("SequenceID", FieldType::UInt32));
    s
}

/// Read `TransportAnimation.dbc` off the patch chain, silently dropping, as the reference does, a
/// path that cannot drive a cycle (under 2 frames, a zero period, a first frame past 0); its GO
/// stays at its spawn point.
pub fn load_elevator_paths(chain: &mut Chain) -> Result<ElevatorPaths> {
    let bytes = chain
        .read_file(TRANSPORT_ANIMATION)
        .context("reading TransportAnimation.dbc")?;
    let rs = parse(&bytes, transport_animation_schema(), "TransportAnimation")?;
    let mut by_entry: HashMap<u32, Vec<ElevatorKeyframe>> = HashMap::new();
    for r in rs.records() {
        let Some(entry) = u32_at(r, 1) else { continue };
        let Some(time_ms) = u32_at(r, 2) else {
            continue;
        };
        let (Some(x), Some(y), Some(z)) = (f32_at(r, 3), f32_at(r, 4), f32_at(r, 5)) else {
            continue;
        };
        by_entry.entry(entry).or_default().push(ElevatorKeyframe {
            time_ms,
            pos: [x, y, z],
            sequence: u32_at(r, 6).unwrap_or(0) as u16,
        });
    }
    for frames in by_entry.values_mut() {
        frames.sort_by_key(|f| f.time_ms);
    }
    by_entry.retain(|_, f| f.len() >= 2 && f[0].time_ms == 0 && f[f.len() - 1].time_ms > 0);
    Ok(ElevatorPaths { by_entry })
}

/// The sequence a car plays at `cycle_ms` (`0x70daa0`): the `SequenceID` of the keyframe its span
/// starts at; `None` for a path of one keyframe or none, which the reference leaves unposed.
pub fn elevator_sequence(frames: &[ElevatorKeyframe], cycle_ms: u32) -> Option<u16> {
    if frames.len() < 2 {
        return None;
    }
    let span = frames[..frames.len() - 1]
        .iter()
        .rposition(|f| f.time_ms <= cycle_ms)
        .unwrap_or(0);
    Some(frames[span].sequence)
}

/// The cycle period in ms, the last keyframe's time.
pub fn elevator_period_ms(frames: &[ElevatorKeyframe]) -> u32 {
    frames.last().map_or(1, |f| f.time_ms).max(1)
}

/// The reference's type-11 evaluator: the car's world position at `cycle_ms`, from the spawn
/// position and its `GAMEOBJECT_PARENTROTATION` quaternion `(x, y, z, w)`, and whether the
/// bracketing span moves. The offset turns by `R(parent)`, the 3×3 the reference builds from the
/// parent rotation (`0x70daa0`), never by the object's own rotation, which only orients the model.
pub fn elevator_sample(
    frames: &[ElevatorKeyframe],
    spawn_pos: [f32; 3],
    parent_rotation: [f32; 4],
    cycle_ms: u32,
) -> ([f32; 3], bool) {
    debug_assert!(frames.len() >= 2 && frames[0].time_ms == 0);
    let period = elevator_period_ms(frames);
    let target = cycle_ms % period;

    // The reference's bracket, found by search rather than its ring cursor.
    let hi = frames.partition_point(|f| f.time_ms <= target);
    let (prev, next) = (frames[hi - 1], frames[hi.min(frames.len() - 1)]);

    let local = if prev.pos == next.pos || next.time_ms == prev.time_ms {
        prev.pos
    } else {
        let frac = (target - prev.time_ms) as f32 / (next.time_ms - prev.time_ms) as f32;
        [
            prev.pos[0] + (next.pos[0] - prev.pos[0]) * frac,
            prev.pos[1] + (next.pos[1] - prev.pos[1]) * frac,
            prev.pos[2] + (next.pos[2] - prev.pos[2]) * frac,
        ]
    };

    let rotated = rotate_by_quat(local, parent_rotation);
    (
        [
            spawn_pos[0] + rotated[0],
            spawn_pos[1] + rotated[1],
            spawn_pos[2] + rotated[2],
        ],
        prev.pos != next.pos,
    )
}

/// The clock of a stoppable type-11 transport, one whose `GAMEOBJECT_LEVEL` is non-zero (the Ring
/// of Valor's elevators). The level is a stop time on the keyframe path, splitting it into two
/// legs, and the GO state picks the leg: state 0 runs `0 → stop` and holds at the stop, any other
/// state runs `stop → end` and holds at 0, the start the path's last keyframe returns to
/// (`0x710640`). A state change that lands before 95% of the running leg turns the car round
/// where it is (`0x710820`).
///
/// Times are the transport's clock, the create block's anchor plus the ms since, and wrap as the
/// reference's unsigned ms do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiftStops {
    /// `GAMEOBJECT_LEVEL`, the stop's time on the path.
    stop_ms: u32,
    /// The last keyframe's time.
    end_ms: u32,
    /// The state whose leg the car is on (`[+0x38]`); it trails the wire state through a turn.
    leg: u32,
    /// When the leg, or the turn back along it, began (`[+0x5c]`).
    since: u32,
    /// Path time the leg had covered when the car turned round, 0 off a turn (`[+0x60]`).
    covered_ms: u32,
}

/// The share of a leg past which a state change starts the other leg from its head instead of
/// turning the car round (`0x710868`).
const LEG_DONE: f32 = 0.95;

/// One step of `GAMEOBJECT_DYNAMIC`'s high half, 1/65535 of a leg (`0x710615`).
const PROGRESS_UNIT: f32 = 1.525_902_2e-5;

impl LiftStops {
    /// A car as it streams in (`0x711f20`): on its state's leg, `progress` of 65535 of the way
    /// through it (`GAMEOBJECT_DYNAMIC`'s high half, `0x7105d0`), so `0xffff` is a car at rest.
    pub fn new(stop_ms: u32, end_ms: u32, state: u32, progress: u16, now: u32) -> Self {
        let mut stops = Self {
            stop_ms,
            end_ms,
            leg: state,
            since: now,
            covered_ms: 0,
        };
        let run = f64::from(progress) * f64::from(PROGRESS_UNIT) * f64::from(stops.leg_ms(state));
        stops.since = now.wrapping_sub((run as f32).round_ties_even() as i32 as u32);
        stops
    }

    /// `GAMEOBJECT_LEVEL` as it reads now; the reference reads the field on every call.
    pub fn set_stop_ms(&mut self, stop_ms: u32) {
        self.stop_ms = stop_ms;
    }

    /// How long a state's leg runs (`0x710570`).
    fn leg_ms(&self, state: u32) -> u32 {
        if state == 0 {
            self.stop_ms
        } else {
            self.end_ms.wrapping_sub(self.stop_ms)
        }
    }

    /// The path time at `now` under the wire `state` (`0x710640`): forward along the leg while
    /// the state is the leg's, back toward the leg's head while it is not.
    pub fn sequence_ms(&self, state: u32, now: u32) -> u32 {
        let elapsed = now.wrapping_sub(self.since);
        let run = if state == self.leg {
            elapsed.wrapping_add(self.covered_ms)
        } else {
            self.covered_ms.saturating_sub(elapsed)
        };
        if self.leg == 0 {
            return run.min(self.stop_ms);
        }
        let at = run.wrapping_add(self.stop_ms);
        if at >= self.end_ms {
            0
        } else {
            at
        }
    }

    /// [`Self::sequence_ms`] for the frame's pose, ending a turn that has run out (`0x7106d0`):
    /// the car is then at rest on the wire state's leg (`0x70da40`). The path time is the same
    /// either way.
    ///
    /// The reference ends a turn at path time 0, or at the stop on the near leg under its own
    /// state. A car turned back to the stop from the far leg therefore stays on that leg with a
    /// stale start, and its next change to the far state jumps it along the path. Ours ends that
    /// turn as well, so the next change runs the far leg from its head (docs/DEVIATIONS.md, "Bugs
    /// in 12340").
    pub fn settle(&mut self, state: u32, now: u32) -> u32 {
        let at = self.sequence_ms(state, now);
        if self.covered_ms == 0 {
            return at;
        }
        let ran_out = if self.leg == 0 {
            if state == 0 {
                at == self.stop_ms
            } else {
                at == 0
            }
        } else {
            at == 0 || (state == 0 && at == self.stop_ms)
        };
        if !ran_out {
            return at;
        }
        self.leg = state;
        self.covered_ms = 0;
        if state == 0 {
            self.since = now.wrapping_sub(self.stop_ms);
            self.stop_ms
        } else {
            self.since = now.wrapping_add(self.stop_ms).wrapping_sub(self.end_ms);
            0
        }
    }

    /// The share of its leg the car has run, read as `state` (`0x710780`).
    fn progress(&self, state: u32, now: u32) -> f64 {
        let mut at = self.sequence_ms(state, now);
        let span = self.leg_ms(self.leg);
        if self.leg != 0 {
            if at == 0 {
                at = self.end_ms;
            }
            at = at.wrapping_sub(self.stop_ms);
        }
        let ran = if state == self.leg {
            at
        } else {
            span.wrapping_sub(at)
        };
        f64::from(ran) / f64::from(span)
    }

    /// The GO state moved from `old` to `new` (`0x710820`). A leg all but run hands over to the
    /// new state's leg from its head; a car caught mid-leg keeps its leg and turns back along it,
    /// from where it is.
    pub fn state_changed(&mut self, old: u32, new: u32, now: u32) {
        if self.leg == new {
            return;
        }
        let progress = self.progress(old, now);
        self.since = now;
        if progress < f64::from(LEG_DONE) {
            let covered = (f64::from(self.leg_ms(old)) * progress) as f32 - 0.5;
            self.covered_ms = covered.round_ties_even() as i32 as u32;
        } else {
            self.leg = new;
            self.covered_ms = 0;
        }
    }

    /// Whether the car is between its rests at path time `at`, for the dock and depart log.
    pub fn moving(&self, at: u32) -> bool {
        at != 0 && at != self.stop_ms
    }
}

/// One `TransportRotation.dbc` row, an orientation key on a type-11 transport's cycle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RotationKey {
    /// Cycle time in ms the key holds from.
    pub time_ms: u32,
    /// Orientation `(x, y, z, w)` before the parent rotation.
    pub rotation: [f32; 4],
}

/// `TransportRotation.dbc` grouped by `GameObjectsID`, each entry's keys in file order.
pub struct RotationPaths {
    by_entry: HashMap<u32, Vec<RotationKey>>,
}

impl RotationPaths {
    /// A template entry's orientation keys, in file order.
    pub fn entry(&self, template_entry: u32) -> Option<&[RotationKey]> {
        self.by_entry.get(&template_entry).map(Vec::as_slice)
    }

    /// The number of transport entries with orientation keys.
    pub fn len(&self) -> usize {
        self.by_entry.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_entry.is_empty()
    }
}

pub(crate) fn transport_rotation_schema() -> Schema {
    let mut s = Schema::new("TransportRotation");
    for name in ["ID", "GameObjectsID", "TimeIndex"] {
        s.add_field(SchemaField::new(name, FieldType::UInt32));
    }
    for name in ["RotX", "RotY", "RotZ", "RotW"] {
        s.add_field(SchemaField::new(name, FieldType::Float32));
    }
    s
}

/// Read `TransportRotation.dbc` off the patch chain. The reference binary-searches the
/// `GameObjectsID`-sorted table for an entry's first row and takes the rows after it while the id
/// holds (`0x70c930`, `0x713820`), so an entry's keys are its first contiguous run, in file order.
pub fn load_rotation_paths(chain: &mut Chain) -> Result<RotationPaths> {
    let bytes = chain
        .read_file(TRANSPORT_ROTATION)
        .context("reading TransportRotation.dbc")?;
    let rs = parse(&bytes, transport_rotation_schema(), "TransportRotation")?;
    let mut by_entry: HashMap<u32, Vec<RotationKey>> = HashMap::new();
    let mut run: Option<u32> = None;
    for r in rs.records() {
        let (Some(entry), Some(time_ms)) = (u32_at(r, 1), u32_at(r, 2)) else {
            continue;
        };
        let (Some(x), Some(y), Some(z), Some(w)) =
            (f32_at(r, 3), f32_at(r, 4), f32_at(r, 5), f32_at(r, 6))
        else {
            continue;
        };
        // A second run of an entry already read is past the reference's reach.
        if run != Some(entry) && by_entry.contains_key(&entry) {
            continue;
        }
        run = Some(entry);
        by_entry.entry(entry).or_default().push(RotationKey {
            time_ms,
            rotation: [x, y, z, w],
        });
    }
    Ok(RotationPaths { by_entry })
}

/// The reference's type-11 orientation at `cycle_ms` (`0x70dc10`): the key whose span holds the
/// time, slerped toward the next (ring order) and turned by `parent_rotation`, as `slerp · parent`.
/// A span ends at the next key's time, or at `cycle_end_ms` (the last keyframe's time) when that
/// key's time is 0; its fraction is taken against the next key's time even then, as an unsigned
/// difference, so the wrapping span divides by nearly 2^32 and holds the last key. `None` under
/// two keys, where the
/// car keeps its own rotation; also `None` when no span holds the time, where the reference's
/// walk never ends.
pub fn elevator_rotation(
    keys: &[RotationKey],
    cycle_end_ms: u32,
    parent_rotation: [f32; 4],
    cycle_ms: u32,
) -> Option<[f32; 4]> {
    let n = keys.len();
    if n <= 1 {
        return None;
    }
    // The reference walks a ring cursor; the spans are disjoint, so a search finds the same one.
    let (current, following) = (0..n)
        .map(|i| (keys[i], keys[(i + 1) % n]))
        .find(|(c, f)| {
            let end = if f.time_ms == 0 {
                cycle_end_ms
            } else {
                f.time_ms
            };
            cycle_ms >= c.time_ms && cycle_ms < end
        })?;
    // An unsigned difference, as the reference converts it: the wrapping span's is near 2^32.
    let span = following.time_ms.wrapping_sub(current.time_ms) as f32;
    // Two keys at one time divide by zero in the reference; hold the first.
    let t = if span == 0.0 {
        0.0
    } else {
        (cycle_ms - current.time_ms) as f32 / span
    };
    let turned = slerp(t, current.rotation, following.rotation);
    Some(quat_mul(turned, parent_rotation))
}

/// The reference's slerp (`0x982460`): the shorter arc, `a` itself when the two are within
/// `sin < 2^-21` of each other, and no clamp on `t`.
fn slerp(t: f32, a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let mut cosine = a[2] * b[2] + a[1] * b[1] + a[0] * b[0] + b[3] * a[3];
    let mut sign = 1.0;
    if cosine < 0.0 {
        sign = -1.0;
        cosine = -cosine;
    }
    let sine = (1.0 - cosine * cosine).abs().sqrt();
    if sine.abs() < 0.000_000_476_837_16 {
        return a;
    }
    let angle = sine.atan2(cosine);
    let scale = 1.0 / sine;
    let wa = ((1.0 - t) * angle).sin() * scale;
    let wb = scale * (t * angle).sin() * sign;
    [
        b[0] * wb + a[0] * wa,
        wb * b[1] + a[1] * wa,
        a[2] * wa + wb * b[2],
        wb * b[3] + wa * a[3],
    ]
}

/// The Hamilton product `l · r` of two `(x, y, z, w)` quaternions (`0x4f4320`).
fn quat_mul(l: [f32; 4], r: [f32; 4]) -> [f32; 4] {
    [
        l[3] * r[0] + r[2] * l[1] + r[3] * l[0] - l[2] * r[1],
        r[3] * l[1] + l[3] * r[1] + l[2] * r[0] - r[2] * l[0],
        r[2] * l[3] + r[3] * l[2] + l[0] * r[1] - r[0] * l[1],
        r[3] * l[3] - l[0] * r[0] - l[1] * r[1] - r[2] * l[2],
    ]
}

/// `R(q)·v` for a unit quaternion `(x, y, z, w)`.
fn rotate_by_quat(v: [f32; 3], q: [f32; 4]) -> [f32; 3] {
    let [x, y, z, w] = q;
    // t = 2·(q.xyz × v); v' = v + w·t + q.xyz × t
    let t = [
        2.0 * (y * v[2] - z * v[1]),
        2.0 * (z * v[0] - x * v[2]),
        2.0 * (x * v[1] - y * v[0]),
    ];
    [
        v[0] + w * t[0] + (y * t[2] - z * t[1]),
        v[1] + w * t[1] + (z * t[0] - x * t[2]),
        v[2] + w * t[2] + (x * t[1] - y * t[0]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames() -> Vec<ElevatorKeyframe> {
        vec![
            ElevatorKeyframe {
                time_ms: 0,
                pos: [0.0, 0.0, 0.0],
                sequence: 0,
            },
            ElevatorKeyframe {
                time_ms: 5000,
                pos: [0.0, 0.0, 0.0],
                sequence: 0,
            },
            ElevatorKeyframe {
                time_ms: 10000,
                pos: [0.0, 0.0, -10.0],
                sequence: 0,
            },
            ElevatorKeyframe {
                time_ms: 30000,
                pos: [0.0, 0.0, 0.0],
                sequence: 0,
            },
        ]
    }

    const IDENT: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

    #[test]
    fn a_car_plays_the_sequence_of_the_keyframe_its_span_starts_at() {
        let mut f = frames();
        for (k, seq) in f.iter_mut().zip([162, 163, 164, 0]) {
            k.sequence = seq;
        }
        assert_eq!(elevator_sequence(&f, 0), Some(162));
        assert_eq!(elevator_sequence(&f, 4999), Some(162));
        assert_eq!(elevator_sequence(&f, 5000), Some(163));
        // The last span starts at the third keyframe; the last keyframe's own id is never played.
        assert_eq!(elevator_sequence(&f, 29_999), Some(164));
        assert_eq!(elevator_sequence(&f[..1], 0), None);
    }

    /// Every install path's sequences are ids the car models author: Stand or the ship states.
    #[test]
    fn real_car_paths_name_their_sequences() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let paths = load_elevator_paths(&mut chain).expect("TransportAnimation");
        let sequenced = paths
            .by_entry
            .values()
            .filter(|f| f.iter().any(|k| k.sequence != 0))
            .count();
        assert!(sequenced > 0, "some car animates by its path");
    }

    #[test]
    fn dwell_then_lerp_then_wrap() {
        let f = frames();
        let base = [100.0, 200.0, 50.0];
        let (p, moving) = elevator_sample(&f, base, IDENT, 2500);
        assert_eq!(p, base);
        assert!(!moving);
        // 7500 is halfway through the 5000 to 10000 span: z offset -5.
        let (p, moving) = elevator_sample(&f, base, IDENT, 7500);
        assert_eq!(p, [100.0, 200.0, 45.0]);
        assert!(moving);
        let (p0, _) = elevator_sample(&f, base, IDENT, 0);
        let (pw, _) = elevator_sample(&f, base, IDENT, 30000);
        assert_eq!(p0, pw);
        let (p, moving) = elevator_sample(&f, base, IDENT, 29999);
        assert!(moving);
        assert!((p[2] - 50.0).abs() < 0.01, "z = {}", p[2]);
    }

    /// A 90° parent yaw turns `(x, y)` into `(-y, x)`.
    #[test]
    fn the_parent_rotation_turns_the_local_offset() {
        let half = std::f32::consts::FRAC_PI_4; // 90°/2
        let q = [0.0, 0.0, half.sin(), half.cos()];
        let f = vec![
            ElevatorKeyframe {
                time_ms: 0,
                pos: [10.0, 0.0, 0.0],
                sequence: 0,
            },
            ElevatorKeyframe {
                time_ms: 1000,
                pos: [10.0, 0.0, 0.0],
                sequence: 0,
            },
        ];
        let (p, _) = elevator_sample(&f, [0.0; 3], q, 500);
        assert!(
            (p[0] - 0.0).abs() < 1e-4 && (p[1] - 10.0).abs() < 1e-4,
            "{p:?}"
        );
    }

    /// The Ring of Valor elevators' numbers: 20.1 s up to the stop, 39.433 s for the path.
    const STOP: u32 = 20_100;
    const END: u32 = 39_433;
    /// `GO_STATE_ACTIVE` and `GO_STATE_READY`.
    const ACTIVE: u32 = 0;
    const READY: u32 = 1;
    /// A clock value near the wrap, so every difference below crosses it.
    const T0: u32 = u32::MAX - 5_000;

    fn at(t0: u32, ms: u32) -> u32 {
        t0.wrapping_add(ms)
    }

    /// A car that streams in with its leg run (`0xffff`) rests: at the path's start when ready,
    /// at the stop when active, and never loops (`0x710640`).
    #[test]
    fn a_stoppable_car_rests_where_its_state_leaves_it() {
        let ready = LiftStops::new(STOP, END, READY, 0xffff, T0);
        let active = LiftStops::new(STOP, END, ACTIVE, 0xffff, T0);
        for ms in [0, 1, 10_000, STOP, END, 3 * END + 7] {
            assert_eq!(ready.sequence_ms(READY, at(T0, ms)), 0, "ready at {ms}");
            assert_eq!(
                active.sequence_ms(ACTIVE, at(T0, ms)),
                STOP,
                "active at {ms}"
            );
            assert!(!ready.moving(ready.sequence_ms(READY, at(T0, ms))));
        }
    }

    /// `GAMEOBJECT_DYNAMIC`'s high half places a car on its leg as it streams in (`0x7105d0`).
    #[test]
    fn the_wire_progress_places_a_car_on_its_leg() {
        let fresh = LiftStops::new(STOP, END, ACTIVE, 0, T0);
        assert_eq!(fresh.sequence_ms(ACTIVE, T0), 0);
        assert_eq!(fresh.sequence_ms(ACTIVE, at(T0, 5_000)), 5_000);
        // Halfway down the far leg, which runs from the stop to the end.
        let half = LiftStops::new(STOP, END, READY, 0x8000, T0);
        let want = STOP + (END - STOP) / 2;
        let got = half.sequence_ms(READY, T0);
        assert!(got.abs_diff(want) <= 1, "{got} vs {want}");
    }

    /// The arena's opening: a ready car at rest goes active, runs up to the stop over the leg
    /// and holds; going ready again it runs the far leg and holds at the start (`0x710820`).
    #[test]
    fn a_rested_car_runs_its_new_legs_from_their_heads() {
        let mut car = LiftStops::new(STOP, END, READY, 0xffff, T0);
        let go = at(T0, 60_000);
        car.state_changed(READY, ACTIVE, go);
        assert_eq!(car.settle(ACTIVE, go), 0);
        assert_eq!(car.settle(ACTIVE, at(go, 7_000)), 7_000);
        assert!(car.moving(7_000));
        assert_eq!(car.settle(ACTIVE, at(go, STOP)), STOP);
        assert_eq!(car.settle(ACTIVE, at(go, 10 * END)), STOP);

        let back = at(go, 100_000);
        car.state_changed(ACTIVE, READY, back);
        assert_eq!(car.settle(READY, back), STOP);
        assert_eq!(car.settle(READY, at(back, 9_000)), STOP + 9_000);
        assert_eq!(car.settle(READY, at(back, END - STOP - 1)), END - 1);
        assert_eq!(car.settle(READY, at(back, END - STOP)), 0);
        assert_eq!(car.settle(READY, at(back, 10 * END)), 0);
    }

    /// A change before 95% of a leg turns the car round where it is; once back at the leg's head
    /// it is at rest in the new state, and the next change runs a whole leg (`0x7106d0`).
    #[test]
    fn a_car_caught_mid_leg_turns_round() {
        let mut car = LiftStops::new(STOP, END, READY, 0xffff, T0);
        car.state_changed(READY, ACTIVE, T0);
        let turn = at(T0, 8_000);
        assert_eq!(car.settle(ACTIVE, turn), 8_000);
        car.state_changed(ACTIVE, READY, turn);
        assert_eq!(car.settle(READY, turn), 8_000, "no jump at the turn");
        assert_eq!(car.settle(READY, at(turn, 3_000)), 5_000);
        assert_eq!(car.settle(READY, at(turn, 8_000)), 0);
        assert_eq!(car.settle(READY, at(turn, 50_000)), 0);
        // At rest and ready again: active runs the near leg from 0.
        let again = at(turn, 60_000);
        car.state_changed(READY, ACTIVE, again);
        assert_eq!(car.settle(ACTIVE, at(again, 2_000)), 2_000);
    }

    /// Past 95% the change is taken as a finished leg: the new leg starts from its head.
    #[test]
    fn a_leg_all_but_run_hands_over() {
        let mut car = LiftStops::new(STOP, END, READY, 0xffff, T0);
        car.state_changed(READY, ACTIVE, T0);
        let late = at(T0, STOP * 96 / 100);
        car.state_changed(ACTIVE, READY, late);
        assert_eq!(car.settle(READY, late), STOP);
        assert_eq!(car.settle(READY, at(late, 1_000)), STOP + 1_000);
    }

    /// A car turned back from the far leg rests at the stop, and its next change runs the far leg
    /// from the stop again rather than jumping along it, where the reference keeps a stale leg.
    #[test]
    fn a_car_turned_back_to_the_stop_rests_there() {
        let mut car = LiftStops::new(STOP, END, ACTIVE, 0xffff, T0);
        car.state_changed(ACTIVE, READY, T0);
        let turn = at(T0, 6_000);
        assert_eq!(car.settle(READY, turn), STOP + 6_000);
        car.state_changed(READY, ACTIVE, turn);
        assert_eq!(car.settle(ACTIVE, at(turn, 2_000)), STOP + 4_000);
        assert_eq!(car.settle(ACTIVE, at(turn, 6_000)), STOP);
        assert_eq!(car.settle(ACTIVE, at(turn, 90_000)), STOP);
        let again = at(turn, 120_000);
        car.state_changed(ACTIVE, READY, again);
        assert_eq!(car.settle(READY, again), STOP);
        assert_eq!(car.settle(READY, at(again, 1_500)), STOP + 1_500);
    }

    /// A turn undone before it runs out carries on along the leg from where the car is.
    #[test]
    fn a_turn_undone_carries_on_along_the_leg() {
        let mut car = LiftStops::new(STOP, END, READY, 0xffff, T0);
        car.state_changed(READY, ACTIVE, T0);
        let turn = at(T0, 8_000);
        car.state_changed(ACTIVE, READY, turn);
        let undo = at(turn, 3_000);
        assert_eq!(car.settle(READY, undo), 5_000);
        // The leg is still the active one, so the reference takes no new change (`0x710820`) and
        // reads the turn's clock forward again: 8 s covered plus the 3 s since.
        car.state_changed(READY, ACTIVE, undo);
        assert_eq!(car.settle(ACTIVE, undo), 11_000);
        assert_eq!(car.settle(ACTIVE, at(undo, STOP)), STOP);
        // Held at the stop the turn is over: ready runs the far leg from its head.
        let down = at(undo, 80_000);
        car.state_changed(ACTIVE, READY, down);
        assert_eq!(car.settle(READY, at(down, 1_000)), STOP + 1_000);
    }

    /// The 12340 table: both Ring of Valor elevators rise 25.4 yd by 20.1 s and are back at 0 by
    /// the last keyframe, so a ready car's rest (path time 0) is the pit floor.
    #[test]
    fn real_transport_animation_the_ring_of_valor_elevators() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let paths = load_elevator_paths(&mut chain).expect("load TransportAnimation.dbc");
        for entry in [194_582, 194_586] {
            let path = paths.entry(entry).expect("Ring of Valor elevator");
            assert_eq!(elevator_period_ms(path), END);
            let (floor, _) = elevator_sample(path, [0.0; 3], IDENT, 0);
            let (top, _) = elevator_sample(path, [0.0; 3], IDENT, STOP);
            assert_eq!(floor, [0.0; 3]);
            assert!((top[2] - 25.377).abs() < 1e-3, "{top:?}");
        }
    }

    fn yaw(rad: f32) -> [f32; 4] {
        let (s, c) = (rad * 0.5).sin_cos();
        [0.0, 0.0, s, c]
    }

    fn key(time_ms: u32, rotation: [f32; 4]) -> RotationKey {
        RotationKey { time_ms, rotation }
    }

    fn close(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    /// One key or none keeps the car's own rotation (`0x70dc10`'s early return).
    #[test]
    fn under_two_keys_the_car_keeps_its_own_rotation() {
        assert_eq!(elevator_rotation(&[], 1000, IDENT, 10), None);
        assert_eq!(
            elevator_rotation(&[key(0, yaw(1.0))], 1000, IDENT, 10),
            None
        );
    }

    /// Halfway through a span is halfway around the arc; the parent turns the result.
    #[test]
    fn a_span_slerps_its_two_keys_then_turns_by_the_parent() {
        let keys = [key(0, IDENT), key(1000, yaw(1.0)), key(2000, IDENT)];
        let q = elevator_rotation(&keys, 2000, IDENT, 500).unwrap();
        assert!(close(q, yaw(0.5)), "{q:?}");
        let q = elevator_rotation(&keys, 2000, yaw(0.25), 500).unwrap();
        assert!(close(q, yaw(0.75)), "{q:?}");
        let q = elevator_rotation(&keys, 2000, IDENT, 1500).unwrap();
        assert!(close(q, yaw(0.5)), "{q:?}");
    }

    /// `slerp · parent`, not `parent · slerp`: a roll key under a yaw parent.
    #[test]
    fn the_parent_is_the_right_hand_factor() {
        let half = 0.5f32.sin_cos();
        let roll = [half.0, 0.0, 0.0, half.1];
        let keys = [key(0, roll), key(1000, roll)];
        let parent = yaw(1.0);
        let q = elevator_rotation(&keys, 2000, parent, 10).unwrap();
        assert!(close(q, quat_mul(roll, parent)), "{q:?}");
        assert!(!close(q, quat_mul(parent, roll)));
    }

    /// The wrapping span ends at the cycle's end but divides by the unsigned `0 - 1000`, near
    /// 2^32: the fraction is all but 0 and the car holds the last key (`0x70dc10`).
    #[test]
    fn the_wrapping_span_holds_the_last_key() {
        let keys = [key(0, IDENT), key(1000, yaw(1.0))];
        let q = elevator_rotation(&keys, 2000, IDENT, 1500).unwrap();
        assert!(close(q, yaw(1.0)), "{q:?}");
    }

    /// No span holds a time before the first key when it is past 0; the reference never returns.
    #[test]
    fn a_time_no_span_holds_keeps_the_own_rotation() {
        let keys = [key(1600, IDENT), key(1633, IDENT), key(1667, IDENT)];
        assert_eq!(elevator_rotation(&keys, 1667, IDENT, 100), None);
    }

    /// The reference's slerp: the shorter arc, and `a` for two keys within `2^-21`.
    #[test]
    fn slerp_takes_the_shorter_arc() {
        let a = yaw(0.2);
        let b = yaw(-0.2).map(|c| -c);
        assert!(close(slerp(0.5, a, b), IDENT));
        assert_eq!(slerp(0.7, a, a), a);
    }

    /// The 12340 table: the Ulduar tram turns on its own keys over its keyframe cycle.
    #[test]
    fn real_transport_rotation_keys_the_ulduar_tram() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let rotations = load_rotation_paths(&mut chain).expect("load TransportRotation.dbc");
        let paths = load_elevator_paths(&mut chain).expect("load TransportAnimation.dbc");
        // Template 194675, the Ulduar tram: 14 keys, the first at 0 and the last at its
        // keyframe period, turning a half circle and back.
        let tram = rotations.entry(194675).expect("Ulduar tram keys");
        assert_eq!(tram.len(), 14);
        assert_eq!(tram[0].time_ms, 0);
        let end = elevator_period_ms(paths.entry(194675).expect("Ulduar tram path"));
        assert_eq!(tram[tram.len() - 1].time_ms, end);
        let far = elevator_rotation(tram, end, IDENT, 80_000).unwrap();
        assert!(far[2].abs() > 0.99, "turned around at the far end: {far:?}");
        assert!(rotations.entry(999_999).is_none());
    }

    /// The 5875 table: layout and load guarantees on three real paths.
    #[test]
    fn real_transport_animation_layout_sanity() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let paths = load_elevator_paths(&mut chain).expect("load TransportAnimation.dbc");
        // Thunder Bluff's Mesa Elevator cars are templates 4170 and 4171, Undercity's 152614.
        let top = paths.entry(4170).expect("Mesa Elevator 4170");
        assert_eq!(elevator_period_ms(top), 30033);
        assert_eq!(top[0].time_ms, 0);
        assert_eq!(top[0].pos, [0.0, 0.0, 0.0]);
        assert!(top.windows(2).all(|w| w[0].time_ms <= w[1].time_ms));
        // The car moves on z only (x and y are ~2e-6 yd of noise), 61.24 yd down.
        assert!(top
            .iter()
            .all(|f| f.pos[0].abs() < 1e-3 && f.pos[1].abs() < 1e-3));
        assert!((top.iter().map(|f| f.pos[2]).fold(0.0f32, f32::min) + 61.244).abs() < 1e-3);
        let bottom = paths.entry(4171).expect("Mesa Elevator 4171");
        assert_eq!(elevator_period_ms(bottom), 30000);
        assert!(paths.entry(152614).is_some(), "Undercity elevator");
        assert!(paths.entry(999_999).is_none());
    }
}
