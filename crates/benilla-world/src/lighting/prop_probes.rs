//! The light-probe table: per lit interior MODD prop, unit in a room or authored rig, the ambient and
//! the one direct light its model draws with ([`prop_probe_rows`]), uploaded behind the shared light blob. The prop's `MeshTag` payload
//! carries its slot, which the [`PropProbeSlot`] hook frees on despawn.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::math::{Vec3, Vec4};
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResource;

/// Capacity of the probe table, mirrored by `wow_model.wgsl`'s `prop_probes` array (keep in sync):
/// a city WMO streams in thousands of lit interior props at once.
pub const MAX_PROP_PROBES: usize = 8192;

/// Rows a probe takes, mirrored by the shaders' `prop_probes` indexing.
pub const PROBE_ROWS: usize = 3;

/// A probe's rows: the ambient, the direct colour, and the unit vector toward the light. A lit
/// model's vertex programs take exactly these (`Diffuse_T1.bls` c11, c10 and −c12): the reference
/// merges every direct light on a model into one before they are set (`0x835280`).
pub fn prop_probe_rows(ambient: [f32; 3], direct: [f32; 3], to_light: Vec3) -> [Vec4; PROBE_ROWS] {
    [
        Vec3::from_array(ambient).extend(0.0),
        Vec3::from_array(direct).extend(0.0),
        to_light.normalize_or_zero().extend(0.0),
    ]
}

/// One probe's rows as the shader reads them.
type Row = [[f32; 4]; PROBE_ROWS];

/// A probe's rows, bit for bit: identical props fold to identical bits and share a slot.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ProbeKey([[u32; 4]; PROBE_ROWS]);

impl ProbeKey {
    fn of(coeffs: &[Vec4; PROBE_ROWS]) -> Self {
        Self(coeffs.map(|v| v.to_array().map(f32::to_bits)))
    }
}

/// The main-world slot table: a slab whose freed slots recycle first, with identical probes sharing
/// a refcounted slot (without it a login scene's prop WMOs overflow the table). Each frame publishes
/// only the rows written since the last publish, so a moving unit's probe costs one row, not a
/// copy of the table.
#[derive(Resource)]
pub struct PropProbes {
    rows: Vec<Row>,
    free: Vec<u16>,
    high: usize,
    /// Probe bits to live slot, for as long as the slot's refcount lasts.
    by_key: HashMap<ProbeKey, u16>,
    /// Per slot `(refcount, key)`, `None` when free; a `None` key marks an owned, unshared slot.
    slots: Vec<Option<(u32, Option<ProbeKey>)>>,
    /// Bumped on every write; the render-world upload watches it.
    generation: u64,
    /// Peak distinct occupancy, logged by the spawner on overflow.
    peak: usize,
    /// Slots written since the last publish, possibly repeated.
    dirty: Vec<u16>,
}

impl Default for PropProbes {
    fn default() -> Self {
        Self {
            rows: vec![[[0.0; 4]; PROBE_ROWS]; MAX_PROP_PROBES],
            free: Vec::new(),
            high: 0,
            by_key: HashMap::new(),
            slots: vec![None; MAX_PROP_PROBES],
            generation: 0,
            peak: 0,
            dirty: Vec::new(),
        }
    }
}

impl PropProbes {
    /// Claims a slot, sharing a live identical probe's; `None` when the table is full of distinct
    /// probes, and the caller then lights the prop as exterior.
    pub fn alloc(&mut self, coeffs: [Vec4; PROBE_ROWS]) -> Option<u16> {
        let key = ProbeKey::of(&coeffs);
        if let Some(&slot) = self.by_key.get(&key) {
            if let Some(Some((refs, _))) = self.slots.get_mut(slot as usize) {
                *refs += 1;
                return Some(slot);
            }
        }
        let slot = self.take_free_slot()?;
        self.rows[slot as usize] = coeffs.map(|v| v.to_array());
        self.by_key.insert(key.clone(), slot);
        self.slots[slot as usize] = Some((1, Some(key)));
        self.touch(slot);
        self.peak = self.peak.max(self.high - self.free.len());
        Some(slot)
    }

    /// Claims an owned slot for a moving entity's probe, never shared, since two units in one room
    /// ramp independently; the holder rewrites it with [`Self::update_owned`].
    pub(crate) fn alloc_owned(&mut self, coeffs: [Vec4; PROBE_ROWS]) -> Option<u16> {
        let slot = self.take_free_slot()?;
        self.rows[slot as usize] = coeffs.map(|v| v.to_array());
        self.slots[slot as usize] = Some((1, None));
        self.touch(slot);
        self.peak = self.peak.max(self.high - self.free.len());
        Some(slot)
    }

    /// Rewrites an owned slot in place. A shared or free slot is refused with a warning: a holder
    /// pointing at one is stale, and a silent no-op would leave it black.
    pub(crate) fn update_owned(&mut self, slot: u16, coeffs: [Vec4; PROBE_ROWS]) {
        if !matches!(self.slots.get(slot as usize), Some(Some((_, None)))) {
            warn_once!("update_owned({slot}) on a non-owned slot — the holder's slot is stale");
            return;
        }
        self.rows[slot as usize] = coeffs.map(|v| v.to_array());
        self.touch(slot);
    }

    /// Test-only: a slot's rows, and how many writes the table took.
    #[cfg(test)]
    pub(crate) fn rows_of(&self, slot: u16) -> [Vec4; PROBE_ROWS] {
        self.rows[usize::from(slot)].map(Vec4::from_array)
    }

    #[cfg(test)]
    pub(crate) fn writes(&self) -> u64 {
        self.generation
    }

    fn touch(&mut self, slot: u16) {
        self.dirty.push(slot);
        self.generation += 1;
    }

    fn take_free_slot(&mut self) -> Option<u16> {
        match self.free.pop() {
            Some(s) => Some(s),
            None if self.high < MAX_PROP_PROBES => {
                self.high += 1;
                Some((self.high - 1) as u16)
            }
            None => None,
        }
    }

    /// Live and peak distinct occupancy.
    pub fn occupancy(&self) -> (usize, usize) {
        (self.high - self.free.len(), self.peak)
    }

    /// Drops one reference, freeing at zero; besides the [`PropProbeSlot`] hook, the interior
    /// classifier calls it for a slot whose anchor was despawned before its component landed.
    pub(crate) fn release(&mut self, slot: u16) {
        let Some(entry) = self.slots.get_mut(slot as usize) else {
            return;
        };
        let Some((refs, _)) = entry else {
            return;
        };
        *refs -= 1;
        if *refs > 0 {
            return;
        }
        let Some((_, key)) = entry.take() else {
            return;
        };
        if let Some(key) = key {
            self.by_key.remove(&key);
        }
        // Zeroed, so a stale `MeshTag` in a frame of despawn skew reads black.
        self.rows[slot as usize] = [[0.0; 4]; PROBE_ROWS];
        self.touch(slot);
        self.free.push(slot);
    }
}

/// One publish of the probe table to the render world: the rows written since the last one, in
/// slot order, numbered so the render side applies each publish once.
#[derive(Resource, Clone, Default, ExtractResource)]
pub(crate) struct PropProbeExtract {
    changes: Arc<Vec<(u16, Row)>>,
    seq: u64,
}

/// Main world, after the spawners: publishes the rows written this frame, if any.
pub(crate) fn publish_prop_probes(
    mut probes: ResMut<PropProbes>,
    mut out: ResMut<PropProbeExtract>,
) {
    if probes.dirty.is_empty() {
        return;
    }
    let probes = &mut *probes;
    probes.dirty.sort_unstable();
    probes.dirty.dedup();
    let changes = probes
        .dirty
        .drain(..)
        .map(|slot| (slot, probes.rows[slot as usize]))
        .collect();
    out.changes = Arc::new(changes);
    out.seq = out.seq.wrapping_add(1);
}

/// Byte offset of the probe region in the shared light buffer, right after the per-frame blob.
pub fn prop_probe_region_offset() -> u64 {
    super::global_light::per_frame_blob_bytes()
}

/// The render world's copy of the table: every publish applied, and the slots not yet on the GPU.
#[derive(Default)]
pub(super) struct ProbeMirror {
    rows: Vec<Row>,
    /// One past the highest slot ever written.
    high: usize,
    seq: u64,
    /// Written since the last upload, possibly repeated.
    pending: Vec<u16>,
    /// The region has had one whole upload; until then the next upload sends all of `rows`.
    uploaded: bool,
}

impl ProbeMirror {
    /// Applies a publish once; a repeat of the last one is ignored.
    fn apply(&mut self, data: &PropProbeExtract) {
        if data.seq == self.seq {
            return;
        }
        self.seq = data.seq;
        if self.rows.is_empty() {
            self.rows = vec![[[0.0; 4]; PROBE_ROWS]; MAX_PROP_PROBES];
        }
        for &(slot, row) in data.changes.iter() {
            self.rows[slot as usize] = row;
            self.high = self.high.max(slot as usize + 1);
            self.pending.push(slot);
        }
    }

    /// The `[lo, hi)` slot runs the next upload writes: everything written so far on the first,
    /// then each run of adjacent pending slots.
    fn take_runs(&mut self) -> Vec<(usize, usize)> {
        if !self.uploaded {
            self.uploaded = true;
            self.pending.clear();
            return if self.high > 0 {
                vec![(0, self.high)]
            } else {
                Vec::new()
            };
        }
        self.pending.sort_unstable();
        self.pending.dedup();
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for slot in self.pending.drain(..).map(usize::from) {
            match runs.last_mut() {
                Some((_, hi)) if *hi == slot => *hi += 1,
                _ => runs.push((slot, slot + 1)),
            }
        }
        runs
    }
}

/// Render world, in `PrepareResources`: folds this frame's publish into the mirror and writes the
/// changed rows; the per-frame upload writes only the prefix, so the region persists.
pub(super) fn upload_prop_probes(
    queue: Res<bevy::render::renderer::RenderQueue>,
    buffer: Option<Res<super::SharedLightBuffer>>,
    data: Option<Res<PropProbeExtract>>,
    mut mirror: Local<ProbeMirror>,
) {
    if let Some(data) = data {
        mirror.apply(&data);
    }
    // Without a buffer yet the rows wait in the mirror; the first upload sends them all.
    let Some(buffer) = buffer else {
        return;
    };
    for (lo, hi) in mirror.take_runs() {
        queue.write_buffer(
            &buffer.0,
            prop_probe_region_offset() + (lo * std::mem::size_of::<Row>()) as u64,
            bytemuck::cast_slice(&mirror.rows[lo..hi]),
        );
    }
}

/// On one entity per lit interior prop; its hook returns the slot to the table. `on_replace`, not
/// `on_remove`: an insert over a live slot must free the old one, and `on_remove` never fires on
/// an overwrite.
#[derive(Component)]
#[component(on_replace = free_prop_probe_slot)]
pub struct PropProbeSlot(pub u16);

fn free_prop_probe_slot(mut world: DeferredWorld, ctx: HookContext) {
    let slot = world
        .get::<PropProbeSlot>(ctx.entity)
        .map(|s| s.0)
        .expect("on_replace runs with the outgoing component still present");
    world.resource_mut::<PropProbes>().release(slot);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lit model's colour at a normal, the sum the shaders write over a probe's rows and its point
    /// lights (`Diffuse_T1.bls`).
    fn lit(rows: &[Vec4; PROBE_ROWS], n: Vec3, points: f32) -> [f32; 3] {
        let nl = n.dot(rows[2].truncate()).clamp(0.0, 1.0);
        (rows[0].truncate() + rows[1].truncate() * nl + points)
            .clamp(Vec3::ZERO, Vec3::ONE)
            .to_array()
    }

    /// The curve is a straight N·L: full facing the light, half of it at 60°, and the ambient alone
    /// edge-on and behind. The shaders are the same sum; a swap there shows only side by side.
    #[test]
    fn a_model_is_lit_by_a_straight_n_dot_l() {
        let up = Vec3::Y;
        let rows = prop_probe_rows([0.4; 3], [0.5, 0.3, 0.1], up * 2.0);
        let at = |deg: f32| Vec3::new(deg.to_radians().sin(), deg.to_radians().cos(), 0.0);
        for (deg, share) in [
            (0.0, 1.0),
            (60.0, 0.5),
            (90.0, 0.0),
            (120.0, 0.0),
            (180.0, 0.0),
        ] {
            let got = lit(&rows, at(deg), 0.0);
            for (g, d) in got.into_iter().zip([0.5, 0.3, 0.1]) {
                assert!((g - (0.4 + share * d)).abs() < 1e-6, "{deg}°: {got:?}");
            }
        }
    }

    /// An indoor prop's upward face: the fixed axis is 0.9 up.
    #[test]
    fn an_indoor_props_upward_face_takes_nine_tenths_of_its_diffuse() {
        let rows = crate::terrain_stream::fold_interior_probe([0.1, 0.2, 0.3], [0.5; 3]);
        for (g, a) in lit(&rows, Vec3::Y, 0.0).into_iter().zip([0.1, 0.2, 0.3]) {
            assert!((g - (a + 0.45)).abs() < 1e-5, "{g} over {a}");
        }
    }

    /// Whether the shipped shader's `lamp_in_cells` gathers `lamp` for a model at `at`, both in WoW
    /// space: naga evaluates the function's own statements as constants.
    fn gathers(at: [f32; 3], lamp: [f32; 3]) -> bool {
        let src =
            include_str!("../../../benilla-scene/src/shaders/static_gx.wgsl").replace('\r', "");
        let head = "fn lamp_in_cells(lamp: vec3<f32>, anchor: vec3<f32>) -> bool {\n";
        let start = src.find(head).expect("the function") + head.len();
        let body = &src[start..start + src[start..].find("\n}").expect("closed")];
        let v = |p: [f32; 3]| {
            let p = benilla_assets::coords::wow_to_bevy(p);
            format!("vec3<f32>({:?}, {:?}, {:?})", p.x, p.y, p.z)
        };
        let module = |want: bool| {
            let body = body
                .replace("let ", "const ")
                .replace("return ", "const got = ");
            format!(
                "const lamp = {};\nconst anchor = {};\n{body}\nconst_assert got == {want};\n",
                v(lamp),
                v(at)
            )
        };
        let holds = |want: bool| wgpu::naga::front::wgsl::parse_str(&module(want)).is_ok();
        let (yes, no) = (holds(true), holds(false));
        assert!(yes != no, "not a constant any more:\n{}", module(true));
        yes
    }

    /// 12340's lamp cells: 20 yards a side on the ground plane, the two by two nearest the model's
    /// origin. Lamps just inside and just outside that block, on each axis and in each sign.
    #[test]
    fn a_model_takes_the_lamps_of_the_four_cells_nearest_its_origin() {
        // In the upper half of a cell the block is the cell and the next one up.
        let at = [2311.0, -2505.0, 100.0];
        for (lamp, taken) in [
            ([2300.1, -2505.0], true),
            ([2299.9, -2505.0], false),
            ([2339.9, -2505.0], true),
            ([2340.1, -2505.0], false),
            ([2311.0, -2519.9], true),
            ([2311.0, -2520.1], false),
            ([2311.0, -2480.1], true),
            ([2311.0, -2479.9], false),
        ] {
            assert_eq!(gathers(at, [lamp[0], lamp[1], 100.0]), taken, "{lamp:?}");
        }
        // Two yards back, in the lower half, the lamp 12 yards off is out and one 29 behind is in.
        let back = [2309.0, -2505.0, 100.0];
        assert!(gathers(at, [2322.0, -2505.0, 100.0]));
        assert!(!gathers(back, [2322.0, -2505.0, 100.0]));
        assert!(gathers(back, [2280.1, -2505.0, 100.0]));
        assert!(!gathers(at, [2280.1, -2505.0, 100.0]));
    }

    /// A lamp far above counts: the cells have no height.
    #[test]
    fn a_lamp_far_above_a_model_is_still_in_its_cells() {
        assert!(gathers([5.0, 5.0, 0.0], [5.0, 5.0, 200.0]));
        assert!(!gathers([5.0, 5.0, 0.0], [45.0, 5.0, 0.0]));
    }

    /// The sum clamps once, after the point lights: a merged direct light may be negative, and a
    /// lamp then fills what it takes away.
    #[test]
    fn a_point_light_is_added_before_the_clamp() {
        let rows = prop_probe_rows([0.2; 3], [-0.5; 3], Vec3::Y);
        assert_eq!(lit(&rows, Vec3::Y, 0.0), [0.0; 3]);
        for g in lit(&rows, Vec3::Y, 0.4) {
            assert!(
                (g - 0.1).abs() < 1e-6,
                "clamped first it would read 0.4: {g}"
            );
        }
    }

    #[test]
    fn identical_probes_share_one_slot_and_refcount() {
        let mut t = PropProbes::default();
        let c = [Vec4::splat(0.5); PROBE_ROWS];
        let a = t.alloc(c).unwrap();
        let b = t.alloc(c).unwrap();
        assert_eq!(a, b); // identical content shares one slot
        let other = t.alloc([Vec4::splat(0.25); PROBE_ROWS]).unwrap();
        assert_ne!(a, other);
        // The first release keeps the shared slot alive; the second frees it.
        t.release(a);
        assert_ne!(t.rows[a as usize], [[0.0; 4]; PROBE_ROWS]);
        t.release(b);
        assert_eq!(t.rows[a as usize], [[0.0; 4]; PROBE_ROWS]); // freed reads black, not stale light
        let c2 = t.alloc(c).unwrap(); // the freed slot recycles
        assert_eq!(c2, a);
        assert_eq!(t.high, 2);
    }

    #[test]
    fn overwriting_a_probe_slot_frees_the_old_one() {
        let mut w = World::new();
        let mut t = PropProbes::default();
        let a = t.alloc([Vec4::splat(0.5); PROBE_ROWS]).unwrap();
        let b = t.alloc([Vec4::splat(0.25); PROBE_ROWS]).unwrap();
        w.insert_resource(t);
        let e = w.spawn(PropProbeSlot(a)).id();
        w.entity_mut(e).insert(PropProbeSlot(b));
        let t = w.resource::<PropProbes>();
        assert_eq!(
            t.rows[a as usize], [[0.0; 4]; PROBE_ROWS],
            "the overwritten slot is freed"
        );
        assert_ne!(
            t.rows[b as usize], [[0.0; 4]; PROBE_ROWS],
            "the new slot is live"
        );
        w.entity_mut(e).despawn();
        let t = w.resource::<PropProbes>();
        assert_eq!(
            t.rows[b as usize], [[0.0; 4]; PROBE_ROWS],
            "despawn still frees"
        );
    }

    #[test]
    fn owned_slots_never_dedup_and_update_in_place() {
        let mut t = PropProbes::default();
        let c = [Vec4::splat(0.5); PROBE_ROWS];
        let a = t.alloc_owned(c).unwrap();
        let b = t.alloc_owned(c).unwrap();
        assert_ne!(a, b); // identical content still gets its own slot
        let g0 = t.generation;
        t.update_owned(a, [Vec4::splat(0.7); PROBE_ROWS]);
        assert_eq!(t.rows[a as usize], [[0.7; 4]; PROBE_ROWS]);
        assert!(t.generation > g0, "in-place update must republish");
        // A shared slot ignores `update_owned`.
        let d = t.alloc(c).unwrap();
        let before = t.rows[d as usize];
        t.update_owned(d, [Vec4::splat(0.9); PROBE_ROWS]);
        assert_eq!(t.rows[d as usize], before);
        // An owned slot frees through the same release, zeroes, and recycles.
        t.release(a);
        assert_eq!(t.rows[a as usize], [[0.0; 4]; PROBE_ROWS]);
        assert_eq!(t.alloc_owned(c).unwrap(), a);
    }

    #[test]
    fn alloc_fails_gracefully_at_capacity() {
        let mut t = PropProbes::default();
        for i in 0..MAX_PROP_PROBES {
            let unique = [Vec4::splat(i as f32 + 1.0); PROBE_ROWS];
            assert!(t.alloc(unique).is_some());
        }
        assert!(t.alloc([Vec4::splat(-1.0); PROBE_ROWS]).is_none());
        // A duplicate of a live probe still succeeds at capacity, costing no slot.
        assert!(t.alloc([Vec4::splat(1.0); PROBE_ROWS]).is_some());
    }

    /// A publish carries each written row once, in slot order, and the render mirror ends equal
    /// to the main table: whole on its first upload, then only the runs written since.
    #[test]
    fn publishes_carry_only_written_rows_and_the_mirror_follows() {
        let mut w = World::new();
        w.insert_resource(PropProbes::default());
        w.insert_resource(PropProbeExtract::default());
        let publish = |w: &mut World| {
            w.run_system_cached(publish_prop_probes).unwrap();
            w.resource::<PropProbeExtract>().clone()
        };
        let mut mirror = ProbeMirror::default();
        let (a, b, c) = {
            let mut t = w.resource_mut::<PropProbes>();
            let a = t.alloc_owned([Vec4::splat(0.1); PROBE_ROWS]).unwrap();
            let b = t.alloc_owned([Vec4::splat(0.2); PROBE_ROWS]).unwrap();
            let c = t.alloc_owned([Vec4::splat(0.3); PROBE_ROWS]).unwrap();
            t.update_owned(a, [Vec4::splat(0.4); PROBE_ROWS]);
            (a, b, c)
        };
        let first = publish(&mut w);
        let slots: Vec<u16> = first.changes.iter().map(|(s, _)| *s).collect();
        assert_eq!(slots, vec![a, b, c], "each written slot once, in order");
        mirror.apply(&first);
        assert_eq!(
            mirror.take_runs(),
            vec![(0, 3)],
            "the first upload sends everything"
        );

        // A frame with no write publishes nothing; a repeat extract is ignored.
        let idle = publish(&mut w);
        assert_eq!(idle.seq, first.seq);
        mirror.apply(&idle);
        assert!(mirror.take_runs().is_empty());

        w.resource_mut::<PropProbes>()
            .update_owned(c, [Vec4::splat(0.9); PROBE_ROWS]);
        w.resource_mut::<PropProbes>().release(a);
        let next = publish(&mut w);
        assert_eq!(next.changes.len(), 2, "only the two written rows travel");
        mirror.apply(&next);
        assert_eq!(
            mirror.take_runs(),
            vec![(0, 1), (2, 3)],
            "adjacent slots merge into runs"
        );
        let t = w.resource::<PropProbes>();
        assert_eq!(
            &mirror.rows[..3],
            &t.rows[..3],
            "the mirror matches the table"
        );
    }
}
