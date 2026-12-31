//! The M2 point lights each WMO group draws with, picked on the CPU as 12340 picks them.
//!
//! For every WMO group it draws, 12340 builds a light set round the group's sphere (`0x7964a0`:
//! `0x790440`, `0x834900`) and gathers into it from the scene's lamp grid (`0x81e400`), keeping the
//! four nearest to the sphere's centre (`0x834f60`); the upload puts them in c17-c27 (`0x7a9160`).
//! The vertex stage then lights every lit section of the group's batches with those four. The pick
//! depends only on the lamps' positions and the group's sphere, so it is made here once per group
//! and frame, from every lamp in the scene, and the shaders read the result from the shared light
//! buffer by the group's slot ([`region_offset`]). The camera's packed lamp table, which the models'
//! own selection reads, is capped by distance and count and is not used for WMO groups.
//!
//! 12340's rule:
//! - A point light is filed in a 64 × 64 grid of 20-yard cells, `(floor(y·0.05) & 63, floor(x·0.05)
//!   & 63)`, at the head of its cell's list (`0x834c70`). Each model update moves its lights and so
//!   files them again (`0x828af4` → `0x835690`), which puts the lights updated last first.
//! - A group walks the cells `floor((c − r)·0.05 − 0.5) & 63` to `floor((c + r)·0.05 + 0.5) & 63`
//!   on each axis, x in the outer loop and y in the inner one, wrapping at 64 (`0x81e523`-`0x81e584`):
//!   a span of more than 64 cells visits only its remainder.
//! - Each lamp in a visited cell is offered in list order. With four kept a lamp enters only if its
//!   squared distance to the centre, `(dz² + dy²) + dx²`, is below the fourth's; it goes in ahead
//!   of any kept lamp it equals (`0x834fa9`-`0x83501f`). There is no range test.
//! - The frame's model updates file the lamps: the animate walks its list from the head
//!   (`0x821a20`, `0x821bee`-`0x821c07`), the reverse of the order the culls set the models
//!   (`0x823f10` head-links them, `0x823f3b`-`0x823f4b`); each root files its own lights in index
//!   order (`0x828a90`-`0x828bae`), then its attached children, the last attached first (their
//!   list at `+0x58`, head-linked at `0x8316d9`-`0x8316ea`, walked at `0x828f30`-`0x828f68`). So a
//!   cell offers first the lamps of the model the culls set first, a model's attached children's
//!   before its own, and its own from the highest index. [`Filing`] is that order, read from the
//!   frame's [`AnimateSteps`]. It decides only between lamps at exactly the same distance.
//!
//! What Benilla cannot say, it fills in: a lamp of no model on the list (an ungated carried light
//! whose model the culls left out; 12340 has none in its table) files before every other.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResource;

use crate::model_fade::AttachSeq;
use crate::scene_list::{walk_key, AnimateSteps, SetStep};

/// Slots in the group-lamp region, slot 0 being "no lamps". Thirteen bits: the static pass carries a
/// slot in its record's bits 1..=13, the entity path in `MeshTag` bits 6..=18 (`crate::mesh_tag`).
/// Mirrored by the shaders' `wmo_lamps` array (keep in sync).
pub const MAX_LAMP_SLOTS: usize = 8192;

/// Rows a slot takes: per lamp `[pos.xyz (Bevy world), count on the first]`, `[rgb, 0]`.
pub const LAMP_SLOT_ROWS: usize = 8;

/// One slot's rows as the shaders read them.
type SlotRows = [[f32; 4]; LAMP_SLOT_ROWS];

/// The grid's side in cells (`& 0x3f`).
const GRID: usize = 64;

/// 1/20 yd as 12340 stores it (`0xaf59d4`, `0xaf58a0`: `0x3d4ccccd`).
const CELL_SCALE: f32 = 0.05;

/// The walk's half-cell margin (`0x9e2ec4`).
const MARGIN: f32 = 0.5;

/// End of a cell list.
const END: u32 = u32::MAX;

/// `floor(v)` stored as 12340's `fistp qword` stores it (`0x834cf4`, `0x834d2e`, `0x81e460`,
/// `0x81e49b`, `0x81e4d6`, `0x81e514`): out of range (±inf, NaN, |v| ≥ 2⁶³) it is the integer
/// indefinite, 2⁶³, whose low six bits are 0, where Rust's `as` would saturate.
fn fistp_floor(v: f32) -> i64 {
    let f = v.floor();
    if (-9.223372e18..9.223372e18).contains(&f) {
        f as i64
    } else {
        i64::MIN
    }
}

/// A lamp's cell on one axis (`0x834c70`): `floor(v·0.05) & 63`.
pub(crate) fn lamp_cell(v: f32) -> usize {
    (fistp_floor(v * CELL_SCALE) & 63) as usize
}

/// The first and last cell a receiver round `c` with `radius` walks on one axis (`0x81e431`-
/// `0x81e520`): `floor((c − r)·0.05 − 0.5) & 63` and `floor((c + r)·0.05 + 0.5) & 63`.
pub(crate) fn walk_span(c: f32, radius: f32) -> (usize, usize) {
    let first = (fistp_floor((c - radius) * CELL_SCALE - MARGIN) & 63) as usize;
    let last = (fistp_floor((c + radius) * CELL_SCALE + MARGIN) & 63) as usize;
    (first, last)
}

/// One axis's cells in walk order: from `first` up through `last`, wrapping at 64, each once.
fn axis_cells(first: usize, last: usize) -> impl Iterator<Item = usize> {
    let n = (last + GRID - first) % GRID + 1;
    (0..n).map(move |k| (first + k) % GRID)
}

/// The squared distance from the receiver's centre to a lamp, in 12340's order (`0x834f7e`-
/// `0x834fb8`): the differences lamp − centre, then `(dz² + dy²) + dx²`.
pub(crate) fn dist2(lamp: [f32; 3], centre: [f32; 3]) -> f32 {
    let dx = lamp[0] - centre[0];
    let dy = lamp[1] - centre[1];
    let dz = lamp[2] - centre[2];
    (dz * dz + dy * dy) + dx * dx
}

/// A receiver's kept lamps, nearest first (`set+0x84` lamps, `+0x94` distances, `+0xa4` count).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Kept {
    pub n: usize,
    pub lamp: [u32; 4],
    pub d2: [f32; 4],
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            n: 0,
            lamp: [END; 4],
            d2: [0.0; 4],
        }
    }
}

impl PartialEq for Kept {
    /// The same lamps in the same order at the same distances, bit for bit.
    fn eq(&self, other: &Self) -> bool {
        self.n == other.n
            && self.lamp[..self.n] == other.lamp[..other.n]
            && self.d2[..self.n]
                .iter()
                .zip(&other.d2[..other.n])
                .all(|(a, b)| a.to_bits() == b.to_bits())
    }
}

impl Kept {
    /// Offers a lamp at `d2` (`0x834f60`): with four kept it enters only below the fourth, and it
    /// goes in ahead of every kept lamp not nearer than it (`ah & 0x41`: below or equal). An
    /// unordered distance never enters a full set, and passes every kept lamp in one that is not.
    // The negated tests are 12340's own NaN handling (`ah & 0x41`), not a style.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    pub fn offer(&mut self, lamp: u32, d2: f32) {
        let mut s = self.n;
        if s >= 4 {
            if !(d2 < self.d2[3]) {
                return;
            }
            s = 3;
        }
        while s > 0 && !(d2 > self.d2[s - 1]) {
            self.d2[s] = self.d2[s - 1];
            self.lamp[s] = self.lamp[s - 1];
            s -= 1;
        }
        self.d2[s] = d2;
        self.lamp[s] = lamp;
        self.n = (self.n + 1).min(4);
    }

    /// The kept lamps, nearest first.
    pub fn lamps(&self) -> &[u32] {
        &self.lamp[..self.n]
    }
}

/// How many attached models under a root tell a cell's order apart; deeper ones file as their
/// ancestor at this depth.
const FILING_DEPTH: usize = 4;

/// How far a lamp's model is looked for up its parents: its joints, then the models it rides.
const MAX_CLIMB: usize = 64;

/// Where a lamp is filed among the frame's model updates, ascending = filed earlier, so offered
/// later ([`LampGrid::rebuild_with`]): its root's place in the animate walk from the head
/// ([`walk_key`]), then a preorder over the attached models (a model's own lights, `(0, index)`,
/// before each child's subtree, `(1, child)`, the last attached child first), then the lamp. A lamp
/// of no listed model files first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Filing {
    root: Option<Reverse<(SetStep, Entity)>>,
    levels: [(u8, u64); FILING_DEPTH + 1],
    lamp: Entity,
}

impl Filing {
    /// A lamp of the root set at `root` (its step and entity), on the attached models `path` from
    /// the root down to its own model (each by its [`AttachSeq`]), at `index` in that model's
    /// light table.
    pub(crate) fn new(
        root: Option<(SetStep, Entity)>,
        path: &[AttachSeq],
        index: Option<u16>,
        lamp: Entity,
    ) -> Self {
        let mut levels = [(0u8, 0u64); FILING_DEPTH + 1];
        let depth = path.len().min(FILING_DEPTH);
        for (level, seq) in levels.iter_mut().zip(&path[..depth]) {
            // The last attached is walked, so filed, first (`0x8316d9`-`0x8316ea`).
            *level = (1, u64::MAX - seq.0);
        }
        levels[depth] = (0, index.map_or(u64::MAX, u64::from));
        Self {
            root: root.map(|(step, model)| walk_key(step, model)),
            levels,
            lamp,
        }
    }

    /// A lamp of no model on the list.
    #[cfg(any(test, feature = "test-support"))]
    pub fn unlisted(lamp: Entity) -> Self {
        Self::new(None, &[], None, lamp)
    }
}

/// The parents a lamp's model is found through: the hierarchy, and an attached model's parent
/// model.
type Climb<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static ChildOf>,
        Option<(&'static crate::model_fade::ParentModel, &'static AttachSeq)>,
    ),
>;

/// A lamp's [`Filing`]: the root on this frame's animate list its model rides, looked for from its
/// owner's root ([`super::LightOwner`]) or from the lamp itself, up the attached models
/// ([`crate::model_fade::ParentModel`]) and else the hierarchy (a carried light's joints), and the
/// attached models passed on the way.
fn filing_of(
    lamp: Entity,
    from: Option<Entity>,
    index: Option<u16>,
    steps: Option<&AnimateSteps>,
    up: &Climb,
) -> Filing {
    let Some(steps) = steps else {
        return Filing::new(None, &[], index, lamp);
    };
    // The attached models passed, bottom up; past the depth told apart the lowest drop out.
    let mut path = [AttachSeq::default(); FILING_DEPTH];
    let mut depth = 0;
    let mut at = from.unwrap_or(lamp);
    for _ in 0..MAX_CLIMB {
        if let Some(step) = steps.step(at) {
            path[..depth].reverse();
            return Filing::new(Some((step, at)), &path[..depth], index, lamp);
        }
        match up.get(at) {
            Ok((_, Some((parent, &seq)))) => {
                if depth == FILING_DEPTH {
                    path.copy_within(1.., 0);
                    depth -= 1;
                }
                path[depth] = seq;
                depth += 1;
                at = parent.0;
            }
            Ok((Some(child_of), None)) => at = child_of.parent(),
            _ => break,
        }
    }
    Filing::new(None, &[], index, lamp)
}

/// How far from the origin, on every axis, the lamps and a receiver's centre must lie for the near
/// search ([`LampGrid::pick`]): the world is ±17,067 yd. Within it no squared distance is NaN or
/// overflows, and a lamp's 20-yard cell is its position's to well under a cell.
const NEAR_LIMIT: f32 = 1.0e6;

/// Walks of at most this many cells go cell by cell; larger ones search near the centre.
const NEAR_MIN_CELLS: usize = 16;

/// How many rings of cells round the centre the near search looks through for its four lamps.
const NEAR_RINGS: i64 = 8;

/// The near index's position field (22 bits) and the offset of its two cell fields (21 bits
/// each): cells within ±[`NEAR_LIMIT`]·0.05 fit.
const NEAR_POS: u64 = (1 << 22) - 1;
const NEAR_OFFSET: i64 = 1 << 20;

/// Whether `v` is within [`NEAR_LIMIT`] of 0; not for NaN.
fn near_bounded(v: f32) -> bool {
    v.abs() <= NEAR_LIMIT
}

/// A position's unwrapped 20-yard cell on one axis, for the near search: `floor(v·0.05)`.
fn true_cell(v: f32) -> i64 {
    (v * CELL_SCALE).floor() as i64
}

/// The unwrapped cells on one axis that hold every lamp within `reach` of `c` (see
/// [`LampGrid::pick`]), two cells wider on each side than the reach for the rounding of a lamp's
/// cell.
fn reach_cells(c: f32, reach: f64) -> (i64, i64) {
    let c = f64::from(c);
    (
        ((c - reach) * 0.05).floor() as i64 - 2,
        ((c + reach) * 0.05).floor() as i64 + 2,
    )
}

/// The reach on one axis of every lamp at a squared distance of at most `d2` from a centre: a
/// lamp's `d2` is at least its `fl(dx²)`, so `|x − c|` is at most `√d2` plus rounding, which the
/// relative and absolute slack here cover many times over.
fn reach_of(d2: f32) -> f64 {
    f64::from(d2).sqrt() * (1.0 + 1e-5) + 1e-3
}

/// The scene's lamp grid (`scene+0x24`), each cell's list laid out in one run: a cell's run is in
/// filing order, so the walk reads it from its end, the last filed first, as 12340's head
/// insertion lists it (`0x834d3c`-`0x834d55`).
pub(crate) struct LampGrid {
    /// Per cell, `y · 64 + x`, where its run starts; the last entry ends the last run.
    start: Vec<u32>,
    /// Per position in the runs: the lamp's id (what [`Self::pick`] returns), its WoW position
    /// and its cell.
    id: Vec<u32>,
    wow: Vec<[f32; 3]>,
    cell: Vec<u16>,
    /// The positions by unwrapped cell, `(x, y, position)` packed and sorted, for the near search;
    /// empty when not [`Self::bounded`].
    near: Vec<u64>,
    /// Every lamp within [`NEAR_LIMIT`]: the near search may be used.
    bounded: bool,
    /// Scratch: the lamps' cells by id, and the next free place of each run.
    by_id: Vec<u16>,
    fill: Vec<u32>,
}

impl Default for LampGrid {
    fn default() -> Self {
        Self {
            start: vec![0; GRID * GRID + 1],
            id: Vec::new(),
            wow: Vec::new(),
            cell: Vec::new(),
            near: Vec::new(),
            bounded: false,
            by_id: Vec::new(),
            fill: Vec::new(),
        }
    }
}

impl LampGrid {
    /// Files `lamps` (WoW positions) in index order, each at the head of its cell's list, as the
    /// frame's updates file them (`0x834d3c`-`0x834d55`): a cell lists its last-filed lamp first.
    /// The caller orders them by [`Filing`]. A lamp's id is its index.
    #[cfg(test)]
    pub fn rebuild(&mut self, lamps: &[[f32; 3]]) {
        self.rebuild_with(lamps, |_| {});
    }

    /// Files the lamps `wow` (WoW positions, by id), each cell's lamps in the filing order `order`
    /// puts them in, ascending = filed earlier. `order` is given each cell's ids in ascending id
    /// order. Only the order within a cell is the walk's: a cell's list holds only its own lamps.
    pub fn rebuild_with(&mut self, wow: &[[f32; 3]], mut order: impl FnMut(&mut [u32])) {
        const CELLS: usize = GRID * GRID;
        let n = wow.len();
        self.by_id.clear();
        self.by_id.extend(
            wow.iter()
                .map(|p| (lamp_cell(p[1]) * GRID + lamp_cell(p[0])) as u16),
        );
        self.start.clear();
        self.start.resize(CELLS + 1, 0);
        for &c in &self.by_id {
            self.start[c as usize] += 1;
        }
        let mut sum = 0;
        for at in self.start.iter_mut() {
            let count = *at;
            *at = sum;
            sum += count;
        }
        self.fill.clear();
        self.fill.extend_from_slice(&self.start[..CELLS]);
        self.id.clear();
        self.id.resize(n, 0);
        for (i, &c) in self.by_id.iter().enumerate() {
            let at = &mut self.fill[c as usize];
            self.id[*at as usize] = i as u32;
            *at += 1;
        }
        for ends in self.start.windows(2) {
            let run = ends[0] as usize..ends[1] as usize;
            if run.len() > 1 {
                order(&mut self.id[run]);
            }
        }
        self.wow.clear();
        self.wow.extend(self.id.iter().map(|&i| wow[i as usize]));
        self.cell.clear();
        self.cell
            .extend(self.id.iter().map(|&i| self.by_id[i as usize]));
        self.bounded =
            (n as u64) <= NEAR_POS && self.wow.iter().all(|p| p.iter().all(|&v| near_bounded(v)));
        self.near.clear();
        if self.bounded {
            self.near.extend(
                self.wow
                    .iter()
                    .enumerate()
                    .map(|(p, at)| near_key(true_cell(at[0]), true_cell(at[1]), p as u64)),
            );
            self.near.sort_unstable();
        }
    }

    /// The positions of cell `c`'s run, in filing order.
    fn run(&self, c: usize) -> std::ops::Range<usize> {
        self.start[c] as usize..self.start[c + 1] as usize
    }

    /// Cell `c`'s list in walk order (last filed first): each lamp's entity by `entity_of` its id,
    /// and its position's bits.
    fn listed<'a>(
        &'a self,
        c: usize,
        entity_of: impl Fn(u32) -> Entity + 'a,
    ) -> impl Iterator<Item = (Entity, [u32; 3])> + 'a {
        self.run(c)
            .rev()
            .map(move |p| (entity_of(self.id[p]), self.wow[p].map(f32::to_bits)))
    }

    /// The four lamps a receiver round `centre` with `radius` keeps (`0x81e400`), as the lamps'
    /// ids: the walk's, through only the lamps near the centre where the walk is large.
    pub fn pick(&self, centre: [f32; 3], radius: f32) -> Kept {
        self.pick_near(centre, radius)
            .unwrap_or_else(|| self.pick_walk(centre, radius))
    }

    /// The pick as 12340 makes it: every walked cell, every lamp in it.
    pub fn pick_walk(&self, centre: [f32; 3], radius: f32) -> Kept {
        let (x0, x1) = walk_span(centre[0], radius);
        let (y0, y1) = walk_span(centre[1], radius);
        let mut kept = Kept::default();
        for a in axis_cells(x0, x1) {
            for b in axis_cells(y0, y1) {
                for p in self.run(b * GRID + a).rev() {
                    kept.offer(self.id[p], dist2(self.wow[p], centre));
                }
            }
        }
        kept
    }

    /// The walk's pick from only the walked lamps near the centre, in the walk's order, or `None`
    /// where the walk is small or this cannot be shown to be the walk's. Exact, by this rule of
    /// [`Kept::offer`] over finite distances: let `U` be at least the fourth smallest distance in
    /// a sequence; then the sequence without every lamp farther than `U` (any of them, the rest
    /// kept in order) ends with the same lamps in the same order. (While the full sequence keeps
    /// at most three lamps within `U` its fourth, if any, is farther, so a lamp within `U` enters
    /// both and lands in the same place among them; once it keeps four within `U`, both hold the
    /// same four and take the same lamps; a lamp farther than `U` goes in behind every one within
    /// `U` and drops out before any of them.) `U` here is the fourth smallest of four or more
    /// walked lamps found round the centre, so at least the walk's fourth; the lamps gathered are
    /// every walked lamp in the cells within `U`'s reach, in walk order: x cell, y cell, the
    /// cell's list.
    pub fn pick_near(&self, centre: [f32; 3], radius: f32) -> Option<Kept> {
        if !self.bounded || !centre.iter().all(|&v| near_bounded(v)) || !near_bounded(radius) {
            return None;
        }
        let (x0, x1) = walk_span(centre[0], radius);
        let (y0, y1) = walk_span(centre[1], radius);
        // Each walked cell's place in the walk on its axis; `u16::MAX` where it is not walked.
        let mut rank_x = [u16::MAX; GRID];
        let mut rank_y = [u16::MAX; GRID];
        for (k, a) in axis_cells(x0, x1).enumerate() {
            rank_x[a] = k as u16;
        }
        for (k, b) in axis_cells(y0, y1).enumerate() {
            rank_y[b] = k as u16;
        }
        if axis_cells(x0, x1).count() * axis_cells(y0, y1).count() <= NEAR_MIN_CELLS {
            return None;
        }
        // A walked lamp's place in the walk: x cell outer, y cell inner, then its cell's list.
        let walk_rank = |p: usize| -> Option<u64> {
            let c = self.cell[p] as usize;
            let (rx, ry) = (rank_x[c % GRID], rank_y[c / GRID]);
            (rx != u16::MAX && ry != u16::MAX)
                .then(|| ((u64::from(rx) * GRID as u64 + u64::from(ry)) << 22) | list_place(p))
        };
        // Four walked lamps round the centre, ring by ring of unwrapped cells: the fourth
        // smallest of their distances is `U`.
        let (tx, ty) = (true_cell(centre[0]), true_cell(centre[1]));
        let mut four = Four::default();
        for k in 0..=NEAR_RINGS {
            for x in tx - k..=tx + k {
                let mut take = |p: usize| {
                    if walk_rank(p).is_some() {
                        four.take(dist2(self.wow[p], centre));
                    }
                };
                if (x - tx).abs() == k {
                    self.near_column(x, ty - k, ty + k, &mut take);
                } else {
                    self.near_column(x, ty - k, ty - k, &mut take);
                    self.near_column(x, ty + k, ty + k, &mut take);
                }
            }
            if four.found >= 4 {
                break;
            }
        }
        if four.found < 4 {
            return None;
        }
        let reach = reach_of(four.d2[3]);
        let (xl, xh) = reach_cells(centre[0], reach);
        let (yl, yh) = reach_cells(centre[1], reach);
        if xh - xl >= GRID as i64 || yh - yl >= GRID as i64 {
            return None;
        }
        let mut gathered: Vec<(u64, usize)> = Vec::with_capacity(32);
        for x in xl..=xh {
            self.near_column(x, yl, yh, |p| {
                if let Some(rank) = walk_rank(p) {
                    gathered.push((rank, p));
                }
            });
        }
        gathered.sort_unstable();
        let mut kept = Kept::default();
        for (_, p) in gathered {
            kept.offer(self.id[p], dist2(self.wow[p], centre));
        }
        Some(kept)
    }

    /// Calls `f` with every position whose unwrapped cell is `x` across and `lo..=hi` up.
    fn near_column(&self, x: i64, lo: i64, hi: i64, mut f: impl FnMut(usize)) {
        let max = NEAR_OFFSET - 1;
        if !(-NEAR_OFFSET..=max).contains(&x) || hi < -NEAR_OFFSET || lo > max {
            return;
        }
        let (lo, hi) = (lo.max(-NEAR_OFFSET), hi.min(max));
        let first = near_key(x, lo, 0);
        let last = near_key(x, hi, NEAR_POS);
        let from = self.near.partition_point(|&k| k < first);
        for &k in self.near[from..].iter().take_while(|&&k| k <= last) {
            f((k & NEAR_POS) as usize);
        }
    }
}

/// A position's place in its cell's list, ascending = offered first: the run read from its end,
/// the last filed first.
fn list_place(p: usize) -> u64 {
    NEAR_POS - p as u64
}

/// The four smallest of the distances taken, and how many were taken.
struct Four {
    d2: [f32; 4],
    found: usize,
}

impl Default for Four {
    fn default() -> Self {
        Self {
            d2: [f32::INFINITY; 4],
            found: 0,
        }
    }
}

impl Four {
    fn take(&mut self, d2: f32) {
        let mut s = self.found.min(4);
        self.found += 1;
        if s == 4 {
            if d2 >= self.d2[3] {
                return;
            }
            s = 3;
        }
        while s > 0 && self.d2[s - 1] > d2 {
            self.d2[s] = self.d2[s - 1];
            s -= 1;
        }
        self.d2[s] = d2;
    }
}

/// An entry of the near index: unwrapped cells `x`, `y` and a position, ordered by `x`, then `y`.
fn near_key(x: i64, y: i64, p: u64) -> u64 {
    (((x + NEAR_OFFSET) as u64) << 43) | (((y + NEAR_OFFSET) as u64) << 22) | p
}

/// What a slot is for: a retained WMO region's group, or the entity-path batches of one group that
/// share it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum LampKey {
    Group(Entity, u16),
    Part(u16),
}

/// Which entity-path batches share a slot: those of one group under one transform, as 12340 builds
/// one light set for each group it draws and draws all its batches with it (`0x7964a0`: `0x81e400`,
/// `0x7a9160`, then `0x7abf50`). The pick depends only on the group's world sphere, so batches at
/// one transform with one model-space sphere keep the same four.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum LampScope {
    /// One spawn of a placement's batches, which all stand at its one transform (the world
    /// streamer): [`WmoLampSlot::spawn_scope`].
    Spawn(u64),
    /// The parts under one entity, each at the identity under it (a GameObject's WMO display).
    Under(Entity),
}

/// A shared slot's scope and its group's model-space sphere, bit for bit.
type ShareKey = (LampScope, [u32; 4]);

/// The slot numbers in use. Process-wide, beside the table, so a spawner takes a batch's slot as it
/// builds the batch's `MeshTag` without a system access of its own (as `model_render::lazy`'s
/// parked table is); the table is told of the batch by its [`WmoLampSlot`].
pub(crate) struct SlotAlloc {
    free: Vec<u16>,
    /// One past the highest slot handed out; slot 0 is "no lamps" and never is.
    high: usize,
    peak: usize,
    /// The entity path's shared slots by scope and sphere, and each one's key and holder count,
    /// counted as the spawners take them, so a slot empties only with its group's last batch.
    shared: BTreeMap<ShareKey, u16>,
    holders: BTreeMap<u16, (ShareKey, u32)>,
    /// The last spawn scope handed out.
    scopes: u64,
}

impl Default for SlotAlloc {
    fn default() -> Self {
        Self::new()
    }
}

impl SlotAlloc {
    const fn new() -> Self {
        Self {
            free: Vec::new(),
            high: 1,
            peak: 0,
            shared: BTreeMap::new(),
            holders: BTreeMap::new(),
            scopes: 0,
        }
    }

    /// The slot of `key`'s group, shared with its other batches, or a new one for its first.
    fn share(&mut self, key: ShareKey) -> Option<u16> {
        if let Some(&slot) = self.shared.get(&key) {
            if let Some(held) = self.holders.get_mut(&slot) {
                held.1 += 1;
            }
            return Some(slot);
        }
        let slot = self.take()?;
        self.shared.insert(key, slot);
        self.holders.insert(slot, (key, 1));
        Some(slot)
    }

    /// One holder of `slot` lets go: whether it was the last, so the slot is to be emptied. A slot
    /// not shared out (a test's) has one holder.
    fn release(&mut self, slot: u16) -> bool {
        let Some(&(key, n)) = self.holders.get(&slot) else {
            return true;
        };
        if n > 1 {
            self.holders.insert(slot, (key, n - 1));
            return false;
        }
        self.holders.remove(&slot);
        self.shared.remove(&key);
        true
    }

    fn take(&mut self) -> Option<u16> {
        let slot = match self.free.pop() {
            Some(s) => s,
            None if self.high.max(1) < MAX_LAMP_SLOTS => {
                self.high = self.high.max(1) + 1;
                (self.high - 1) as u16
            }
            None => {
                warn_once!(
                    "group lamps: all {MAX_LAMP_SLOTS} slots taken by live WMO groups (peak {}); \
                     a newer group draws without its lamps",
                    self.peak
                );
                return None;
            }
        };
        self.peak = self.peak.max(self.high - 1 - self.free.len());
        Some(slot)
    }

    fn give_back(&mut self, slot: u16) {
        if slot != 0 {
            self.free.push(slot);
        }
    }
}

/// The game's slot numbers.
static SLOTS: std::sync::Mutex<SlotAlloc> = std::sync::Mutex::new(SlotAlloc::new());

fn lock(alloc: &std::sync::Mutex<SlotAlloc>) -> std::sync::MutexGuard<'_, SlotAlloc> {
    alloc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One live receiver: whose it is, its sphere in WoW world space and its last pick.
struct Receiver {
    key: LampKey,
    centre: [f32; 3],
    radius: f32,
    /// The kept lamps' entities, nearest first, and their places in the frame's scene lamps
    /// (`u32::MAX` for one gone).
    lamps: [Entity; 4],
    at: [u32; 4],
    n: usize,
    /// The fourth kept lamp's squared distance, when four are kept.
    far: f32,
    /// Its sphere moved or is new: pick again whatever the cells say.
    fresh: bool,
}

/// A scene lamp as the pick and the upload read it.
#[derive(Clone, Copy, PartialEq)]
struct SceneLamp {
    entity: Entity,
    /// Its place in the frame's filing ([`Filing`]).
    filing: Filing,
    /// WoW world space, the pick's.
    wow: [f32; 3],
    /// Bevy world space, the shader's.
    pos: Vec3,
    rgb: [f32; 3],
}

/// The main-world receiver table and the frame's picks, by slot. A slot's rows are rewritten only
/// when its lamps, their positions or colours change, and each frame publishes the slots written
/// since the last publish.
#[derive(Resource)]
pub struct GroupLamps {
    alloc: &'static std::sync::Mutex<SlotAlloc>,
    receivers: Vec<Option<Receiver>>,
    /// One past the highest slot placed so far, so a frame reads no slot above it.
    placed_end: usize,
    /// A receiver is new or moved since the last pick.
    any_fresh: bool,
    /// The retained regions' slots by group.
    by_key: HashMap<LampKey, u16>,
    regions: HashMap<Entity, Vec<u16>>,
    /// The entity path's batches by entity.
    parts: HashMap<Entity, u16>,
    /// Slots let go this frame: their zero rows go out with this frame's pick, and only then are
    /// they handed out again, so a new holder never draws an old holder's lamps.
    retiring: Vec<u16>,
    /// The last frame's scene lamps, in entity order, and a spare.
    scene: Vec<SceneLamp>,
    spare: Vec<SceneLamp>,
    /// The lamps as the frame gave them, the entity order they came in last, and the places in
    /// that order of the scene's lamps, so that a frame giving them in the same order needs no
    /// sort.
    given: Vec<SceneLamp>,
    given_order: Vec<Entity>,
    by_entity: Vec<u32>,
    /// Per scene lamp this frame: whether it is new or its place or colour changed.
    touched: Vec<bool>,
    /// The scene lamps' positions in entity order, which the grid is filed from.
    wow: Vec<[f32; 3]>,
    /// The grid, filed from `scene`, and the one before it, filed from `spare`, kept for the
    /// comparison of the cells that may have changed.
    grid: LampGrid,
    old_grid: LampGrid,
    rows: Vec<SlotRows>,
    dirty: Vec<u16>,
    /// Receivers picked, over all frames.
    #[cfg(test)]
    picks: u64,
}

impl Default for GroupLamps {
    fn default() -> Self {
        Self::with_alloc(&SLOTS)
    }
}

impl GroupLamps {
    /// A table drawing its slot numbers from `alloc`: the game's [`SLOTS`], or a test's own.
    pub(crate) fn with_alloc(alloc: &'static std::sync::Mutex<SlotAlloc>) -> Self {
        let mut receivers = Vec::with_capacity(MAX_LAMP_SLOTS);
        receivers.resize_with(MAX_LAMP_SLOTS, || None);
        Self {
            alloc,
            receivers,
            placed_end: 0,
            any_fresh: false,
            by_key: HashMap::new(),
            regions: HashMap::new(),
            parts: HashMap::new(),
            retiring: Vec::new(),
            scene: Vec::new(),
            spare: Vec::new(),
            given: Vec::new(),
            given_order: Vec::new(),
            by_entity: Vec::new(),
            touched: Vec::new(),
            wow: Vec::new(),
            grid: LampGrid::default(),
            old_grid: LampGrid::default(),
            rows: vec![[[0.0; 4]; LAMP_SLOT_ROWS]; MAX_LAMP_SLOTS],
            dirty: Vec::new(),
            #[cfg(test)]
            picks: 0,
        }
    }

    /// Sets `slot`'s receiver to `key` round `centre` (WoW world) with `radius`; a new owner is
    /// picked afresh, a moved one when any bit of its sphere changed.
    fn place(&mut self, slot: u16, key: LampKey, centre: [f32; 3], radius: f32) {
        let Some(entry) = self.receivers.get_mut(slot as usize) else {
            return;
        };
        match entry {
            Some(r) if r.key == key => {
                let same = r.radius.to_bits() == radius.to_bits()
                    && r.centre.map(f32::to_bits) == centre.map(f32::to_bits);
                if !same {
                    r.centre = centre;
                    r.radius = radius;
                    r.fresh = true;
                    self.any_fresh = true;
                }
            }
            _ => {
                *entry = Some(Receiver {
                    key,
                    centre,
                    radius,
                    lamps: [Entity::PLACEHOLDER; 4],
                    at: [u32::MAX; 4],
                    n: 0,
                    far: f32::NAN,
                    fresh: true,
                });
                self.placed_end = self.placed_end.max(slot as usize + 1);
                self.any_fresh = true;
            }
        }
    }

    /// Clears `slot`'s receiver if `key` still owns it; its rows go to zero, no lamps, for a
    /// holder a frame behind.
    fn vacate(&mut self, slot: u16, key: LampKey) {
        let Some(entry) = self.receivers.get_mut(slot as usize) else {
            return;
        };
        if entry.as_ref().is_some_and(|r| r.key == key) {
            *entry = None;
            self.rows[slot as usize] = [[0.0; 4]; LAMP_SLOT_ROWS];
            self.dirty.push(slot);
        }
    }

    /// Gives a freshly baked retained region's groups their slots, by group, and frees the slots of
    /// groups the bake no longer has. `spheres` are the groups' spheres in WoW world space.
    pub fn claim_region(
        &mut self,
        instance: Entity,
        spheres: &[(u16, [f32; 4])],
    ) -> HashMap<u16, u16> {
        let mut slots = HashMap::with_capacity(spheres.len());
        for &(group, [x, y, z, r]) in spheres {
            let key = LampKey::Group(instance, group);
            let slot = match self.by_key.get(&key) {
                Some(&s) => Some(s),
                None => lock(self.alloc).take(),
            };
            if let Some(slot) = slot {
                self.by_key.insert(key, slot);
                self.place(slot, key, [x, y, z], r);
                slots.insert(group, slot);
            }
        }
        for slot in self.regions.remove(&instance).unwrap_or_default() {
            if let Some(LampKey::Group(_, group)) =
                self.receivers[slot as usize].as_ref().map(|r| r.key)
            {
                if !slots.contains_key(&group) {
                    self.release_key(LampKey::Group(instance, group));
                }
            }
        }
        self.regions
            .insert(instance, slots.values().copied().collect());
        slots
    }

    /// Frees a region group's slot.
    fn release_key(&mut self, key: LampKey) {
        if let Some(slot) = self.by_key.remove(&key) {
            self.vacate(slot, key);
            self.retiring.push(slot);
        }
    }

    /// Frees every region slot whose instance `live` no longer holds.
    pub(crate) fn retain_regions(&mut self, live: impl Fn(Entity) -> bool) {
        let gone: Vec<Entity> = self.regions.keys().copied().filter(|&e| !live(e)).collect();
        for instance in gone {
            for slot in self.regions.remove(&instance).unwrap_or_default() {
                if let Some(key) = self.receivers[slot as usize].as_ref().map(|r| r.key) {
                    self.release_key(key);
                }
            }
        }
    }

    /// A table with slot numbers of its own, apart from the game's, for tests elsewhere.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests() -> Self {
        Self::with_alloc(Box::leak(Box::new(std::sync::Mutex::new(SlotAlloc::new()))))
    }

    /// A slot's lamp count as the shaders read it, for tests elsewhere.
    #[cfg(any(test, feature = "test-support"))]
    pub fn lamp_count(&self, slot: u16) -> f32 {
        self.rows[slot as usize][0][3]
    }

    /// Live receivers.
    #[cfg(any(test, feature = "test-support"))]
    pub fn occupancy(&self) -> usize {
        self.receivers.iter().filter(|r| r.is_some()).count()
    }

    /// One frame's pick: `lamps` is every point light in the scene this frame, in any order, each
    /// once, with its [`Filing`]. A receiver is picked again when it is new or moved, or when a
    /// cell it walks lists other lamps than in the last frame, or the same in another order or at
    /// other places, unless no lamp within its fourth's distance is among the change
    /// ([`same_near`]). Then a slot whose lamps were picked again, moved, changed colour or left
    /// has its rows made again from its lamps' current positions and colours, and is queued for
    /// upload if they changed; the other slots' rows are what they would be made again, as none
    /// of what they are made from changed.
    pub fn update(&mut self, lamps: impl IntoIterator<Item = (Entity, Vec3, [f32; 3], Filing)>) {
        // The scene's lamps in entity order. A frame that gives them in the last one's order takes
        // the last one's places; the entities are unique, so the order is the sort's either way.
        self.given.clear();
        self.given.extend(
            lamps
                .into_iter()
                .map(|(entity, pos, rgb, filing)| SceneLamp {
                    entity,
                    filing,
                    wow: bevy_to_wow(pos),
                    pos,
                    rgb,
                }),
        );
        let same_order = self.given.len() == self.given_order.len()
            && self
                .given
                .iter()
                .zip(&self.given_order)
                .all(|(l, &e)| l.entity == e);
        if !same_order {
            self.given_order.clear();
            self.given_order.extend(self.given.iter().map(|l| l.entity));
            self.by_entity.clear();
            self.by_entity.extend(0..self.given.len() as u32);
            let given = &self.given;
            self.by_entity
                .sort_unstable_by_key(|&i| given[i as usize].entity);
        }
        let mut scene = std::mem::take(&mut self.spare);
        scene.clear();
        scene.extend(self.by_entity.iter().map(|&i| self.given[i as usize]));
        // The cells a lamp entered, left, moved in or was filed anew in, as rows of x bits, and the
        // lamps that came, moved or changed colour.
        let mut maybe = [0u64; GRID];
        let mut mark = |p: [f32; 3]| maybe[lamp_cell(p[1])] |= 1 << lamp_cell(p[0]);
        let moved = |a: &SceneLamp, b: &SceneLamp| {
            a.wow.map(f32::to_bits) != b.wow.map(f32::to_bits) || a.filing != b.filing
        };
        let lit = |a: &SceneLamp, b: &SceneLamp| {
            a.pos.to_array().map(f32::to_bits) != b.pos.to_array().map(f32::to_bits)
                || a.rgb.map(f32::to_bits) != b.rgb.map(f32::to_bits)
        };
        self.touched.clear();
        self.touched.resize(scene.len(), false);
        let mut same_lamps = self.scene.len() == scene.len();
        let (mut i, mut j) = (0, 0);
        while i < self.scene.len() || j < scene.len() {
            match (self.scene.get(i), scene.get(j)) {
                (Some(old), Some(new)) if old.entity == new.entity => {
                    if moved(old, new) {
                        mark(old.wow);
                        mark(new.wow);
                    }
                    self.touched[j] = lit(old, new);
                    i += 1;
                    j += 1;
                }
                (Some(old), Some(new)) if old.entity < new.entity => {
                    mark(old.wow);
                    same_lamps = false;
                    i += 1;
                }
                (Some(old), None) => {
                    mark(old.wow);
                    same_lamps = false;
                    i += 1;
                }
                (_, Some(new)) => {
                    mark(new.wow);
                    self.touched[j] = true;
                    same_lamps = false;
                    j += 1;
                }
                (None, None) => break,
            }
        }
        self.spare = std::mem::replace(&mut self.scene, scene);
        // Of those cells, the ones whose lists are not the last frame's: other lamps, or the same
        // in another order or at other places. Only those change what a walk offers. The grid is
        // filed again only when a cell may have changed; until then it is the scene's as it
        // stands, as no lamp came, went, moved or was filed anew.
        let mut dirty_cells = [0u64; GRID];
        if maybe.iter().any(|&r| r != 0) {
            std::mem::swap(&mut self.grid, &mut self.old_grid);
            self.wow.clear();
            self.wow.extend(self.scene.iter().map(|l| l.wow));
            let scene = &self.scene;
            self.grid.rebuild_with(&self.wow, |ids| {
                ids.sort_unstable_by(|&a, &b| {
                    scene[a as usize].filing.cmp(&scene[b as usize].filing)
                })
            });
            let (old, new, spare) = (&self.old_grid, &self.grid, &self.spare);
            for (y, row) in maybe.iter().enumerate() {
                let mut xs = *row;
                while xs != 0 {
                    let x = xs.trailing_zeros() as usize;
                    xs &= xs - 1;
                    let c = y * GRID + x;
                    let was = old.listed(c, |id| spare[id as usize].entity);
                    if !was.eq(new.listed(c, |id| scene[id as usize].entity)) {
                        dirty_cells[y] |= 1 << x;
                    }
                }
            }
        }
        let any_dirty = dirty_cells.iter().any(|&r| r != 0);
        // With the lamps, their cells and the receivers as they were, every slot's rows stand.
        if !std::mem::take(&mut self.any_fresh)
            && !any_dirty
            && same_lamps
            && !self.touched.contains(&true)
        {
            return;
        }
        let Self {
            receivers,
            placed_end,
            scene,
            spare,
            touched,
            grid,
            old_grid,
            rows,
            dirty,
            ..
        } = &mut *self;
        let (scene, spare, touched) = (scene.as_slice(), spare.as_slice(), touched.as_slice());
        let (grid, old_grid) = (&*grid, &*old_grid);
        let mut picks = 0u64;
        for (slot, receiver) in receivers[..*placed_end].iter_mut().enumerate() {
            let Some(r) = receiver else {
                continue;
            };
            let redo = r.fresh
                || (any_dirty
                    && walks_dirty(&dirty_cells, r.centre, r.radius)
                    && !same_near(r, &dirty_cells, (old_grid, spare), (grid, scene)));
            let remake = if redo {
                picks += 1;
                let kept = grid.pick(r.centre, r.radius);
                r.n = kept.n;
                for (k, &id) in kept.lamps().iter().enumerate() {
                    r.lamps[k] = scene[id as usize].entity;
                    r.at[k] = id;
                }
                // Read by `same_near` only where every distance was finite.
                r.far = if kept.n == 4 && grid.bounded {
                    kept.d2[3]
                } else {
                    f32::NAN
                };
                r.fresh = false;
                true
            } else if !same_lamps {
                // Lamps came or went, so the scene's places moved.
                for (at, lamp) in r.at.iter_mut().zip(&r.lamps).take(r.n) {
                    *at = scene
                        .binary_search_by_key(lamp, |l| l.entity)
                        .map_or(u32::MAX, |k| k as u32);
                }
                true
            } else {
                r.at[..r.n]
                    .iter()
                    .any(|&at| touched.get(at as usize).is_none_or(|&t| t))
            };
            if !remake {
                continue;
            }
            // The upload's rows, from the lamps' current place and colour.
            let mut fresh: SlotRows = [[0.0; 4]; LAMP_SLOT_ROWS];
            for k in 0..r.n {
                // A lamp that left dirtied its cell, so the pick above dropped it.
                let Some(l) = scene.get(r.at[k] as usize) else {
                    continue;
                };
                fresh[2 * k] = [l.pos.x, l.pos.y, l.pos.z, 0.0];
                fresh[2 * k + 1] = [l.rgb[0], l.rgb[1], l.rgb[2], 0.0];
            }
            fresh[0][3] = r.n as f32;
            let bits = |rows: &SlotRows| rows.map(|row| row.map(f32::to_bits));
            if bits(&fresh) != bits(&rows[slot]) {
                rows[slot] = fresh;
                dirty.push(slot as u16);
            }
        }
        #[cfg(test)]
        {
            self.picks += picks;
        }
        #[cfg(not(test))]
        let _ = picks;
    }
}

/// Whether a receiver's last pick stands though cells it walks are not the last frame's
/// (`dirty`): it keeps four, and in each changed cell that could hold a lamp within its fourth's
/// distance, the lamps within that distance are the same, in the same order at the same places,
/// in the last frame's grid and this one's. Then the walk's lamps within that distance are the same
/// sequence in both, and as that distance is at least the fourth smallest in both, the pick is the
/// same by the rule in [`LampGrid::pick_near`]. Only where every lamp and the centre are within
/// [`NEAR_LIMIT`] in both frames, so that no distance is NaN.
fn same_near(
    r: &Receiver,
    dirty: &[u64; GRID],
    (old, old_scene): (&LampGrid, &[SceneLamp]),
    (new, scene): (&LampGrid, &[SceneLamp]),
) -> bool {
    if r.n < 4
        || !old.bounded
        || !new.bounded
        || !r.far.is_finite()
        || !r.centre.iter().all(|&v| near_bounded(v))
    {
        return false;
    }
    let reach = reach_of(r.far);
    let (xl, xh) = reach_cells(r.centre[0], reach);
    let (yl, yh) = reach_cells(r.centre[1], reach);
    if xh - xl >= GRID as i64 || yh - yl >= GRID as i64 {
        return false;
    }
    for x in xl..=xh {
        for y in yl..=yh {
            // The wrapped cell, as `lamp_cell` files a lamp of that unwrapped one.
            let (a, b) = ((x & 63) as usize, (y & 63) as usize);
            if dirty[b] & (1 << a) == 0 {
                continue;
            }
            let c = b * GRID + a;
            if !within(old, old_scene, c, r.centre, r.far)
                .eq(within(new, scene, c, r.centre, r.far))
            {
                return false;
            }
        }
    }
    true
}

/// Cell `c`'s lamps within `far` of `centre`, in list order: each one's entity and position bits.
fn within<'a>(
    grid: &'a LampGrid,
    scene: &'a [SceneLamp],
    c: usize,
    centre: [f32; 3],
    far: f32,
) -> impl Iterator<Item = (Entity, [u32; 3])> + 'a {
    grid.run(c)
        .rev()
        .filter(move |&p| dist2(grid.wow[p], centre) <= far)
        .map(move |p| {
            (
                scene[grid.id[p] as usize].entity,
                grid.wow[p].map(f32::to_bits),
            )
        })
}

/// Whether a receiver walks any cell in `dirty` (rows of x bits).
fn walks_dirty(dirty: &[u64; GRID], centre: [f32; 3], radius: f32) -> bool {
    let (x0, x1) = walk_span(centre[0], radius);
    let (y0, y1) = walk_span(centre[1], radius);
    let xs = axis_cells(x0, x1).fold(0u64, |m, a| m | 1 << a);
    axis_cells(y0, y1).any(|y| dirty[y] & xs != 0)
}

/// The world sphere of a WMO group or batch: `sphere` is in model space, WoW axes, `[x, y, z, r]`;
/// the centre is carried through `to_world` and the radius kept as it is (`0x4c2300`,
/// `0x7bdf5d`-`0x7bdf6e`).
pub fn world_sphere(to_world: &Transform, sphere: [f32; 4]) -> [f32; 4] {
    let [x, y, z, r] = sphere;
    let [wx, wy, wz] = bevy_to_wow(to_world.transform_point(wow_to_bevy([x, y, z])));
    [wx, wy, wz, r]
}

/// One publish of the slot rows to the render world: the slots written since the last one.
#[derive(Resource, Clone, Default, ExtractResource)]
pub(crate) struct GroupLampExtract {
    changes: Arc<Vec<(u16, SlotRows)>>,
    seq: u64,
}

/// On an entity-path WMO batch: its slot, which its spawner also wrote into its `MeshTag`
/// ([`crate::mesh_tag::with_wmo_lamp_slot`]), and its group's sphere in model space, Bevy axes. The
/// hook gives the slot back when the batch goes.
#[derive(Component, Clone, Copy, Debug)]
#[component(on_replace = free_part_slot)]
pub struct WmoLampSlot {
    pub(crate) slot: u16,
    pub(crate) sphere: Vec4,
}

impl WmoLampSlot {
    /// A scope of its own for the batches of one spawn, which stand at one transform.
    pub fn spawn_scope() -> LampScope {
        let mut alloc = lock(&SLOTS);
        alloc.scopes += 1;
        LampScope::Spawn(alloc.scopes)
    }

    /// The slot of a WMO batch spawned on the entity path, from its submesh's group sphere
    /// ([`benilla_formats::RenderSubmesh::wmo_sphere`]): its group's within `scope`, which every
    /// batch of the group there shares, so the table holds one slot per live group as 12340 one
    /// light set per drawn group. `None` for an M2 batch, a group past its root's MOGI table, or a
    /// table whose slots all hold live groups (that group then draws without lamps, warned). The
    /// spawner writes [`Self::tag`] into the batch's `MeshTag` and inserts this beside it.
    pub fn for_batch(scope: LampScope, geometry: &benilla_formats::RenderSubmesh) -> Option<Self> {
        Self::share_in(&SLOTS, scope, geometry.wmo_sphere?)
    }

    /// [`Self::for_batch`] from `alloc`'s slots, for a sphere `[x, y, z, r]` in model space, WoW
    /// axes.
    pub(crate) fn share_in(
        alloc: &std::sync::Mutex<SlotAlloc>,
        scope: LampScope,
        sphere: [f32; 4],
    ) -> Option<Self> {
        let [x, y, z, r] = sphere;
        let slot = lock(alloc).share((scope, sphere.map(f32::to_bits)))?;
        Some(Self {
            slot,
            sphere: wow_to_bevy([x, y, z]).extend(r),
        })
    }

    /// `tag` with this slot in its lamp field.
    pub fn tag(&self, tag: u32) -> u32 {
        crate::mesh_tag::with_wmo_lamp_slot(tag, self.slot)
    }
}

fn free_part_slot(mut world: DeferredWorld, ctx: HookContext) {
    let Some(&held) = world.get::<WmoLampSlot>(ctx.entity) else {
        return;
    };
    match world.get_resource_mut::<GroupLamps>() {
        Some(mut table) => {
            table.parts.remove(&ctx.entity);
            // The group's last batch empties the slot; until then the others keep it lit.
            let alloc = table.alloc;
            if lock(alloc).release(held.slot) {
                table.vacate(held.slot, LampKey::Part(held.slot));
                table.retiring.push(held.slot);
            }
        }
        None => {
            let mut alloc = lock(&SLOTS);
            if alloc.release(held.slot) {
                alloc.give_back(held.slot);
            }
        }
    }
}

/// Main world, after the lights' `GlobalTransform`s and [`super::LightDrawn`] are this frame's and
/// the retained pass has baked: frees the slots of regions gone, picks every receiver's lamps from
/// the scene's lamps and publishes the rows that moved.
#[allow(clippy::type_complexity)]
pub(crate) fn pick_group_lamps(
    mut lamps: ResMut<GroupLamps>,
    mut out: ResMut<GroupLampExtract>,
    gx: Option<Res<crate::static_gx::StaticGxHandle>>,
    steps: Option<Res<AnimateSteps>>,
    parts: Query<(Entity, &WmoLampSlot, Ref<GlobalTransform>)>,
    lights_q: Query<(
        Entity,
        &super::WorldPointLight,
        &GlobalTransform,
        Option<&super::LightDrawn>,
        Option<&crate::doodad_anim::LightAnimClock>,
        Option<&super::LightOwner>,
        Option<&super::ModelLightIndex>,
    )>,
    up: Climb,
) {
    if let Some(gx) = &gx {
        lamps.retain_regions(|e| gx.has_wmo_region(e));
    }
    // The entity path's batches, new or moved, set their group's sphere, the centre carried
    // through the batch's transform, which every batch sharing the slot has; the group's last one
    // gone left the slot in its hook.
    for (entity, held, gt) in &parts {
        let known = lamps.parts.get(&entity) == Some(&held.slot);
        if !known || gt.is_changed() {
            let centre = bevy_to_wow(gt.transform_point(held.sphere.truncate()));
            lamps.parts.insert(entity, held.slot);
            lamps.place(held.slot, LampKey::Part(held.slot), centre, held.sphere.w);
        }
    }
    // The scene's lamps by the packer's own test ([`super::global_light`]), without its camera
    // range or cap: a light its visibility hides is unlinked, as is one of a model not drawn.
    // Each is filed where this frame's model updates file it.
    let steps = steps.as_deref();
    lamps.update(
        lights_q
            .iter()
            .filter(|(_, _, _, drawn, clock, ..)| in_lamp_table(*drawn, *clock))
            .map(|(e, pl, gt, _, _, owner, index)| {
                let filing = filing_of(
                    e,
                    owner.and_then(|o| o.root),
                    index.map(|i| i.0),
                    steps,
                    &up,
                );
                (
                    e,
                    gt.translation(),
                    super::global_light::point_rgb(pl),
                    filing,
                )
            }),
    );
    let lamps = &mut *lamps;
    // The slots let go are zero in this frame's publish, so they may go out again.
    {
        let mut alloc = lock(lamps.alloc);
        for slot in lamps.retiring.drain(..) {
            alloc.give_back(slot);
        }
    }
    if lamps.dirty.is_empty() {
        return;
    }
    lamps.dirty.sort_unstable();
    lamps.dirty.dedup();
    let changes = lamps
        .dirty
        .drain(..)
        .map(|slot| (slot, lamps.rows[slot as usize]))
        .collect();
    out.changes = Arc::new(changes);
    out.seq = out.seq.wrapping_add(1);
}

/// Whether a lamp is in the scene's table this frame: shown by its visibility track
/// (`0x828aa8`) and, when gated, its model on the animate list (`0x81e548` disables a light whose
/// frame stamp is not this frame's). The packer's own test, without its camera range or cap.
fn in_lamp_table(
    drawn: Option<&super::LightDrawn>,
    clock: Option<&crate::doodad_anim::LightAnimClock>,
) -> bool {
    clock.is_none_or(|c| c.visible())
        && super::in_scene_table(drawn.is_some(), drawn.is_some_and(|d| d.0))
}

/// Byte offset of the group-lamp region in the shared light buffer, after the probe region.
pub fn region_offset() -> u64 {
    super::prop_probe_region_offset() + (super::PROBE_ROWS * super::MAX_PROP_PROBES * 16) as u64
}

/// The region's size (1 MiB).
pub fn region_bytes() -> u64 {
    (MAX_LAMP_SLOTS * LAMP_SLOT_ROWS * 16) as u64
}

/// Render world, in `PrepareResources`: writes each publish's slots, once, in runs of adjacent
/// slots. Rows published before the buffer exists wait in the mirror.
pub(super) fn upload_group_lamps(
    queue: Res<bevy::render::renderer::RenderQueue>,
    buffer: Option<Res<super::SharedLightBuffer>>,
    data: Option<Res<GroupLampExtract>>,
    mut seen: Local<u64>,
    mut waiting: Local<Vec<(u16, SlotRows)>>,
) {
    if let Some(data) = data {
        if data.seq != *seen {
            *seen = data.seq;
            waiting.extend(data.changes.iter().copied());
        }
    }
    let Some(buffer) = buffer else {
        return;
    };
    if waiting.is_empty() {
        return;
    }
    // The last write of a slot wins; then runs of adjacent slots go in one write each.
    let mut by_slot: Vec<(u16, SlotRows)> = Vec::with_capacity(waiting.len());
    waiting.reverse();
    waiting.sort_by_key(|(s, _)| *s);
    waiting.dedup_by_key(|(s, _)| *s);
    by_slot.append(&mut waiting);
    let mut run_start = 0;
    for k in 1..=by_slot.len() {
        if k == by_slot.len() || by_slot[k].0 != by_slot[k - 1].0 + 1 {
            let rows: Vec<SlotRows> = by_slot[run_start..k].iter().map(|(_, r)| *r).collect();
            queue.write_buffer(
                &buffer.0,
                region_offset() + u64::from(by_slot[run_start].0) * (LAMP_SLOT_ROWS * 16) as u64,
                bytemuck::cast_slice(&rows),
            );
            run_start = k;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{LightDrawn, LightOwner, ModelLightIndex};
    use super::*;

    /// A small xorshift, so the scenes are the same on every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn f(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * ((self.next() >> 40) as f32 / (1u64 << 24) as f32)
        }
        fn pick<T: Copy>(&mut self, of: &[T]) -> T {
            of[(self.next() % of.len() as u64) as usize]
        }
    }

    /// 12340's rule written plainly, for the identity tests: every lamp tested against the walk's
    /// modular ranges, the candidates ordered as the walk meets them (x cell, then y cell, then the
    /// cell's list, last filed first), each inserted before the first kept lamp not nearer and the
    /// set cut to four; a full set takes only a lamp nearer than its fourth.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    fn reference_pick(lamps: &[[f32; 3]], centre: [f32; 3], radius: f32) -> Kept {
        let (x0, x1) = walk_span(centre[0], radius);
        let (y0, y1) = walk_span(centre[1], radius);
        let rank = |first: usize, cell: usize| (cell + 64 - first) % 64;
        let mut cands: Vec<(usize, usize, std::cmp::Reverse<usize>)> = Vec::new();
        for (i, p) in lamps.iter().enumerate() {
            let (cx, cy) = (lamp_cell(p[0]), lamp_cell(p[1]));
            if rank(x0, cx) <= rank(x0, x1) && rank(y0, cy) <= rank(y0, y1) {
                cands.push((rank(x0, cx), rank(y0, cy), std::cmp::Reverse(i)));
            }
        }
        cands.sort();
        let mut kept: Vec<(u32, f32)> = Vec::new();
        for (_, _, std::cmp::Reverse(i)) in cands {
            let d2 = dist2(lamps[i], centre);
            if kept.len() == 4 && !(d2 < kept[3].1) {
                continue;
            }
            let at = kept.iter().take_while(|k| k.1 < d2).count();
            kept.insert(at, (i as u32, d2));
            kept.truncate(4);
        }
        let mut out = Kept {
            n: kept.len(),
            ..Kept::default()
        };
        for (k, (l, d)) in kept.into_iter().enumerate() {
            out.lamp[k] = l;
            out.d2[k] = d;
        }
        out
    }

    fn grid_pick(lamps: &[[f32; 3]], centre: [f32; 3], radius: f32) -> Kept {
        let mut grid = LampGrid::default();
        grid.rebuild(lamps);
        grid.pick(centre, radius)
    }

    /// A lamp's cell is `floor(v / 20) & 63`, negative coordinates included, and the grid repeats
    /// every 1,280 yards (`0x834c70`).
    #[test]
    fn a_lamp_files_in_its_20_yard_cell_modulo_64() {
        assert_eq!(lamp_cell(0.0), 0);
        assert_eq!(lamp_cell(19.99), 0);
        assert_eq!(lamp_cell(20.0), 1);
        assert_eq!(lamp_cell(-0.01), 63);
        assert_eq!(lamp_cell(-20.0), 63);
        assert_eq!(lamp_cell(-20.01), 62);
        assert_eq!(lamp_cell(1280.0), 0);
        assert_eq!(lamp_cell(2311.0), 115 & 63);
    }

    /// Past the integers `fistp` stores the integer indefinite, so +inf, a cell past 2⁶³, NaN and
    /// −inf all file in cell 0 (`0x834cf4`), and a walk from +inf starts and ends there
    /// (`0x81e460`); saturating, +inf would file in cell 63, out of a walk round the origin.
    #[test]
    fn a_lamp_past_the_integers_files_in_cell_0() {
        for v in [f32::INFINITY, 3.0e20, f32::NAN, f32::NEG_INFINITY, -3.0e20] {
            assert_eq!(lamp_cell(v), 0, "{v}");
        }
        assert_eq!(walk_span(f32::INFINITY, 0.0), (0, 0));
        let kept = grid_pick(&[[f32::INFINITY, 10.0, 0.0]], [10.0, 10.0, 0.0], 0.0);
        assert_eq!(kept.lamps(), &[0]);
    }

    /// The walk spans `floor((c − r)/20 − 0.5)` to `floor((c + r)/20 + 0.5)`: a model (radius 0)
    /// the two cells nearest its origin, a group the cells its sphere covers and half a cell more.
    #[test]
    fn the_walk_covers_the_sphere_and_half_a_cell() {
        // A model at 2311: floor(115.05) = 115 and floor(116.05) = 116.
        assert_eq!(walk_span(2311.0, 0.0), (115 & 63, 116 & 63));
        // At 2301 the nearer cell is below: floor(114.55) = 114, floor(115.55) = 115.
        assert_eq!(walk_span(2301.0, 0.0), (114 & 63, 115 & 63));
        // A group of 30 yards at 2311: floor(113.55) = 113 to floor(117.55) = 117.
        assert_eq!(walk_span(2311.0, 30.0), (113 & 63, 117 & 63));
        // Below zero the floor still rounds down: floor(−1.0 − 0.5) = −2 → 62.
        assert_eq!(walk_span(-20.0, 0.0), (62, 63));
    }

    /// Four lamps are kept, the nearest to the group's centre, nearest first, from every lamp in
    /// the cells and from none outside them, however near; there is no range.
    #[test]
    fn a_group_keeps_the_four_nearest_lamps_in_its_cells() {
        let c = [2311.0, -2505.0, 100.0];
        let lamps = [
            [2330.0, -2505.0, 100.0], // 19 yd
            [2316.0, -2505.0, 100.0], // 5 yd
            [2311.0, -2480.0, 100.0], // 25 yd
            [2311.0, -2505.0, 90.0],  // 10 yd, below: height is distance but not a cell
            [2311.0, -2505.0, 400.0], // 300 yd above, same cell: kept only if few are nearer
            [2290.0, -2505.0, 100.0], // 21 yd
            [2370.0, -2505.0, 100.0], // 59 yd, past the cells of a 30-yard group
        ];
        let kept = grid_pick(&lamps, c, 30.0);
        assert_eq!(kept.lamps(), &[1, 3, 0, 5]);
        assert_eq!(kept, reference_pick(&lamps, c, 30.0));
        // With three near ones only, the far one above is the fourth: no range test.
        let kept = grid_pick(&lamps[..5], c, 30.0);
        assert_eq!(kept.lamps(), &[1, 3, 0, 2]);
        let kept = grid_pick(&[lamps[1], lamps[4]], c, 30.0);
        assert_eq!(kept.lamps(), &[0, 1]);
        // The lamp at 59 yd is out of a 30-yard group's cells but in a 50-yard one's.
        assert_eq!(grid_pick(&[lamps[6]], c, 30.0).n, 0);
        assert_eq!(grid_pick(&[lamps[6]], c, 50.0).lamps(), &[0]);
    }

    /// A group without a lamp in its cells keeps none.
    #[test]
    fn a_group_with_no_lamp_in_its_cells_keeps_none() {
        let kept = grid_pick(&[[0.0, 0.0, 0.0]], [600.0, 600.0, 0.0], 50.0);
        assert_eq!(kept.n, 0);
        assert_eq!(grid_pick(&[], [0.0; 3], 400.0).n, 0);
    }

    /// The walk wraps at 64 cells: a lamp 1,280 yards off sits in a cell the group walks and is
    /// gathered, and a span of more than 64 cells visits only its remainder, so a lamp in the
    /// middle of a 700-yard group can be missed (`0x81e567`-`0x81e57e`).
    #[test]
    fn the_cell_walk_wraps_every_64_cells() {
        let c = [10.0, 10.0, 0.0];
        // 1,280 yards along x is the same cell.
        assert_eq!(grid_pick(&[[1290.0, 10.0, 0.0]], c, 0.0).lamps(), &[0]);
        // A radius of 700: x from floor(−34.5) = −35 → 29 to floor(36) = 36, a span of 72 cells,
        // so the walk visits 29..=36, eight cells; the cell of x = 10 (0) is not among them.
        assert_eq!(walk_span(10.0, 700.0), (29, 36));
        assert_eq!(axis_cells(29, 36).count(), 8);
        let near = [10.0, 10.0, 0.0];
        assert_eq!(grid_pick(&[near], c, 700.0).n, 0);
        assert_eq!(reference_pick(&[near], c, 700.0).n, 0);
        // A lamp in cell 30 on both axes is visited.
        assert_eq!(grid_pick(&[[610.0, 610.0, 0.0]], c, 700.0).lamps(), &[0]);
        // −32 to 31 is 64 cells, every one; −32 to 32 is 65, which wraps to one.
        let (f, l) = walk_span(0.0, 629.0);
        assert_eq!((f, l), (32, 31));
        assert_eq!(axis_cells(f, l).count(), 64);
        let (f, l) = walk_span(0.0, 630.0);
        assert_eq!((f, l), (32, 32));
        assert_eq!(axis_cells(f, l).count(), 1);
        assert_eq!(grid_pick(&[[300.0, 0.0, 0.0]], [0.0; 3], 629.0).n, 1);
        assert_eq!(grid_pick(&[[300.0, 0.0, 0.0]], [0.0; 3], 630.0).n, 0);
    }

    /// Ties: a lamp at the fourth's distance does not enter a full set, and one that equals a kept
    /// lamp goes in ahead of it; so the order the walk meets lamps decides, x cell first, then y
    /// cell, then the cell's list, the last filed first.
    #[test]
    fn ties_go_by_the_walks_order() {
        let c = [10.0, 10.0, 0.0];
        // Four lamps at 5 yd in four cells round the centre, and a fifth at 5 yd too.
        let lamps = [
            [15.0, 10.0, 0.0],  // cell (0, 0)
            [5.0, 10.0, 0.0],   // cell (0, 0)
            [10.0, 15.0, 0.0],  // cell (0, 0)
            [10.0, 10.0, 5.0],  // cell (0, 0)
            [10.0, 10.0, -5.0], // cell (0, 0)
        ];
        // One cell, filed 0..4, listed 4, 3, 2, 1, 0: each new equal goes first; 0 never enters.
        let kept = grid_pick(&lamps, c, 0.0);
        assert_eq!(kept.lamps(), &[1, 2, 3, 4]);
        assert_eq!(kept, reference_pick(&lamps, c, 0.0));
        // Across cells: x cell 0 is walked before x cell 1, whatever the filing order.
        let c = [20.0, 10.0, 0.0];
        let lamps = [
            [25.0, 10.0, 0.0], // x cell 1
            [15.0, 10.0, 0.0], // x cell 0
        ];
        let kept = grid_pick(&lamps, c, 0.0);
        // Met 1 then 0; 0 equals 1 and goes ahead of it.
        assert_eq!(kept.lamps(), &[0, 1]);
        assert_eq!(kept, reference_pick(&lamps, c, 0.0));
        // x is the outer loop: cell (x 0, y 1) is walked before cell (x 1, y 0).
        let c = [20.0, 20.0, 0.0];
        let lamps = [
            [25.0, 15.0, 0.0], // x cell 1, y cell 0
            [15.0, 25.0, 0.0], // x cell 0, y cell 1
        ];
        let kept = grid_pick(&lamps, c, 0.0);
        // Met 1 then 0, so 0 goes ahead; y outer would meet 0 first and keep [1, 0].
        assert_eq!(kept.lamps(), &[0, 1]);
        assert_eq!(kept, reference_pick(&lamps, c, 0.0));
    }

    /// The grid pick is the plain rule's, bit for bit, over random scenes: lamps scattered and
    /// clustered, many at equal distances (lattice points), spans that wrap and spans of more than
    /// 64 cells, receivers of every size from a model's 0 to a city group's 700 yards.
    #[test]
    fn the_grid_pick_is_the_plain_rule_on_random_scenes() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for scene in 0..300 {
            let n = rng.pick(&[0usize, 1, 3, 4, 5, 9, 40, 200, 600]);
            let lattice = scene % 3 == 0;
            let lamps: Vec<[f32; 3]> = (0..n)
                .map(|_| {
                    if lattice {
                        // Lattice points 5 yd apart: many lamps at exactly equal distances.
                        let q = |r: &mut Rng| (r.next() % 40) as f32 * 5.0 - 100.0;
                        [q(&mut rng), q(&mut rng), (rng.next() % 3) as f32 * 5.0]
                    } else {
                        [
                            rng.f(-3000.0, 3000.0),
                            rng.f(-3000.0, 3000.0),
                            rng.f(-50.0, 200.0),
                        ]
                    }
                })
                .collect();
            let mut grid = LampGrid::default();
            grid.rebuild(&lamps);
            for _ in 0..40 {
                let centre = if lattice {
                    let q = |r: &mut Rng| (r.next() % 40) as f32 * 5.0 - 100.0;
                    [q(&mut rng), q(&mut rng), 0.0]
                } else if n > 0 && rng.next().is_multiple_of(2) {
                    let l = lamps[(rng.next() % n as u64) as usize];
                    [l[0] + rng.f(-30.0, 30.0), l[1] + rng.f(-30.0, 30.0), l[2]]
                } else {
                    [rng.f(-3000.0, 3000.0), rng.f(-3000.0, 3000.0), 50.0]
                };
                let radius =
                    rng.pick(&[0.0, 0.0, 5.0, 19.9, 20.0, 37.5, 223.0, 392.0, 630.0, 700.0]);
                let got = grid.pick(centre, radius);
                let want = reference_pick(&lamps, centre, radius);
                assert_eq!(
                    got, want,
                    "scene {scene}: centre {centre:?} radius {radius}"
                );
            }
        }
    }

    fn e(i: u32) -> Entity {
        Entity::from_raw_u32(i + 1).expect("a valid index")
    }

    /// A table with slot numbers of its own, apart from the game's and the other tests'.
    fn table() -> GroupLamps {
        GroupLamps::for_tests()
    }

    /// A set step for tests: the culls' `k`th.
    fn step(k: i64) -> SetStep {
        use crate::scene_list::{LeftOut, LeftOutTie, MapLinkOrder};
        SetStep::LeftOut(LeftOut::Interior, 0, LeftOutTie::Interior(MapLinkOrder(k)))
    }

    /// A test lamp: its model (one of the incremental test's, or none on the list), whether it
    /// hangs on that model's attached child, and its light index.
    #[derive(Clone, Copy)]
    struct TestLamp {
        e: Entity,
        p: Vec3,
        rgb: [f32; 3],
        model: Option<usize>,
        child: bool,
        index: u16,
    }

    /// The table's incremental pick (only receivers whose cells a lamp entered, left, moved in or
    /// was filed anew in) is the full pick every frame, bit for bit, through lamps that come, go
    /// and move, receivers that come, go and move, colours that change without a move, and a set
    /// order that changes; half the lamps and receivers sit on a 5-yard lattice, so exact ties are
    /// common and the filing order decides them.
    #[test]
    fn the_incremental_pick_is_the_full_pick_every_frame() {
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        let mut table = table();
        let house = e(10_000);
        let models: Vec<Entity> = (0..40).map(|m| e(20_000 + m)).collect();
        let children: Vec<AttachSeq> = (0..40).map(|m| AttachSeq(30_000 + m)).collect();
        // Each model's place in the culls' set order.
        let mut set_at: Vec<i64> = (0..40).collect();
        let lattice = |rng: &mut Rng| {
            let q = |rng: &mut Rng| (rng.next() % 64) as f32 * 5.0 - 160.0;
            Vec3::new(q(&mut *rng), 10.0, q(&mut *rng))
        };
        let spot = |rng: &mut Rng| {
            if rng.next().is_multiple_of(2) {
                lattice(&mut *rng)
            } else {
                Vec3::new(rng.f(-800.0, 800.0), rng.f(0.0, 80.0), rng.f(-800.0, 800.0))
            }
        };
        let new_lamp = |rng: &mut Rng, i: u32| {
            let p = spot(&mut *rng);
            let rgb = [rng.f(0.0, 1.0), rng.f(0.0, 1.0), rng.f(0.0, 1.0)];
            let listed = !rng.next().is_multiple_of(8);
            let model = (rng.next() % 40) as usize;
            TestLamp {
                e: e(i),
                p,
                rgb,
                model: listed.then_some(model),
                child: rng.next().is_multiple_of(4),
                index: (rng.next() % 4) as u16,
            }
        };
        let filing = |l: &TestLamp, set_at: &[i64]| match l.model {
            Some(m) => Filing::new(
                Some((step(set_at[m]), models[m])),
                if l.child {
                    std::slice::from_ref(&children[m])
                } else {
                    &[]
                },
                Some(l.index),
                l.e,
            ),
            None => Filing::new(None, &[], Some(l.index), l.e),
        };
        let mut lamps: Vec<TestLamp> = (0..300).map(|i| new_lamp(&mut rng, i)).collect();
        let new_sphere = |rng: &mut Rng| {
            let r = rng.pick(&[0.0, 3.0, 12.0, 40.0, 223.0, 392.0, 700.0]);
            if rng.next().is_multiple_of(2) {
                // WoW (x, y) = Bevy (−z, −x): the lattice's points, at its lamps' height.
                let at = lattice(&mut *rng);
                [-at.z, -at.x, 10.0, r]
            } else {
                [rng.f(-800.0, 800.0), rng.f(-800.0, 800.0), 20.0, r]
            }
        };
        let mut spheres: Vec<(u16, [f32; 4])> =
            (0..120).map(|g| (g, new_sphere(&mut rng))).collect();
        let mut next_lamp = 300;
        let mut next_group = 120;
        for frame in 0..200 {
            // Lamps move (a carried torch), come and go; colours flicker in place.
            for _ in 0..(rng.next() % 6) {
                let k = (rng.next() % lamps.len() as u64) as usize;
                match rng.next() % 4 {
                    0 => {
                        lamps[k].p = if rng.next().is_multiple_of(2) {
                            lattice(&mut rng)
                        } else {
                            lamps[k].p + Vec3::new(rng.f(-3.0, 3.0), 0.0, rng.f(-3.0, 3.0))
                        }
                    }
                    1 => lamps[k].rgb = [rng.f(0.0, 1.0), 0.3, 0.2],
                    2 => {
                        lamps.swap_remove(k);
                    }
                    _ => {
                        lamps.push(new_lamp(&mut rng, next_lamp));
                        next_lamp += 1;
                    }
                }
            }
            // The culls set two models in each other's place; a lamp's model drops off the list
            // or comes back.
            if frame % 3 == 0 {
                let (a, b) = ((rng.next() % 40) as usize, (rng.next() % 40) as usize);
                set_at.swap(a, b);
            }
            if frame % 5 == 0 {
                let k = (rng.next() % lamps.len() as u64) as usize;
                lamps[k].model = match lamps[k].model {
                    Some(_) => None,
                    None => Some((rng.next() % 40) as usize),
                };
            }
            // Receivers move (a re-bake elsewhere), come and go.
            if frame % 7 == 0 {
                let k = (rng.next() % spheres.len() as u64) as usize;
                spheres[k].1[0] += rng.f(-20.0, 20.0);
            }
            if frame % 11 == 0 {
                spheres.swap_remove(0);
                spheres.push((next_group, new_sphere(&mut rng)));
                next_group += 1;
            }
            let slots = table.claim_region(house, &spheres);
            // Shuffled: the table's order is its own.
            let mut fed: Vec<(Entity, Vec3, [f32; 3], Filing)> = lamps
                .iter()
                .map(|l| (l.e, l.p, l.rgb, filing(l, &set_at)))
                .collect();
            for k in (1..fed.len()).rev() {
                fed.swap(k, (rng.next() % (k as u64 + 1)) as usize);
            }
            table.update(fed);
            // The full pick from scratch, the lamps filed as the frame's model updates file them.
            let mut sorted = lamps.clone();
            sorted.sort_by_key(|l| filing(l, &set_at));
            let wow: Vec<[f32; 3]> = sorted.iter().map(|l| bevy_to_wow(l.p)).collect();
            for &(group, [x, y, z, r]) in &spheres {
                let slot = slots[&group];
                let want = reference_pick(&wow, [x, y, z], r);
                let rows = table.rows[slot as usize];
                assert_eq!(rows[0][3], want.n as f32, "frame {frame} slot {slot}");
                for (k, &l) in want.lamps().iter().enumerate() {
                    let TestLamp { p, rgb, .. } = sorted[l as usize];
                    let w = if k == 0 { want.n as f32 } else { 0.0 };
                    assert_eq!(rows[2 * k], [p.x, p.y, p.z, w], "frame {frame} slot {slot}");
                    assert_eq!(rows[2 * k + 1], [rgb[0], rgb[1], rgb[2], 0.0]);
                }
                for k in want.n..4 {
                    assert_eq!(rows[2 * k + 1], [0.0; 4], "frame {frame} slot {slot}");
                }
            }
            assert_eq!(table.occupancy(), spheres.len());
        }
    }

    /// A slot a region loses is zeroed, so a batch a frame behind draws without lamps, and is
    /// handed out again; a re-baked region keeps the slots of the groups it still has, and its
    /// instance's end frees them all.
    #[test]
    fn a_region_keeps_its_slots_across_bakes_and_frees_them_dark() {
        let mut table = table();
        let house = e(7);
        let first = table.claim_region(
            house,
            &[(0, [0.0, 0.0, 0.0, 5.0]), (1, [9.0, 0.0, 0.0, 5.0])],
        );
        assert!(!first.values().any(|&s| s == 0), "slot 0 is no lamps");
        table.update([(
            e(2),
            Vec3::new(0.0, 0.0, -1.0),
            [1.0, 0.5, 0.25],
            Filing::unlisted(e(2)),
        )]);
        assert_eq!(table.rows[first[&0] as usize][0][3], 1.0);
        let again = table.claim_region(house, &[(1, [9.0, 0.0, 0.0, 5.0])]);
        assert_eq!(again[&1], first[&1]);
        assert_eq!(table.rows[first[&0] as usize], [[0.0; 4]; LAMP_SLOT_ROWS]);
        assert_eq!(table.occupancy(), 1);
        // Let go, the slot waits for the frame's publish of its zero rows before it goes out again.
        let other = table.claim_region(e(8), &[(4, [0.0; 4])]);
        assert_ne!(other[&4], first[&0], "a slot let go waits a frame");
        table.update([]);
        let mut alloc = lock(table.alloc);
        for slot in table.retiring.drain(..) {
            alloc.give_back(slot);
        }
        drop(alloc);
        let third = table.claim_region(e(9), &[(5, [0.0; 4])]);
        assert_eq!(third[&5], first[&0], "then it is reused");
        table.retain_regions(|i| i == e(8));
        assert_eq!(table.occupancy(), 1);
        table.retain_regions(|_| false);
        assert_eq!(table.occupancy(), 0);
    }

    /// An entity-path batch's slot: the pick system places it by its transform, moves it with
    /// it, and vacates it when the batch goes, though the slot is a newer batch's by then.
    #[test]
    fn an_entity_batch_is_placed_by_its_transform_and_vacated_when_gone() {
        let mut app = App::new();
        app.insert_resource(table())
            .init_resource::<GroupLampExtract>()
            .add_systems(Update, pick_group_lamps);
        let lamp = app
            .world_mut()
            .spawn((
                super::super::WorldPointLight {
                    color: [1.0, 1.0, 1.0],
                    intensity: 4.0 * std::f32::consts::PI,
                    range: 10.0,
                },
                GlobalTransform::from_translation(Vec3::new(-1.0, 0.0, -101.0)),
            ))
            .id();
        let held = WmoLampSlot {
            slot: 5,
            sphere: Vec4::new(0.0, 0.0, 0.0, 2.0),
        };
        // WoW (101, 0) is Bevy (0, 0, -101): a group 2 yards round there takes the lamp 1 yard off.
        let part = app
            .world_mut()
            .spawn((
                held,
                GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -101.0)),
            ))
            .id();
        app.update();
        let rows = |app: &App| app.world().resource::<GroupLamps>().rows[5];
        assert_eq!(rows(&app)[0], [-1.0, 0.0, -101.0, 1.0]);
        // Moved 500 yards off, it keeps none.
        app.world_mut()
            .entity_mut(part)
            .insert(GlobalTransform::from_translation(Vec3::new(
                0.0, 0.0, -601.0,
            )));
        app.update();
        assert_eq!(rows(&app)[0][3], 0.0);
        app.world_mut()
            .entity_mut(part)
            .insert(GlobalTransform::from_translation(Vec3::new(
                0.0, 0.0, -101.0,
            )));
        app.update();
        assert_eq!(rows(&app)[0][3], 1.0);
        let _ = lamp;
        app.world_mut().despawn(part);
        app.update();
        assert_eq!(rows(&app), [[0.0; 4]; LAMP_SLOT_ROWS]);
    }

    /// The near search's pick is the walk's, and both are the plain rule's, bit for bit, over
    /// random scenes: lamp clusters on a 5-yard lattice (exact ties), clusters scattered, lamps
    /// spread wider than the grid's 1,280 yards (aliased cells), lamps at the very same place
    /// (only the list order tells them apart), and in one scene of six a lamp at NaN, infinity or
    /// past the near search's limit, which leaves every pick to the walk; receivers from a model's
    /// 0 to 700 yards, whose walks wrap or visit only the remainder of their span.
    #[test]
    fn the_near_pick_is_the_walks_on_random_scenes() {
        let mut rng = Rng(0x517c_c1b7_2722_0a95);
        let (mut near, mut picks) = (0usize, 0usize);
        for scene in 0..240 {
            let kind = scene % 6;
            let clusters: Vec<[f32; 2]> = (0..rng.pick(&[1usize, 4, 12, 30]))
                .map(|_| [rng.f(-1500.0, 1500.0), rng.f(-1500.0, 1500.0)])
                .collect();
            let mut lamps: Vec<[f32; 3]> = Vec::new();
            for _ in 0..rng.pick(&[0usize, 3, 4, 5, 40, 300, 300, 1200, 1200]) {
                let c = clusters[(rng.next() % clusters.len() as u64) as usize];
                let p = match kind {
                    0 | 1 => {
                        let q = |r: &mut Rng| (r.next() % 16) as f32 * 5.0 - 40.0;
                        [
                            c[0].round() + q(&mut rng),
                            c[1].round() + q(&mut rng),
                            (rng.next() % 3) as f32 * 5.0,
                        ]
                    }
                    2 => [
                        rng.f(-3000.0, 3000.0),
                        rng.f(-3000.0, 3000.0),
                        rng.f(-50.0, 200.0),
                    ],
                    _ => [
                        c[0] + rng.f(-40.0, 40.0),
                        c[1] + rng.f(-40.0, 40.0),
                        rng.f(0.0, 30.0),
                    ],
                };
                lamps.push(p);
                if rng.next().is_multiple_of(16) {
                    lamps.push(p);
                }
            }
            if kind == 5 && !lamps.is_empty() {
                let k = (rng.next() % lamps.len() as u64) as usize;
                let axis = (rng.next() % 3) as usize;
                lamps[k][axis] = rng.pick(&[f32::NAN, f32::INFINITY, -2.0e6]);
            }
            // The plain rule's insertion scans from the front, which matches `Kept::offer` (12340's
            // scan from the back) only over ordered distances: with a NaN, the walk alone is the rule.
            let ordered = lamps.iter().all(|p| p.iter().all(|v| !v.is_nan()));
            let mut grid = LampGrid::default();
            grid.rebuild(&lamps);
            for _ in 0..60 {
                let centre = if !lamps.is_empty() && rng.next().is_multiple_of(2) {
                    let l = lamps[(rng.next() % lamps.len() as u64) as usize];
                    [l[0] + rng.f(-60.0, 60.0), l[1] + rng.f(-60.0, 60.0), 10.0]
                } else if rng.next().is_multiple_of(2) {
                    let c = clusters[(rng.next() % clusters.len() as u64) as usize];
                    [c[0].round(), c[1].round(), 5.0]
                } else {
                    [rng.f(-1500.0, 1500.0), rng.f(-1500.0, 1500.0), 20.0]
                };
                let radius = rng.pick(&[
                    0.0, 5.0, 20.0, 37.5, 60.0, 120.0, 223.0, 392.0, 510.0, 630.0, 700.0,
                ]);
                let at = format!("scene {scene}: centre {centre:?} radius {radius}");
                let walk = grid.pick_walk(centre, radius);
                if ordered {
                    assert_eq!(walk, reference_pick(&lamps, centre, radius), "{at}");
                }
                if let Some(kept) = grid.pick_near(centre, radius) {
                    assert_eq!(kept, walk, "near search, {at}");
                    near += 1;
                }
                assert_eq!(grid.pick(centre, radius), walk, "{at}");
                picks += 1;
            }
        }
        assert!(
            near * 10 > picks,
            "the near search ran for {near} of {picks} picks"
        );
    }

    /// The table, with its near search, its comparison of the cells that may have changed, its test
    /// of the lamps near a receiver and the rows it leaves where nothing they are made from changed,
    /// gives the plain rule's rows every frame, bit for bit, and queues for upload exactly the slots
    /// whose rows changed, as making every slot's rows every frame does: a city of lamp clusters,
    /// half on a 5-yard lattice (exact ties), lamps on three attached siblings of a model, groups
    /// up to 700 yards, torches carried, colours flickering, the culls' set order changing,
    /// siblings attached again, lamps coming, going and leaving the list, groups moving, and the
    /// lamps given in a new order only when they come or go.
    #[test]
    fn the_fast_table_is_the_plain_pick_on_a_city() {
        const MODELS: usize = 60;
        #[derive(Clone, Copy)]
        struct Lamp {
            e: Entity,
            p: Vec3,
            rgb: [f32; 3],
            model: Option<usize>,
            child: Option<usize>,
            index: u16,
        }
        let mut rng = Rng(0x6a09_e667_f3bc_c908);
        let mut table = table();
        let house = e(10_000);
        let models: Vec<Entity> = (0..MODELS as u32).map(|m| e(20_000 + m)).collect();
        // Each model's three attached children, by their attach stamps.
        let mut seqs: Vec<[u64; 3]> = (0..MODELS as u64)
            .map(|m| [3 * m + 1, 3 * m + 2, 3 * m + 3])
            .collect();
        let mut next_seq = 10_000;
        let mut set_at: Vec<i64> = (0..MODELS as i64).collect();
        let clusters: Vec<Vec3> = (0..24)
            .map(|_| {
                Vec3::new(
                    rng.f(-1400.0, 1400.0).round(),
                    10.0,
                    rng.f(-1400.0, 1400.0).round(),
                )
            })
            .collect();
        let spot = |rng: &mut Rng| {
            let c = clusters[(rng.next() % clusters.len() as u64) as usize];
            if rng.next().is_multiple_of(2) {
                let q = |r: &mut Rng| (r.next() % 17) as f32 * 5.0 - 40.0;
                c + Vec3::new(q(&mut *rng), 0.0, q(&mut *rng))
            } else {
                c + Vec3::new(rng.f(-40.0, 40.0), rng.f(0.0, 20.0), rng.f(-40.0, 40.0))
            }
        };
        let new_lamp = |rng: &mut Rng, i: u32| {
            let p = spot(&mut *rng);
            let rgb = [rng.f(0.0, 1.0), rng.f(0.0, 1.0), rng.f(0.0, 1.0)];
            let model =
                (!rng.next().is_multiple_of(10)).then(|| (rng.next() % MODELS as u64) as usize);
            let child = rng.next() % 5;
            Lamp {
                e: e(i),
                p,
                rgb,
                model,
                child: (child < 3).then_some(child as usize),
                index: (rng.next() % 4) as u16,
            }
        };
        let filing = |l: &Lamp, set_at: &[i64], seqs: &[[u64; 3]]| match l.model {
            Some(m) => {
                let path: Vec<AttachSeq> =
                    l.child.map(|c| AttachSeq(seqs[m][c])).into_iter().collect();
                Filing::new(
                    Some((step(set_at[m]), models[m])),
                    &path,
                    Some(l.index),
                    l.e,
                )
            }
            None => Filing::new(None, &[], Some(l.index), l.e),
        };
        let radii = [6.0, 15.0, 30.0, 60.0, 120.0, 250.0, 510.0, 700.0];
        let new_sphere = |rng: &mut Rng| {
            let r = rng.pick(&radii);
            let c = clusters[(rng.next() % clusters.len() as u64) as usize];
            // Half on the lattice, at its lamps' height: many lamps at equal distances.
            if rng.next().is_multiple_of(2) {
                let q = |r: &mut Rng| (r.next() % 17) as f32 * 5.0 - 40.0;
                let w = bevy_to_wow(c + Vec3::new(q(&mut *rng), 0.0, q(&mut *rng)));
                [w[0], w[1], w[2], r]
            } else {
                let w = bevy_to_wow(c + Vec3::new(rng.f(-50.0, 50.0), 0.0, rng.f(-50.0, 50.0)));
                [w[0], w[1], 20.0, r]
            }
        };
        let mut spheres: Vec<(u16, [f32; 4])> =
            (0..300).map(|g| (g, new_sphere(&mut rng))).collect();
        let mut lamps: Vec<Lamp> = (0..1500).map(|i| new_lamp(&mut rng, i)).collect();
        let mut next_lamp = 1500;
        let mut before: HashMap<u16, SlotRows> = HashMap::new();
        let bits = |r: &SlotRows| r.map(|row| row.map(f32::to_bits));
        let frames: u64 = 160;
        // A lamp sent past the near search's reach (NaN, +inf, 2e6 on one axis) and when it comes
        // back: its entity, its place, the frame.
        let mut odd: Option<(Entity, Vec3, u64)> = None;
        let (mut odd_frames, mut odd_picks) = (0u64, 0u64);
        for frame in 0..frames {
            for _ in 0..1 + rng.next() % 3 {
                let k = (rng.next() % lamps.len() as u64) as usize;
                lamps[k].p += Vec3::new(rng.f(-3.0, 3.0), 0.0, rng.f(-3.0, 3.0));
            }
            if frame.is_multiple_of(3) {
                for l in lamps.iter_mut() {
                    if rng.next().is_multiple_of(10) {
                        l.rgb[0] = rng.f(0.0, 1.0);
                    }
                }
            }
            if frame.is_multiple_of(4) {
                for at in set_at.iter_mut() {
                    if rng.next() % 10 < 3 {
                        *at = (rng.next() % 1000) as i64;
                    }
                }
            }
            if frame.is_multiple_of(6) {
                let m = (rng.next() % MODELS as u64) as usize;
                next_seq += 1;
                seqs[m][(rng.next() % 3) as usize] = next_seq;
            }
            if frame.is_multiple_of(13) {
                let k = (rng.next() % lamps.len() as u64) as usize;
                lamps[k].model = match lamps[k].model {
                    Some(_) => None,
                    None => Some((rng.next() % MODELS as u64) as usize),
                };
            }
            if frame.is_multiple_of(9) {
                let k = (rng.next() % spheres.len() as u64) as usize;
                spheres[k].1[0] += rng.f(-15.0, 15.0);
            }
            if frame.is_multiple_of(5) {
                if rng.next().is_multiple_of(2) {
                    let k = (rng.next() % lamps.len() as u64) as usize;
                    lamps.swap_remove(k);
                } else {
                    lamps.push(new_lamp(&mut rng, next_lamp));
                    next_lamp += 1;
                }
                for k in (1..lamps.len()).rev() {
                    lamps.swap(k, (rng.next() % (k as u64 + 1)) as usize);
                }
            }
            if let Some((who, at, until)) = odd {
                if frame >= until {
                    if let Some(l) = lamps.iter_mut().find(|l| l.e == who) {
                        l.p = at;
                    }
                    odd = None;
                }
            } else if frame.is_multiple_of(7) {
                let k = (rng.next() % lamps.len() as u64) as usize;
                odd = Some((lamps[k].e, lamps[k].p, frame + 1 + rng.next() % 3));
                lamps[k].p[(rng.next() % 3) as usize] = rng.pick(&[f32::NAN, f32::INFINITY, 2.0e6]);
            }
            let picks_before = table.picks;
            let slots = table.claim_region(house, &spheres);
            table.update(
                lamps
                    .iter()
                    .map(|l| (l.e, l.p, l.rgb, filing(l, &set_at, &seqs))),
            );
            let mut sorted = lamps.clone();
            sorted.sort_by_key(|l| filing(l, &set_at, &seqs));
            let wow: Vec<[f32; 3]> = sorted.iter().map(|l| bevy_to_wow(l.p)).collect();
            // With a lamp past the near search, the plain rule is the walk itself (the reference
            // is not 12340's for a NaN).
            let unbounded = odd.is_some();
            let mut walk = LampGrid::default();
            if unbounded {
                walk.rebuild(&wow);
                odd_frames += 1;
            }
            let mut changed = Vec::new();
            for &(group, [x, y, z, r]) in &spheres {
                let slot = slots[&group];
                let want = if unbounded {
                    walk.pick_walk([x, y, z], r)
                } else {
                    reference_pick(&wow, [x, y, z], r)
                };
                let mut rows: SlotRows = [[0.0; 4]; LAMP_SLOT_ROWS];
                for (k, &l) in want.lamps().iter().enumerate() {
                    let Lamp { p, rgb, .. } = sorted[l as usize];
                    rows[2 * k] = [p.x, p.y, p.z, 0.0];
                    rows[2 * k + 1] = [rgb[0], rgb[1], rgb[2], 0.0];
                }
                rows[0][3] = want.n as f32;
                assert_eq!(
                    bits(&table.rows[slot as usize]),
                    bits(&rows),
                    "frame {frame} slot {slot}"
                );
                let was = before
                    .insert(slot, rows)
                    .unwrap_or([[0.0; 4]; LAMP_SLOT_ROWS]);
                if bits(&was) != bits(&rows) {
                    changed.push(slot);
                }
            }
            changed.sort_unstable();
            let mut queued = std::mem::take(&mut table.dirty);
            queued.sort_unstable();
            queued.dedup();
            assert_eq!(
                queued, changed,
                "frame {frame}: the slots queued for upload"
            );
            if unbounded {
                odd_picks += table.picks - picks_before;
            }
        }
        assert!(
            odd_frames > 10,
            "{odd_frames} frames with a lamp past the near search"
        );
        // The shortcuts ran: most receivers were not picked again in most bounded frames.
        let all = (frames - odd_frames) * spheres.len() as u64;
        let picks = table.picks - odd_picks;
        assert!(
            picks * 4 < all * 3,
            "{picks} picks of {all} receiver frames"
        );
    }

    /// The pick's cost per frame in a city-like scene (`--ignored --nocapture`; dev is opt-level 3):
    /// lamps and WMO groups spread over a few tiles, groups up to Stormwind's 510-yard halls, the
    /// lamps given in entity order (`sorted`) or in a fixed other order, as a query over several
    /// archetypes gives them (`shuffled`). Per kind of frame the median and the longest of nine, in
    /// µs, and the slots queued for upload in brackets: a full pick from scratch (a zone load), a
    /// still frame, one torch carried a few yards, a fifth of the lamps' colours changed in place,
    /// and a fifth of the models set at new steps (the filing order changed, as when the camera
    /// turns). With `BENCH_DUMP` set it also appends every frame's queued slots and rows to that
    /// file.
    #[test]
    #[ignore = "a timing, not a check"]
    fn bench_city_pick() {
        const REPS: usize = 9;
        type Fed = (Entity, Vec3, [f32; 3], Filing);
        for shuffled in [false, true] {
            for (n_lamps, n_groups) in [(500u32, 300u16), (2000, 1000), (4000, 2500)] {
                let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
                // Four lamps a model, each model set at its own step.
                let filed = |i: u32, set: i64| {
                    Filing::new(
                        Some((step(set), e(2_000_000 + i / 4))),
                        &[],
                        Some((i % 4) as u16),
                        e(i),
                    )
                };
                let mut lamps: Vec<(u32, Fed)> = (0..n_lamps)
                    .map(|i| {
                        let p =
                            Vec3::new(rng.f(-900.0, 900.0), rng.f(0.0, 60.0), rng.f(-900.0, 900.0));
                        (i, (e(i), p, [1.0, 0.8, 0.5], filed(i, i64::from(i / 4))))
                    })
                    .collect();
                let spheres: Vec<(u16, [f32; 4])> = (0..n_groups)
                    .map(|g| {
                        let r = rng.pick(&[6.0, 15.0, 30.0, 60.0, 120.0, 250.0, 510.0]);
                        (g, [rng.f(-900.0, 900.0), rng.f(-900.0, 900.0), 20.0, r])
                    })
                    .collect();
                if shuffled {
                    let mut order = Rng(0x2545_f491_4f6c_dd1d);
                    for k in (1..lamps.len()).rev() {
                        lamps.swap(k, (order.next() % (k as u64 + 1)) as usize);
                    }
                }
                let time = |table: &mut GroupLamps, lamps: &[(u32, Fed)]| {
                    let t = std::time::Instant::now();
                    table.update(lamps.iter().map(|l| l.1));
                    let us = t.elapsed().as_secs_f64() * 1e6;
                    let rows = table.dirty.len();
                    // `BENCH_DUMP`: each frame's queued slots in order with their rows, bit for
                    // bit, outside the timing, so that the old and the new table can be compared.
                    if let Some(path) = std::env::var_os("BENCH_DUMP") {
                        use std::io::Write;
                        let mut out = u16::MAX.to_le_bytes().to_vec();
                        for &slot in &table.dirty {
                            out.extend_from_slice(&slot.to_le_bytes());
                            for v in table.rows[slot as usize].iter().flatten() {
                                out.extend_from_slice(&v.to_bits().to_le_bytes());
                            }
                        }
                        std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(path)
                            .and_then(|mut f| f.write_all(&out))
                            .expect("the bench dump");
                    }
                    table.dirty.clear();
                    (us, rows)
                };
                let sum = |mut v: Vec<(f64, usize)>| {
                    let rows = v.last().map_or(0, |l| l.1);
                    v.sort_by(|a, b| a.0.total_cmp(&b.0));
                    format!("{:.0}/{:.0} ({rows})", v[v.len() / 2].0, v[v.len() - 1].0)
                };
                let full = sum((0..REPS)
                    .map(|_| {
                        let mut t = table();
                        t.claim_region(e(1_000_000), &spheres);
                        time(&mut t, &lamps)
                    })
                    .collect());
                let mut table = table();
                table.claim_region(e(1_000_000), &spheres);
                time(&mut table, &lamps);
                let still = sum((0..REPS).map(|_| time(&mut table, &lamps)).collect());
                let torch_at = lamps.iter().position(|l| l.0 == 7).expect("lamp 7");
                let torch = sum((0..REPS)
                    .map(|_| {
                        lamps[torch_at].1 .1 += Vec3::new(2.0, 0.0, 1.0);
                        time(&mut table, &lamps)
                    })
                    .collect());
                let flicker = sum((0..REPS)
                    .map(|_| {
                        for l in lamps.iter_mut().step_by(5) {
                            l.1 .2[0] *= 0.9;
                        }
                        time(&mut table, &lamps)
                    })
                    .collect());
                // The culls set a fifth of the models at new steps (the camera turned), and back.
                let reorder = sum((0..REPS)
                    .map(|rep| {
                        for (i, l) in lamps.iter_mut() {
                            let model = *i / 4;
                            if model.is_multiple_of(5) {
                                let set = i64::from(model);
                                l.3 = filed(*i, if rep.is_multiple_of(2) { -set } else { set });
                            }
                        }
                        time(&mut table, &lamps)
                    })
                    .collect());
                eprintln!(
                    "{} {n_lamps} lamps, {n_groups} groups: full {full} us, still {still}, torch \
                     {torch}, flicker {flicker}, reorder {reorder}",
                    if shuffled { "shuffled" } else { "sorted" },
                );
            }
        }
    }

    /// An app running the pick after this frame's culls, as the game does.
    fn pick_app() -> App {
        let mut app = App::new();
        app.insert_resource(table())
            .init_resource::<GroupLampExtract>()
            .init_resource::<AnimateSteps>()
            .add_systems(Update, pick_group_lamps);
        app
    }

    /// A lamp at WoW `at`.
    fn lamp_at(at: [f32; 3]) -> (super::super::WorldPointLight, GlobalTransform) {
        (
            crate::terrain_stream::point_light([1.0; 3], 1.0),
            GlobalTransform::from_translation(wow_to_bevy(at)),
        )
    }

    /// An entity-path batch holding `slot`, its group round WoW `centre` with `radius`.
    fn batch_at(app: &mut App, slot: u16, centre: [f32; 3], radius: f32) -> Entity {
        app.world_mut()
            .spawn((
                WmoLampSlot {
                    slot,
                    sphere: Vec4::new(0.0, 0.0, 0.0, radius),
                },
                GlobalTransform::from_translation(wow_to_bevy(centre)),
            ))
            .id()
    }

    /// The WoW positions of the lamps `slot` keeps, in the order kept.
    fn kept_at(app: &App, slot: u16) -> Vec<[f32; 3]> {
        let rows = app.world().resource::<GroupLamps>().rows[slot as usize];
        (0..rows[0][3] as usize)
            .map(|k| bevy_to_wow(Vec3::from_slice(&rows[2 * k][..3])))
            .collect()
    }

    /// Five lamps 5 yards from a group's centre, all in its one cell.
    const EQUAL: [[f32; 3]; 5] = [
        [15.0, 10.0, 0.0],
        [5.0, 10.0, 0.0],
        [10.0, 15.0, 0.0],
        [10.0, 10.0, 5.0],
        [10.0, 10.0, -5.0],
    ];

    /// Exact ties go by the frame's model updates (`0x821bee`-`0x821c07`, `0x828a90`): the animate
    /// walks the list from its head, the reverse of the culls' set order, and each update files
    /// its lights at the head of their cells, so a cell offers first the lamps of the model the
    /// culls set first. Of five lamps at one distance the first four offered are kept, each in
    /// ahead of the equal ones before it (`0x834f60`); set the models the other way round and the
    /// other four are, the lamps not having moved.
    #[test]
    fn ties_go_by_the_culls_set_order() {
        let mut app = pick_app();
        let models: Vec<Entity> = (0..5).map(|_| app.world_mut().spawn_empty().id()).collect();
        for (&at, &model) in EQUAL.iter().zip(&models) {
            app.world_mut().spawn((
                lamp_at(at),
                LightOwner::carried(model),
                LightDrawn(true),
                ModelLightIndex(0),
            ));
        }
        batch_at(&mut app, 3, [10.0, 10.0, 0.0], 0.0);
        let set_in = |app: &mut App, order: [usize; 5]| {
            let mut steps = app.world_mut().resource_mut::<AnimateSteps>();
            steps.clear();
            for (k, m) in order.into_iter().enumerate() {
                steps.link(models[m], step(k as i64));
            }
        };
        // Set 0 first: offered 0, 1, 2, 3, 4; 4 equals the fourth and stays out.
        set_in(&mut app, [0, 1, 2, 3, 4]);
        app.update();
        assert_eq!(kept_at(&app, 3), [EQUAL[3], EQUAL[2], EQUAL[1], EQUAL[0]]);
        // Set 4 first: offered 4, 3, 2, 1, 0.
        set_in(&mut app, [4, 3, 2, 1, 0]);
        app.update();
        assert_eq!(kept_at(&app, 3), [EQUAL[1], EQUAL[2], EQUAL[3], EQUAL[4]]);
    }

    /// Within one model's update its own lights file in index order, then its attached children's
    /// (`0x828a90`-`0x828bae`, then `0x828f30`-`0x828f68`), so a cell offers a child's lamp first
    /// and then the model's own from the highest index; a lamp of no model on the list (an ungated
    /// one, which 12340's table never holds) files before them all and is offered last. A carried
    /// lamp finds its model through its joint and the model it hangs on through `ParentModel`.
    #[test]
    fn a_models_lamps_file_by_index_after_its_childrens() {
        let mut app = pick_app();
        let model = app.world_mut().spawn_empty().id();
        let child = app
            .world_mut()
            .spawn(crate::model_fade::ParentModel(model))
            .id();
        let joint = app.world_mut().spawn(ChildOf(child)).id();
        app.world_mut()
            .resource_mut::<AnimateSteps>()
            .link(model, step(0));
        for (index, &at) in EQUAL[..3].iter().enumerate() {
            app.world_mut().spawn((
                lamp_at(at),
                LightOwner::carried(model),
                LightDrawn(true),
                ModelLightIndex(index as u16),
            ));
        }
        // The child's torch, on its joint, ungated as a carried light is.
        app.world_mut()
            .spawn((lamp_at(EQUAL[3]), ModelLightIndex(0), ChildOf(joint)));
        // A lamp of nothing on the list.
        app.world_mut().spawn(lamp_at(EQUAL[4]));
        batch_at(&mut app, 3, [10.0, 10.0, 0.0], 0.0);
        app.update();
        // Offered: the child's, then 2, 1, 0, then the unlisted one, which equals the fourth.
        assert_eq!(kept_at(&app, 3), [EQUAL[0], EQUAL[1], EQUAL[2], EQUAL[3]]);
    }

    /// Two models attached to one parent file the last attached first: the attach head-links the
    /// child into the parent's list (`0x8316d9`-`0x8316ea`), and the update walks that list from
    /// its head (`0x828f30`-`0x828f68`), so a cell offers the earlier attached one's lamps first.
    /// Attaching it again puts it at the head, and its lamps are offered last.
    #[test]
    fn the_last_attached_sibling_files_first() {
        let mut app = pick_app();
        let model = app.world_mut().spawn_empty().id();
        // Attached in entity order, so that entity order would file the first one first.
        let first = app
            .world_mut()
            .spawn(crate::model_fade::ParentModel(model))
            .id();
        let second = app
            .world_mut()
            .spawn(crate::model_fade::ParentModel(model))
            .id();
        app.world_mut()
            .resource_mut::<AnimateSteps>()
            .link(model, step(0));
        for (child, lamps) in [(first, &EQUAL[..2]), (second, &EQUAL[2..])] {
            for (index, &at) in lamps.iter().enumerate() {
                app.world_mut().spawn((
                    lamp_at(at),
                    LightOwner::carried(child),
                    LightDrawn(true),
                    ModelLightIndex(index as u16),
                ));
            }
        }
        batch_at(&mut app, 3, [10.0, 10.0, 0.0], 0.0);
        app.update();
        // Offered: the first's 1, 0, then the second's 4, 3; its 2 equals the fourth.
        assert_eq!(kept_at(&app, 3), [EQUAL[3], EQUAL[4], EQUAL[0], EQUAL[1]]);
        // Attached again, the first is now the last attached: the second's 4, 3, 2, then 1.
        app.world_mut()
            .entity_mut(first)
            .insert(crate::model_fade::ParentModel(model));
        app.update();
        assert_eq!(kept_at(&app, 3), [EQUAL[1], EQUAL[2], EQUAL[3], EQUAL[4]]);
    }

    /// Only the lamps in the scene's table this frame are picked: one its visibility track hides
    /// (`0x828aa8`) and one whose model is off the animate list (`0x81e548`) are not, however near;
    /// an ungated one and a drawn one are.
    #[test]
    fn only_the_lamps_in_the_scene_table_are_picked() {
        let mut app = pick_app();
        let dark = crate::doodad_anim::LightAnimClock::new(
            Arc::new(benilla_formats::LightAnim::with_slot_visibility(
                &[false],
                benilla_formats::LightSample {
                    visible: false,
                    diffuse_color: [1.0; 3],
                    diffuse_intensity: 1.0,
                },
            )),
            None,
        );
        assert!(!dark.visible());
        app.world_mut().spawn(lamp_at([11.0, 10.0, 0.0]));
        app.world_mut()
            .spawn((lamp_at([12.0, 10.0, 0.0]), LightDrawn(false)));
        app.world_mut()
            .spawn((lamp_at([13.0, 10.0, 0.0]), LightDrawn(true)));
        app.world_mut().spawn((lamp_at([14.0, 10.0, 0.0]), dark));
        batch_at(&mut app, 3, [10.0, 10.0, 0.0], 0.0);
        app.update();
        assert_eq!(kept_at(&app, 3), [[11.0, 10.0, 0.0], [13.0, 10.0, 0.0]]);
    }

    /// The entity path holds one slot per live group, not per batch, as 12340 builds one light
    /// set per group it draws (`0x7964a0`): 9,600 batches of 1,200 groups, past the table's 8,191
    /// slots, all take their group's slot and their group's four, the scopes kept apart; the
    /// group's slot stays lit until its last batch goes, and is then emptied.
    #[test]
    fn a_groups_batches_share_its_slot_past_8192_batches() {
        const GROUPS: u32 = 1200;
        const BATCHES: u32 = 8;
        const _: () = assert!((GROUPS * BATCHES) as usize > MAX_LAMP_SLOTS);
        let mut app = pick_app();
        let alloc = app.world().resource::<GroupLamps>().alloc;
        let centre = |g: u32| {
            [
                (g % 40) as f32 * 30.0 + 5.0,
                (g / 40) as f32 * 30.0 + 5.0,
                0.0,
            ]
        };
        // A lamp a yard or three off each group's centre.
        let lamps: Vec<(Entity, [f32; 3])> = (0..GROUPS)
            .map(|g| {
                let [x, y, z] = centre(g);
                let at = [x + 1.0 + (g % 3) as f32, y, z];
                (app.world_mut().spawn(lamp_at(at)).id(), at)
            })
            .collect();
        // Half the groups spawned by the streamer, half under a display's entity, each batch at
        // its group's transform.
        let mut batches: Vec<(u32, Entity, u16)> = Vec::new();
        for g in 0..GROUPS {
            let scope = if g % 2 == 0 {
                LampScope::Spawn(u64::from(g) + 1)
            } else {
                LampScope::Under(e(50_000 + g))
            };
            for _ in 0..BATCHES {
                let held = WmoLampSlot::share_in(alloc, scope, [0.0, 0.0, 0.0, 10.0])
                    .expect("a slot for every group");
                let at = GlobalTransform::from_translation(wow_to_bevy(centre(g)));
                let batch = app.world_mut().spawn((held, at)).id();
                batches.push((g, batch, held.slot));
            }
        }
        app.update();
        let slot_of = |g: u32| batches[(g * BATCHES) as usize].2;
        let mut slots: Vec<u16> = (0..GROUPS).map(slot_of).collect();
        for &(g, _, slot) in &batches {
            assert_eq!(slot, slot_of(g), "group {g}: one slot for all its batches");
        }
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), GROUPS as usize, "a slot per group");
        assert_eq!(
            app.world().resource::<GroupLamps>().occupancy(),
            GROUPS as usize
        );
        // Every group keeps the plain rule's four, the lamps filed as the pick files them: none
        // is on the list, so by entity.
        let mut filed = lamps.clone();
        filed.sort_by_key(|&(l, _)| Filing::unlisted(l));
        let wow: Vec<[f32; 3]> = filed.iter().map(|&(_, at)| at).collect();
        for g in 0..GROUPS {
            let want: Vec<[f32; 3]> = reference_pick(&wow, centre(g), 10.0)
                .lamps()
                .iter()
                .map(|&l| wow[l as usize])
                .collect();
            assert_eq!(kept_at(&app, slot_of(g)), want, "group {g}");
        }
        // Group 0 keeps its lamps while one batch holds the slot, and loses them with the last.
        let held: Vec<Entity> = batches[..BATCHES as usize].iter().map(|b| b.1).collect();
        let lit = kept_at(&app, slot_of(0));
        assert!(!lit.is_empty());
        for &batch in &held[1..] {
            app.world_mut().despawn(batch);
        }
        app.update();
        assert_eq!(kept_at(&app, slot_of(0)), lit);
        app.world_mut().despawn(held[0]);
        app.update();
        let rows = app.world().resource::<GroupLamps>().rows[slot_of(0) as usize];
        assert_eq!(rows, [[0.0; 4]; LAMP_SLOT_ROWS]);
        assert_eq!(
            app.world().resource::<GroupLamps>().occupancy(),
            GROUPS as usize - 1
        );
    }

    /// When every slot holds a live group, a new group gets none (it draws without lamps, warned)
    /// while the batches of a group already in still share its slot; a slot let go goes out again.
    #[test]
    fn a_full_table_turns_away_only_new_groups() {
        let alloc: &'static std::sync::Mutex<SlotAlloc> =
            Box::leak(Box::new(std::sync::Mutex::new(SlotAlloc::new())));
        let sphere = |g: usize| [g as f32, 0.0, 0.0, 1.0];
        let scope = LampScope::Spawn(1);
        let first = WmoLampSlot::share_in(alloc, scope, sphere(0)).expect("a slot");
        for g in 1..MAX_LAMP_SLOTS - 1 {
            assert!(
                WmoLampSlot::share_in(alloc, scope, sphere(g)).is_some(),
                "{g}"
            );
        }
        assert!(WmoLampSlot::share_in(alloc, scope, sphere(MAX_LAMP_SLOTS)).is_none());
        let again = WmoLampSlot::share_in(alloc, scope, sphere(0)).expect("shared");
        assert_eq!(again.slot, first.slot);
        // Both batches of group 0 let go: only the second empties the slot.
        assert!(!lock(alloc).release(first.slot));
        assert!(lock(alloc).release(first.slot));
        lock(alloc).give_back(first.slot);
        let next = WmoLampSlot::share_in(alloc, scope, sphere(MAX_LAMP_SLOTS)).expect("reused");
        assert_eq!(next.slot, first.slot);
    }

    /// The slot each shader reads is the one its spawner writes: the entity path's `MeshTag` bits
    /// 6..=18 ([`crate::mesh_tag::with_wmo_lamp_slot`]) under every other field and flag, and the
    /// retained pass's record bits 1..=13 beside the kill and fog bits. The shaders' own
    /// expressions, folded by naga.
    #[test]
    fn the_shaders_read_the_slot_their_spawners_write() {
        let expr_after = |src: &str, head: &str, end: &str| {
            let at = src.find(head).unwrap_or_else(|| panic!("no {head}")) + head.len();
            src[at..at + src[at..].find(end).expect("its end")].to_string()
        };
        let holds = |m: String| wgpu::naga::front::wgsl::parse_str(&m).is_ok();
        // wow_model.wgsl: the vertex stage's slot, and that it is the one the sum reads.
        let model = SHADERS[0].1;
        let read = expr_after(model, "let lamp_slot = ", ";")
            .replace("mesh_functions::get_tag(vertex.instance_index)", "TAG");
        assert!(model.contains(
            "point_lit = wmo_lamp_sum(out.world_position.xyz, out.world_normal, lamp_slot);"
        ));
        for slot in [1u16, 2, 0x155, 0xaaa, 4321, 8191] {
            for under in [
                0,
                crate::mesh_tag::spawn_tag(0x7ff, 0.0),
                crate::mesh_tag::spawn_tag(5, 0.5)
                    | crate::mesh_tag::HIGHLIGHT_BIT
                    | crate::mesh_tag::INTERIOR_FOG_BIT,
            ] {
                let tag = crate::mesh_tag::with_wmo_lamp_slot(under, slot);
                let m = |test: &str| {
                    format!("const TAG = {tag}u;\nconst_assert (({read}) {test} {slot}u);\n")
                };
                assert!(
                    holds(m("==")) && !holds(m("!=")),
                    "tag {tag:#x}: not slot {slot}"
                );
            }
        }
        // static_gx.wgsl: the vertex stage's slot from the item's record.
        let gx = SHADERS[1].1;
        let read = expr_after(gx, "point_lit = wmo_lamp_sum(world, v.normal, ", ");")
            .replace("rec.w", "W");
        for slot in [1u16, 2, 0x155, 0xaaa, 4321, 8191] {
            for kill in [0, 1] {
                let w =
                    crate::static_gx::record_flags(kill, slot) | crate::static_gx::RECORD_FOG_BIT;
                let m = |test: &str| {
                    format!("const W = {w}u;\nconst_assert (({read}) {test} {slot}u);\n")
                };
                assert!(
                    holds(m("==")) && !holds(m("!=")),
                    "record {w:#x}: not slot {slot}"
                );
            }
        }
    }

    /// Replaces each whole-word `from` in `src` with `to`.
    fn replace_word(src: &str, from: &str, to: &str) -> String {
        let is_id = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let mut out = String::new();
        let mut rest = src;
        while let Some(at) = rest.find(from) {
            let before = rest[..at]
                .chars()
                .next_back()
                .or_else(|| out.chars().next_back());
            let after = rest[at + from.len()..].chars().next();
            out += &rest[..at];
            out += if before.is_some_and(is_id) || after.is_some_and(is_id) {
                from
            } else {
                to
            };
            rest = &rest[at + from.len()..];
        }
        out + rest
    }

    /// The arguments of the call whose `(` is at `open` in `src`, split at its top-level commas,
    /// and the index past its `)`.
    fn call_args(src: &str, open: usize) -> (Vec<String>, usize) {
        let (mut depth, mut args, mut arg) = (0, Vec::new(), String::new());
        for (i, c) in src[open..].char_indices() {
            match c {
                '(' => {
                    depth += 1;
                    if depth == 1 {
                        continue;
                    }
                }
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        args.push(arg.trim().to_string());
                        return (args, open + i + 1);
                    }
                }
                ',' if depth == 1 => {
                    args.push(std::mem::take(&mut arg).trim().to_string());
                    continue;
                }
                _ => {}
            }
            arg.push(c);
        }
        panic!("unclosed call in {src}");
    }

    /// `length(a)` and `dot(a, b)` written out as WGSL defines them for a `vec3`, as naga folds
    /// neither: `sqrt(dot(a, a))` and `a.x·b.x + a.y·b.y + a.z·b.z`.
    fn expand_vector_builtins(src: &str) -> String {
        let mut s = src.to_string();
        type Builtin = (&'static str, fn(&[String]) -> String);
        let builtins: [Builtin; 2] = [
            ("length", |a| format!("sqrt(dot({0}, {0}))", a[0])),
            ("dot", |a| {
                let (x, y) = (&a[0], &a[1]);
                format!("(({x}).x * ({y}).x + ({x}).y * ({y}).y + ({x}).z * ({y}).z)")
            }),
        ];
        for (name, write) in builtins {
            let call = format!("{name}(");
            while let Some(at) = s.find(&call) {
                let prev = s[..at].chars().next_back();
                assert!(
                    !prev.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_'),
                    "{name} inside a name: {s}"
                );
                let (args, end) = call_args(&s, at + name.len());
                s = format!("{}{}{}", &s[..at], write(&args), &s[end..]);
            }
        }
        s
    }

    /// Laps of the unrolled sum: past the count cap of four, so a missing cap shows.
    const SUM_LAPS: usize = 6;

    /// Whether the shipped `wmo_lamp_sum` gives `want` at `p` with normal `n` for `slot`, its rows
    /// `rows` (four slots): its statements made constants, its loop unrolled [`SUM_LAPS`] times
    /// with each lap's term taken only below the count (`select`), `length` and `dot` written out.
    fn lamp_sum_is(
        src: &str,
        rows: &[[f32; 4]; 32],
        p: [f32; 3],
        n: [f32; 3],
        slot: u32,
        want: [f32; 3],
    ) -> bool {
        let body = body_of(src, "wmo_lamp_sum").replace("wow_light.wmo_lamps", "ROWS");
        let head = "for (var s = 0u; s < count; s = s + 1u) {\n";
        let at = body.find(head).expect("the loop");
        let close = at + body[at..].find("\n    }\n").expect("the loop's end");
        let (before, inner, after) = (
            &body[..at],
            &body[at + head.len()..close],
            &body[close + 7..],
        );
        let mut m = format!(
            concat!(
                "const ROWS = array<vec4<f32>, 32>({});\n",
                "const P = vec3<f32>({:?}, {:?}, {:?});\n",
                "const N = vec3<f32>({:?}, {:?}, {:?});\n",
                "const slot = {}u;\n",
            ),
            rows.iter()
                .map(|r| format!("vec4<f32>({:?}, {:?}, {:?}, {:?})", r[0], r[1], r[2], r[3]))
                .collect::<Vec<_>>()
                .join(", "),
            p[0],
            p[1],
            p[2],
            n[0],
            n[1],
            n[2],
            slot,
        );
        for line in before.lines().map(str::trim).filter(|l| !l.is_empty()) {
            m += &format!(
                "{}\n",
                line.replace("let ", "const ")
                    .replace("var sum = ", "const sum_0 = ")
            );
        }
        let lets: Vec<String> = inner
            .lines()
            .filter_map(|l| {
                l.trim()
                    .strip_prefix("let ")?
                    .split(' ')
                    .next()
                    .map(String::from)
            })
            .collect();
        for k in 0..SUM_LAPS {
            for line in inner.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let mut line = replace_word(line, "s", &format!("{k}u"));
                for name in &lets {
                    line = replace_word(&line, name, &format!("{name}_{k}"));
                }
                if let Some(rest) = line.strip_prefix("let ") {
                    m += &format!("const {rest}\n");
                } else if let Some(term) = line
                    .strip_prefix("sum += ")
                    .and_then(|t| t.strip_suffix(';'))
                {
                    m += &format!(
                        "const sum_{} = sum_{k} + select(vec3<f32>(0.0), {term}, {k}u < count);\n",
                        k + 1
                    );
                } else {
                    panic!("a statement the unroll does not know: {line}");
                }
            }
        }
        assert_eq!(after.trim(), "return sum;");
        m += &format!("const got = sum_{SUM_LAPS};\n");
        let m = expand_vector_builtins(&m);
        let want = format!("vec3<f32>({:?}, {:?}, {:?})", want[0], want[1], want[2]);
        let holds = |test: String| {
            wgpu::naga::front::wgsl::parse_str(&format!("{m}const_assert {test};\n")).is_ok()
        };
        let near = format!("all(abs(got - {want}) < vec3<f32>(1e-5))");
        let yes = holds(near.clone());
        assert!(
            yes != holds(format!("!{near}")),
            "not a constant any more:\n{m}"
        );
        yes
    }

    /// `wmo_lamp_sum`'s values, both shaders: the slot's first row's `w` is the count, at most
    /// four; each lamp is a position row then a colour row; it falls off as
    /// `1/(0.7·d + 0.03·d²)` and lights by the clamped `N·L̂`, diffuse only (`0x834a81`,
    /// `MapObj(U)Diffuse_T1.bls`: c17-c27).
    #[test]
    fn the_lamp_sum_lights_by_the_slots_rows() {
        let p = [0.25, 0.5, 0.125];
        let n = [0.0, 1.0, 0.0];
        // A lamp `at` with colour `rgb`: what it gives at `p`.
        let term = |at: [f32; 3], rgb: [f32; 3]| {
            let l = [at[0] - p[0], at[1] - p[1], at[2] - p[2]].map(f64::from);
            let d = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
            let atten = 1.0 / (0.7 * d + 0.03 * d * d);
            let nl = (l[1] / d).max(0.0);
            rgb.map(|c| f64::from(c) * atten * nl)
        };
        let add = |a: [f64; 3], b: [f64; 3]| [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
        let lamps: [([f32; 3], [f32; 3]); 6] = [
            ([0.25, 4.5, 0.125], [1.0, 0.5, 0.25]), // 4 yd straight above
            ([3.25, 0.5, 4.125], [0.5, 0.5, 1.0]),  // level: N·L = 0
            ([0.25, -2.5, 0.125], [1.0, 1.0, 1.0]), // below: clamped to 0
            ([2.25, 2.5, 1.125], [0.25, 0.75, 0.5]),
            ([0.0, 9.0, 0.0], [0.125, 0.25, 1.0]),
            ([-6.0, 3.0, 2.0], [0.75, 0.5, 0.25]),
        ];
        let mut rows = [[0.0f32; 4]; 32];
        let mut fill = |slot: usize, count: f32, of: &[([f32; 3], [f32; 3])]| {
            for (k, (at, rgb)) in of.iter().enumerate() {
                rows[slot * 8 + 2 * k] = [at[0], at[1], at[2], 0.0];
                rows[slot * 8 + 2 * k + 1] = [rgb[0], rgb[1], rgb[2], 0.0];
            }
            rows[slot * 8][3] = count;
        };
        // Slot 0 holds two, slot 1 four with a count of six, slot 2 the last two.
        fill(0, 2.0, &lamps[..2]);
        fill(1, 6.0, &lamps[..4]);
        fill(2, 2.0, &lamps[4..]);
        let sum = |of: &[([f32; 3], [f32; 3])]| {
            of.iter()
                .fold([0.0; 3], |s, &(at, rgb)| add(s, term(at, rgb)))
        };
        let f32s = |v: [f64; 3]| v.map(|c| c as f32);
        for (name, src) in SHADERS {
            for (slot, want) in [
                (0, sum(&lamps[..2])),
                // Six counted, four summed: the cap, and slot 1's rows, not its neighbours'.
                (1, sum(&lamps[..4])),
                (2, sum(&lamps[4..])),
            ] {
                assert!(
                    lamp_sum_is(src, &rows, p, n, slot, f32s(want)),
                    "{name}: slot {slot} is not {want:?}"
                );
            }
            // The lamp above alone is 1/(2.8 + 0.48) of its colour.
            let mut one = [[0.0f32; 4]; 32];
            one[0] = [0.25, 4.5, 0.125, 1.0];
            one[1] = [1.0, 0.5, 0.25, 0.0];
            let k = 1.0 / (0.7 * 4.0 + 0.03 * 16.0);
            assert!(
                lamp_sum_is(src, &one, p, n, 0, [k, 0.5 * k, 0.25 * k]),
                "{name}"
            );
            // A count of zero sums nothing, rows or not.
            one[0][3] = 0.0;
            assert!(lamp_sum_is(src, &one, p, n, 0, [0.0; 3]), "{name}");
        }
    }

    /// Each lit path of both shaders lights through the section functions, the lamps read by the
    /// batch's slot: the classic WMO light, the unified lit pass, the MOHD-ambient pass and the
    /// WMO combine; and a WMO batch's tag bits are never read as a unit's bit. The shaders' text,
    /// as no test can run their uniforms.
    #[test]
    fn the_section_lights_are_wired_into_every_lit_path() {
        let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let model = flat(SHADERS[0].1);
        for wired in [
            "out.lit_primary = wow_lit_primary( out.world_normal, point_lit,",
            "let lit = wmo_section_light( lit_nl, window_light, point_diffuse, is_interior, \
             m.sidn.w > 0.5, m.tint.w >= 0.5 && m.tint.w <= 1.5, m.tint.w > 1.5, trans_a, );",
            "let lit_a = clamp( select(lit_nl, window_light, m.sidn.w > 0.5) + point_diffuse,",
            "c * lit + clamp(sidn_e + highlight,",
            "out.wmo_amb_lamps = wmo_amb_lamps(m.wmo_unified.rgb, point_lit);",
            "let v_amb = clamp( (m.wmo_unified.rgb + in.wmo_amb_lamps) * k + mocv.rgb + e,",
            "let unit_lit = !interior_prop && m.model_flags.x < 0.5 && (fade_tag & 0x4000u) != 0u;",
        ] {
            assert!(model.contains(wired), "wow_model.wgsl: not wired: {wired}");
        }
        let gx = flat(SHADERS[1].1);
        for wired in [
            "out.lit_primary = gx_lit_primary(v.word, rec, v.normal, point_lit, v.color);",
            "out.amb_lamps = wmo_amb_lamps(amb, point_lit);",
            "let lit_wmo = wmo_section_light( lit_nl, window_light, point_lit, interior, window, \
             class_int, class_trans, trans_a, );",
            "let lit_a = clamp(select(lit_nl, window_light, window) + point_lit,",
            "return clamp(vc.rgb * lit_wmo + sidn_e,",
            "let v_amb = clamp((amb + in.amb_lamps) * k + mocv.rgb + e,",
        ] {
            assert!(gx.contains(wired), "static_gx.wgsl: not wired: {wired}");
        }
    }

    const SHADERS: [(&str, &str); 2] = [
        (
            "wow_model",
            include_str!("../../../benilla-assets/src/shaders/wow_model.wgsl"),
        ),
        (
            "static_gx",
            include_str!("../../../benilla-scene/src/shaders/static_gx.wgsl"),
        ),
    ];

    /// The text of a shipped shader function's body.
    fn body_of(src: &str, name: &str) -> String {
        let src = src.replace('\r', "");
        let at = src.find(&format!("fn {name}(")).expect("the function");
        let open = ") -> vec3<f32> {\n";
        let start = at + src[at..].find(open).expect("the body") + open.len();
        src[start..start + src[start..].find("\n}").expect("closed")].to_string()
    }

    /// Whether a shipped shader function returns `want` for `args`: naga folds its statements as
    /// constants at parse time, the parameters bound and the `let`s made `const`. naga folds no
    /// `mix`, so the one lerp is written out as WGSL defines it, `a·(1 − t) + b·t`.
    fn shader_fn_is(src: &str, name: &str, args: &[(&str, String)], want: f32) -> bool {
        let body = body_of(src, name)
            .replace("let ", "const ")
            .replace("return ", "const got = ")
            .replace(
                "mix(vec3<f32>(1.0), lit_base, trans_a)",
                "(vec3<f32>(1.0) * (1.0 - trans_a) + lit_base * trans_a)",
            );
        let module = |test: &str| {
            let mut m: String = args
                .iter()
                .map(|(k, v)| format!("const {k} = {v};\n"))
                .collect();
            m += &body;
            m += &format!("\nconst_assert {test};\n");
            m
        };
        let want = format!("vec3<f32>({want:?})");
        let holds = |m: String| wgpu::naga::front::wgsl::parse_str(&m).is_ok();
        let yes = holds(module(&format!("all(got == {want})")));
        let no = holds(module(&format!("!all(got == {want})")));
        assert!(yes != no, "not a constant any more:\n{}", module("true"));
        yes
    }

    fn v3(x: f32) -> String {
        format!("vec3<f32>({x:?})")
    }

    /// A WMO batch's section light, in both passes: every lit section takes the group's lamps
    /// inside its clamp (a batch of the exterior section, the interior section's EXT and WINDOW
    /// batches, a TRANS batch's lit pass); the INT section and a TRANS batch's baked pass take none
    /// (`0x7a8b10` modes 0-2, `MapObjDiffuse_T1.bls`).
    #[test]
    fn every_lit_wmo_section_takes_the_lamps_and_the_unlit_ones_none() {
        // (lamps, interior, window, INT, TRANS, MOCV alpha) → the light; the world light is 0.5,
        // the window light 0.625, the lamps 0.25.
        let cases: &[(f32, bool, bool, bool, bool, f32, f32)] = &[
            // The exterior section (`interior` false) is lit whatever its class and WINDOW flag
            // (mode 1).
            (0.25, false, false, false, false, 1.0, 0.75),
            (0.25, false, true, false, false, 1.0, 0.75),
            (0.25, false, false, true, false, 1.0, 0.75),
            (0.25, false, false, false, true, 0.5, 0.75),
            // The interior section's EXT batch: lit; its WINDOW batch: the window light, lit.
            (0.25, true, false, false, false, 1.0, 0.75),
            (0.25, true, true, false, false, 1.0, 0.875),
            // INT is unlit: the light is 1, lamps or not.
            (0.25, true, false, true, false, 1.0, 1.0),
            (0.0, true, false, true, false, 1.0, 1.0),
            // TRANS: the lit pass weighted by MOCV alpha, the rest the baked pass, no lamps.
            (0.25, true, false, false, true, 0.5, 0.875),
            (0.25, true, false, false, true, 0.0, 1.0),
            // Without lamps each light is what it was before them.
            (0.0, false, false, false, false, 1.0, 0.5),
            (0.0, true, true, false, false, 1.0, 0.625),
        ];
        for (name, src) in SHADERS {
            for &(lamps, interior, window, int, trans, a, want) in cases {
                let args = [
                    ("world", v3(0.5)),
                    ("window", v3(0.625)),
                    ("lamps", v3(lamps)),
                    ("interior", interior.to_string()),
                    ("is_window", window.to_string()),
                    ("class_int", int.to_string()),
                    ("class_trans", trans.to_string()),
                    ("trans_a", format!("{a:?}")),
                ];
                assert!(
                    shader_fn_is(src, "wmo_section_light", &args, want),
                    "{name}: lamps {lamps} interior {interior} window {window} INT {int} \
                     TRANS {trans} a {a}: not {want}"
                );
            }
            // The lamps add inside the clamp: a bright wall saturates, it does not overflow.
            let args = [
                ("world", v3(0.875)),
                ("window", v3(0.625)),
                ("lamps", v3(0.25)),
                ("interior", "false".into()),
                ("is_window", "false".into()),
                ("class_int", "false".into()),
                ("class_trans", "false".into()),
                ("trans_a", "1.0".into()),
            ];
            assert!(shader_fn_is(src, "wmo_section_light", &args, 1.0), "{name}");
        }
        assert_eq!(
            body_of(SHADERS[0].1, "wmo_section_light"),
            body_of(SHADERS[1].1, "wmo_section_light")
        );
    }

    /// The unified drawer's MOHD-ambient pass takes the lamps inside its clamp, and a room
    /// without lamps keeps its ambient exactly (`0x7a8b10` mode 3).
    #[test]
    fn the_ambient_pass_takes_the_lamps_inside_its_clamp() {
        for (name, src) in SHADERS {
            for (ambient, lamps, want) in [(0.5, 0.25, 0.25), (0.875, 0.25, 0.125), (0.5, 0.0, 0.0)]
            {
                let args = [("ambient", v3(ambient)), ("lamps", v3(lamps))];
                assert!(
                    shader_fn_is(src, "wmo_amb_lamps", &args, want),
                    "{name}: {ambient} + {lamps}"
                );
            }
        }
        assert_eq!(
            body_of(SHADERS[0].1, "wmo_amb_lamps"),
            body_of(SHADERS[1].1, "wmo_amb_lamps")
        );
        assert_eq!(
            body_of(SHADERS[0].1, "wmo_lamp_sum"),
            body_of(SHADERS[1].1, "wmo_lamp_sum")
        );
    }

    /// The region sits between the probe region and the rig tables, as the shaders declare it.
    #[test]
    fn the_region_follows_the_probes() {
        assert_eq!(
            region_offset(),
            super::super::prop_probe_region_offset()
                + (super::super::PROBE_ROWS * super::super::MAX_PROP_PROBES * 16) as u64
        );
        assert_eq!(
            crate::rig_palette::rig_table_region_offset(),
            region_offset() + region_bytes()
        );
        // Every shader that declares the regions past the probes declares this one between them,
        // at its size, so the rig regions after it sit where `rig_palette` writes them.
        let lamps = format!(
            "wmo_lamps: array<vec4<f32>, {}>",
            MAX_LAMP_SLOTS * LAMP_SLOT_ROWS
        );
        for (name, src) in [
            SHADERS[0],
            SHADERS[1],
            (
                "wow_model_shadow",
                include_str!("../../../benilla-assets/src/shaders/wow_model_shadow.wgsl"),
            ),
        ] {
            let at = |what: &str| src.find(what);
            let probes = at("prop_probes: array<vec4<f32>, 24576>,").expect(name);
            let mine = at(&lamps).unwrap_or_else(|| panic!("{name}: no lamp region"));
            assert!(probes < mine, "{name}");
            if let Some(rig) = at("rig_table: array<u32,") {
                let between = &src[mine + lamps.len()..rig];
                assert!(!between.contains("array<"), "{name}: a region between");
            }
        }
    }
}
