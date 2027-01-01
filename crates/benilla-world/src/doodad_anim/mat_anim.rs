//! Animated materials: the per-batch colour-alpha and weight loops ([`MatAnim`]) and the
//! texture-transform and tint registries ([`UvAnimMaterials`], [`TintAnimMaterials`]).

use bevy::prelude::*;

use benilla_assets::ModelAnimations;

#[cfg(feature = "dev")]
pub(crate) mod probe;

/// Per-submesh animated material alpha: the batch's per-sequence colour-alpha and weight loops,
/// sampled into [`Self::current`]. The visibility authority multiplies that with the instance
/// alpha into the render-alpha `MeshTag` and skips the batch below the reference's 0.0001 floor
/// (`0x821ea3`-`0x821efd`, `0x9e8cd0`).
#[derive(Component)]
// Sparse: only alpha-animated batches carry it, and a column would split every part layout in two.
#[component(storage = "SparseSet")]
pub struct MatAnim {
    anim: std::sync::Arc<benilla_formats::AlphaAnim>,
    /// The entity whose `AnimPlayer` names the sequence to read, re-resolved every frame (the
    /// unit lane: a voidwalker's upper armour is weight 0 in Stand, 1 in Death). `None` pins the
    /// instance to [`Self::seq`] on its spawn clock: a spell effect or a placed doodad whose model
    /// arms no player.
    host: Option<Entity>,
    /// The file sequence slot to read: fixed when pinned, the last one resolved from
    /// [`Self::host`] otherwise; `None` reads slot 0.
    seq: Option<usize>,
    /// `Time::elapsed_secs` at spawn, the pinned lanes' clock origin; a hosted instance reads its
    /// player's seek time, so its alpha stays in phase with its pose.
    spawned_at: f32,
    /// Captures freeze the clock at 0 for deterministic frames.
    frozen: bool,
    /// The sample drives the render-alpha `MeshTag` field by itself: the spell-effect parts, whose
    /// alpha has no other writer. `false` on the doodad lane, where the visibility authority
    /// composes [`Self::current`] in, and on the unit lane (`entities::apply_unit_mat_alpha`).
    pub(crate) drives_tag: bool,
    /// Composed by the unit lane without a [`Self::host`]: an attach model (a held weapon, a helm),
    /// pinned like a doodad but ordered against the wearer's appear-fade. See [`Self::resting`].
    unit_lane: bool,
    /// A placed doodad reading its anim host's armed variation: the visibility authority composes
    /// it, as for a pinned doodad, never the unit lane. See [`Self::on_doodad_host`].
    doodad_lane: bool,
    /// The gseq attach anchor (secs, shared clock), stamped by the first [`sample_mat_anim`] pass:
    /// the reference snapshots the scene clock once per instance at attach (model `+0x68`).
    gseq_attach: Option<f64>,
    /// The last sampled combined factor, colour-alpha × weight: the batch's whole own alpha, which
    /// culls it and picks the pass it draws in.
    pub current: f32,
    /// What [`Self::current`] scales the instance's alpha by in the `MeshTag`
    /// ([`benilla_formats::AlphaAnim::instance_factor`]).
    pub factor: f32,
    /// The unit lane drew the batch through its blend twin for [`Self::current`] last frame.
    pub blended: bool,
}

impl MatAnim {
    pub fn new(anim: std::sync::Arc<benilla_formats::AlphaAnim>, now: f32, frozen: bool) -> Self {
        // Seed at both clocks' 0: nothing is armed, and the gseq cursor opens at its anchor.
        let current = anim.sample(None, 0.0, 0.0);
        Self {
            factor: anim.instance_factor(current),
            anim,
            host: None,
            seq: None,
            spawned_at: now,
            frozen,
            drives_tag: false,
            unit_lane: false,
            doodad_lane: false,
            gseq_attach: None,
            current,
            blended: false,
        }
    }

    /// The spell-effect lane: never frozen, driving the part's tag itself, and on the sequence its
    /// rig opens with (`seq`: the missile's InFlight, else `Stand`) until it follows a host.
    pub fn driving_tag(
        anim: std::sync::Arc<benilla_formats::AlphaAnim>,
        now: f32,
        seq: Option<usize>,
    ) -> Self {
        let mut m = Self::new(anim, now, false);
        m.drives_tag = true;
        m.seq = seq;
        m.set(m.anim.sample(seq, 0.0, 0.0));
        m
    }

    /// Take a new sample.
    fn set(&mut self, current: f32) {
        self.current = current;
        self.factor = self.anim.instance_factor(current);
    }

    /// Read the sequence and clock from `host`'s live `AnimPlayer` each frame, for an effect
    /// that advances Stand, Hold, Decay, each leg with its own alpha loops. It keeps
    /// [`Self::drives_tag`]; `None` leaves it pinned.
    pub fn following_host(mut self, host: Option<Entity>) -> Self {
        self.host = host;
        self
    }

    /// The unit lane: sequence and clock come from `host`'s live `AnimPlayer`, and the tag is
    /// composed by `entities::apply_unit_mat_alpha`, not driven here.
    pub fn following(anim: std::sync::Arc<benilla_formats::AlphaAnim>, host: Entity) -> Self {
        Self {
            host: Some(host),
            ..Self::new(anim, 0.0, false)
        }
    }

    /// The attach-model lane (a held weapon, a helm): pinned to the file's first sequence, where a
    /// rig-less item model rests, and composed by the unit lane.
    pub fn resting(anim: std::sync::Arc<benilla_formats::AlphaAnim>) -> Self {
        Self {
            unit_lane: true,
            ..Self::new(anim, 0.0, false)
        }
    }

    /// The placed-doodad lane on an armed host: sequence and clock come from `host`'s player, the
    /// variation each pass end rolls, as colours and transparency sample bone 0's armed sequence
    /// (`0x82f0f0`). `None` leaves it pinned to slot 0 on its spawn clock.
    pub(crate) fn on_doodad_host(mut self, host: Option<Entity>) -> Self {
        self.host = host;
        self.doodad_lane = true;
        self
    }

    /// Goes on at `now` from where this instance stood at `since` (secs), the span its model
    /// frame's scene stood ([`crate::rig_anim::resume_scene`]): its spawn clock and its gseq
    /// anchor move on, one set while it stood from the standing time. A hosted instance's sequence
    /// clock is its host's player, which resumes with it.
    pub(crate) fn resume_clock(&mut self, since: f64, now: f64) {
        let spawned = f64::from(self.spawned_at);
        self.spawned_at = (spawned + now - spawned.max(since)) as f32;
        if let Some(a) = &mut self.gseq_attach {
            *a += now - a.max(since);
        }
    }

    /// Whether the unit lane composes this instance's tag: a hosted or attach-model batch, never an
    /// effect part that drives its own or a placed doodad.
    pub fn composes_unit_tag(&self) -> bool {
        (self.host.is_some() || self.unit_lane) && !self.drives_tag && !self.doodad_lane
    }
}

/// The sequence slot and clip time a host plays on bone 0 (`0x82f0f0`). With nothing armed it is
/// the loader-idle sequence at t = 0 ([`ModelAnimations::idle_seq`]).
pub fn playing_seq(
    player: &crate::rig_anim::AnimPlayer,
    anims: &ModelAnimations,
    now_ms: i64,
) -> Option<(usize, f32)> {
    player.playing_seq(anims, now_ms)
}

/// Sample every instance: a hosted one on its host's sequence and clip clock, a pinned one on its
/// spawn clock; frozen ones keep their t = 0 sample. The reference samples the tracks of the
/// models on the scene's animate list alone (`0x821a20` -> `0x82f0f0`), so an instance whose host
/// the culls left off it keeps its last sample; its first is taken whatever the cull, or a batch
/// born at weight 0 would stay hidden. Runs in the scene's animate after the culls, the advance and
/// the key handlers, before the visibility authority, so a host back on the list samples first.
pub fn sample_mat_anim(
    time: Res<Time>,
    hosts: HostClocks,
    links: Query<&crate::scene_list::SceneAnimLinked>,
    mut q: Query<&mut MatAnim, Without<crate::rig_anim::SceneStopped>>,
    mut stood: Query<(&mut MatAnim, &crate::rig_anim::SceneStopped)>,
) {
    let now = time.elapsed_secs();
    // The scene clock in f64: a long-uptime f32 drifts whole milliseconds.
    let shared = time.elapsed_secs_f64();
    // Each instance reads its host and writes only itself; a sample that lands where it stood
    // leaves the row unmarked, since the Visibility authority re-walks every marked batch. Reading
    // `frozen` through `Mut` marks nothing. The world's instances never stand, and the filter keeps
    // the stop mark out of their per-instance work.
    q.par_iter_mut()
        .batching_strategy(bevy::ecs::batching::BatchingStrategy::fixed(SAMPLE_CHUNK))
        .for_each(|mut m| {
            if m.frozen {
                return;
            }
            let left_out = |h| links.get(h).is_ok_and(|l| !l.0);
            if m.gseq_attach.is_some() && m.host.is_some_and(left_out) {
                return;
            }
            sample_one(&mut m, &hosts, now, shared);
        });
    // A model frame's scene that stands (a hidden pane's, a round portrait's) holds its sample.
    // Its first is taken at the time the scene stood, so the gseq cursor opens at zero, as a
    // model's copy stamps its origin from its scene's time (`0x834855`) and a still's scene never
    // advances.
    stood.par_iter_mut().for_each(|(mut m, s)| {
        if m.frozen || m.gseq_attach.is_some() {
            return;
        }
        let since = s.since();
        sample_one(&mut m, &hosts, since.as_secs_f32(), since.as_secs_f64());
    });
}

/// What a hosted instance reads its sequence from: the host's player and its clips.
pub(crate) type HostClocks<'w, 's> = Query<
    'w,
    's,
    (
        &'static crate::rig_anim::AnimPlayer,
        &'static ModelAnimations,
    ),
>;

/// Rows per [`sample_mat_anim`] task: a sample is well under a microsecond.
const SAMPLE_CHUNK: usize = 512;

/// The sequence slot and clip time an instance samples: its host's, else its last slot (`last`)
/// on its spawn clock (`now - spawned_at`) when pinned.
///
/// A host the culls left off the animate list keeps its sequence running, as bone 0's armed
/// sequence is (`0x82f0f0`), so an all-culled placement samples what it plays, never slot 0. A host
/// with no player keeps its last slot at t = 0, a bind-posed model's pose.
pub(crate) fn instance_clock(
    hosts: &HostClocks,
    host: Option<Entity>,
    last: Option<usize>,
    spawned_at: f32,
    now: f32,
) -> (Option<usize>, f32) {
    let now_ms = (f64::from(now) * 1000.0).round() as i64;
    let played = host
        .and_then(|h| hosts.get(h).ok())
        .and_then(|(p, a)| playing_seq(p, a, now_ms));
    match played {
        Some((seq, t)) => (Some(seq), t),
        None if host.is_some() => (last, 0.0),
        None => (last, now - spawned_at),
    }
}

/// One unfrozen instance's sample, written only where it moved.
fn sample_one(m: &mut Mut<MatAnim>, hosts: &HostClocks, now: f32, shared: f64) {
    let (seq, elapsed) = instance_clock(hosts, m.host, m.seq, m.spawned_at, now);
    // The gseq cursor is sceneNow − attach, the anchor stamped on the first pass.
    let attach = m.gseq_attach.unwrap_or(shared);
    let current = m.anim.sample(seq, elapsed, shared - attach);
    if m.seq != seq || m.gseq_attach.is_none() || m.current.to_bits() != current.to_bits() {
        m.seq = seq;
        m.gseq_attach = Some(attach);
        m.set(current);
    }
}

/// The scan marker: a part whose material can be a [`UvAnimMaterials`] or [`TintAnimMaterials`]
/// key, inserted at spawn beside the registration, so the draw scan visits only animated parts.
#[derive(bevy::prelude::Component)]
// Sparse: a filter-only marker on the animated parts, and a column would split their tables.
#[component(storage = "SparseSet")]
pub struct AnimMatPart;

/// Which loop a registered UV material animates on. A material-keyed row serves every instance of
/// the batch, so a batch whose sequence slots bake different loops takes a material per placement
/// (keyed by its anim host in [`crate::model_render::MatKey`]) and follows that host's slot.
pub enum UvLoop {
    /// Every slot bakes the same loop: the shared material on the free-running scene clock. `None`
    /// for a rotate- or scale-only transform, whose translation row stays at zero.
    ///
    /// Deviation: every instance scrolls in one phase, where the reference phases a band loop per
    /// arm and a gseq loop from each instance's attach (model `+0x68`), because one uniform
    /// serves the material and a seamless scroll looks the same at any phase.
    Shared(Option<std::sync::Arc<benilla_formats::UvAnim>>),
    /// The slots disagree: this material belongs to one placement, on whichever slot `host` plays.
    PerSeq {
        seqs: std::sync::Arc<benilla_formats::SeqLoops<[f32; 2]>>,
        host: Entity,
    },
    /// The spell-effect lane: one effect instance's own clone, scrolling on that instance's clip
    /// (`host`'s player, as [`MatAnim::following_host`] reads it), because an effect's scroll is
    /// its animation: `SwipeCaster.m2`'s UVs lie outside a clamped sheet until the scroll drags
    /// the claw in. `seqs` when the slots disagree, `single` otherwise; at least one is present.
    Instance {
        seqs: Option<std::sync::Arc<benilla_formats::SeqLoops<[f32; 2]>>>,
        single: Option<std::sync::Arc<benilla_formats::UvAnim>>,
        host: Entity,
        /// `Time::elapsed_secs` at attach: the band clock when the model arms no player, and the
        /// gseq anchor (`sceneNow − attach`, a fresh instance per play) always.
        attached_at: f32,
    },
}

/// One registered UV material: its loop, its table slot, and the built `sun_scale.zw` seed its
/// delta rows are measured from, never mutated.
pub struct UvAnimEntry {
    pub anim: UvLoop,
    pub slot: u16,
    pub seed: [f32; 2],
    /// The rotation and scaling half ([`UvAffine`]), `None` when the transform only translates.
    affine: Option<UvAffine>,
    /// The combiner's stage-1 transform ([`UvLoops::stage1`]) on this entry's clocks, its rows'
    /// slots in `stage1.zw` and its seed the built `stage1.xy`.
    stage1: Option<Box<UvAnimEntry>>,
}

/// A texture transform's rotation and scaling, which the translation row cannot carry: a second
/// table row (`crate::mat_anim_table::affine_row`'s encoding) on the translation's clocks.
struct UvAffine {
    rot: Option<std::sync::Arc<benilla_formats::SeqLoops<[f32; 4]>>>,
    scale: Option<std::sync::Arc<benilla_formats::SeqLoops<[f32; 2]>>>,
    /// The affine row's slot (`anim_slots.z`); the row is a delta from the identity, not a seed.
    slot: u16,
}

impl UvAnimEntry {
    /// The slot's delta row for `now`: the quantized sample minus the built seed, which the shader
    /// adds back onto `sun_scale.zw`. `playing` is the host's `(slot, clip time)`; a gone host or a
    /// slot with no loop samples a zero offset.
    pub(crate) fn delta(&self, now: f32, gseq_now: f64, playing: Option<(usize, f32)>) -> [f32; 4] {
        let uv = match &self.anim {
            UvLoop::Shared(anim) => anim.as_ref().map_or([0.0, 0.0], |a| a.sample(now)),
            UvLoop::PerSeq { seqs, .. } => playing
                .and_then(|(seq, band_t)| {
                    seqs.seq(Some(seq))
                        .map(|l| l.sample(l.clock(band_t, gseq_now)))
                })
                .unwrap_or([0.0, 0.0]),
            // The effect lane's clocks are the instance's: the band clock is its clip time (its
            // age while the rig has no player), and the gseq cursor runs from its attach.
            UvLoop::Instance {
                seqs,
                single,
                attached_at,
                ..
            } => {
                let age = now - attached_at;
                let band_t = playing.map_or(age, |(_, t)| t);
                seqs.as_ref()
                    .and_then(|s| s.seq(playing.map(|(seq, _)| seq)))
                    .or(single.as_deref())
                    .map_or([0.0, 0.0], |l| l.sample(l.clock(band_t, f64::from(age))))
            }
        };
        [
            benilla_assets::quantize(uv[0], 4096.0) - self.seed[0],
            benilla_assets::quantize(uv[1], 4096.0) - self.seed[1],
            0.0,
            0.0,
        ]
    }

    /// This entry's affine slot and row, sampled on the clocks [`Self::delta`] uses so all three
    /// channels of one transform read one instant; `None` when the transform only translates.
    pub(crate) fn affine(
        &self,
        now: f32,
        gseq_now: f64,
        playing: Option<(usize, f32)>,
    ) -> Option<(u16, [f32; 4])> {
        let a = self.affine.as_ref()?;
        let (band_t, gseq) = match &self.anim {
            UvLoop::Shared(_) => (now, gseq_now),
            UvLoop::PerSeq { .. } => (playing.map_or(now, |(_, t)| t), gseq_now),
            UvLoop::Instance { attached_at, .. } => {
                let age = now - attached_at;
                (playing.map_or(age, |(_, t)| t), f64::from(age))
            }
        };
        let seq = playing.map(|(seq, _)| seq);
        let q = a
            .rot
            .as_ref()
            .and_then(|r| r.seq(seq))
            .map_or([0.0, 0.0, 0.0, 1.0], |l| l.sample(l.clock(band_t, gseq)));
        let s = a
            .scale
            .as_ref()
            .and_then(|r| r.seq(seq))
            .map_or([1.0, 1.0], |l| l.sample(l.clock(band_t, gseq)));
        Some((a.slot, crate::mat_anim_table::affine_row(q, s)))
    }
}

impl UvAnimEntry {
    fn host(&self) -> Option<Entity> {
        match &self.anim {
            UvLoop::Shared(_) => None,
            UvLoop::PerSeq { host, .. } | UvLoop::Instance { host, .. } => Some(*host),
        }
    }

    /// The spell-effect lane, sampled even in a capture: its clock is its instance's player.
    fn instance_lane(&self) -> bool {
        matches!(self.anim, UvLoop::Instance { .. })
    }

    /// An effect lane's attach time, its age's origin.
    fn attached_at(&self) -> Option<f32> {
        match &self.anim {
            UvLoop::Instance { attached_at, .. } => Some(*attached_at),
            UvLoop::Shared(_) | UvLoop::PerSeq { .. } => None,
        }
    }
}

impl TintAnimEntry {
    fn host(&self) -> Option<Entity> {
        match &self.anim {
            TintLoop::Shared(_) => None,
            TintLoop::PerSeq { host, .. } => Some(*host),
        }
    }
}

/// The anim hosts a per-placement or per-instance lane reads its sequence from, for
/// [`playing_seq`], and the scene clock each reads: the world's, or the time its model frame's
/// scene stood at ([`crate::rig_anim::SceneStopped`]).
#[derive(bevy::ecs::system::SystemParam)]
pub struct SeqHosts<'w, 's> {
    players: Query<
        'w,
        's,
        (
            &'static crate::rig_anim::AnimPlayer,
            &'static ModelAnimations,
        ),
    >,
    stops: Query<'w, 's, &'static crate::rig_anim::SceneStopped>,
}

impl SeqHosts<'_, '_> {
    /// The world's time when `host`'s model frame scene stood, `None` while it runs (a world
    /// host never stands). 12340 samples a model's texture and colour tracks at its own scene's
    /// time (`0x82e32c`), which stands while its frame is hidden and from a round portrait's copy
    /// on (`0x960313` only on a shown frame's update; `0x6196bb`, never advanced).
    fn stood(&self, host: Option<Entity>) -> Option<std::time::Duration> {
        self.stops.get(host?).ok().map(|s| s.since())
    }
}

fn host_seq(hosts: &SeqHosts, host: Option<Entity>, now: f32) -> Option<(usize, f32)> {
    let (player, anims) = hosts.players.get(host?).ok()?;
    let now_ms = (f64::from(now) * 1000.0).round() as i64;
    playing_seq(player, anims, now_ms)
}

/// The scene time a lane of `host` samples at the world's `now`: the world's, or while its model
/// frame's scene stands the time it stood at, one attached later from its attach (`attached`),
/// age 0, as [`crate::rig_anim::resume_scene`] then moves its attach to now. So a shown pane's
/// first frame draws these lanes where they stood, as its rigs, and the next goes on from there on
/// the clocks the resume moved: the host's player and the effect's attach. A per-placement lane's
/// global-sequence cursor stays on the world's phase, as the shared lanes' does (no per-lane
/// origin to move), so it neither stands nor jumps.
fn lane_clock(hosts: &SeqHosts, host: Option<Entity>, attached: Option<f32>, now: f32) -> f32 {
    match hosts.stood(host) {
        None => now,
        Some(since) => {
            let at = since.as_secs_f32();
            attached.map_or(at, |a| at.max(a))
        }
    }
}

#[derive(Resource, Default)]
pub struct UvAnimMaterials(
    pub  std::collections::HashMap<
        bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>,
        UvAnimEntry,
    >,
);

impl UvAnimMaterials {
    /// Goes on at `now` from where the per-instance lanes of the effect `host` stood at `since`
    /// (secs), the span its model frame's scene stood ([`crate::rig_anim::resume_scene`]): their
    /// attach clocks move on, one attached while it stood from the standing time. The band clock
    /// of a playing host is its player's, which resumes with it.
    pub(crate) fn resume_instance_lanes(&mut self, host: Entity, since: f32, now: f32) {
        let resume = |e: &mut UvAnimEntry| {
            if let UvLoop::Instance {
                host: h,
                attached_at,
                ..
            } = &mut e.anim
            {
                if *h == host {
                    *attached_at += now - attached_at.max(since);
                }
            }
        };
        for entry in self.0.values_mut() {
            resume(entry);
            if let Some(s1) = entry.stage1.as_deref_mut() {
                resume(s1);
            }
        }
    }
}

/// Register material `id` for the UV scroll: allocate its table slot, record the built seed and
/// write the slot into `anim_slots.x`, the one material write this lane makes. A full table skips
/// registration, leaving the batch at its seed.
pub(crate) fn register_uv(
    reg: &mut UvAnimMaterials,
    table: &mut crate::mat_anim_table::MatAnimTable,
    materials: &mut bevy::asset::Assets<benilla_assets::materials::WowModelMaterial>,
    id: bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>,
    anim: UvLoop,
) {
    if reg.0.contains_key(&id) {
        return;
    }
    let Some(slot) = table.alloc() else {
        bevy::log::warn_once!("mat-anim table full — a UV-scroll batch stays at its seed");
        return;
    };
    // Through the parked half, not `Assets::get_mut`: `model_render::lazy` parks a just-built
    // material outside the store until something visible binds it.
    let Some(seed) = crate::model_render::lazy::with_material_mut(materials, id, |mat| {
        let seed = [mat.extension.sun_scale.z, mat.extension.sun_scale.w];
        mat.extension.anim_slots.x = f32::from(slot);
        seed
    }) else {
        // Neither half holds it: a dead or foreign handle, warned so a dead lane is never silent.
        bevy::log::warn_once!(
            "mat-anim: no material behind {id} — a UV-scroll batch stays at its seed"
        );
        table.free(slot);
        return;
    };
    match &anim {
        UvLoop::PerSeq { host, .. } => {
            bevy::log::debug!("mat-anim: per-placement UV lane armed for host {host} (slot {slot})")
        }
        UvLoop::Instance { host, .. } => {
            bevy::log::debug!(
                "mat-anim: per-instance UV lane armed for effect {host} (slot {slot})"
            )
        }
        UvLoop::Shared(_) => {}
    }
    reg.0.insert(
        id,
        UvAnimEntry {
            anim,
            slot,
            seed,
            affine: None,
            stage1: None,
        },
    );
}

/// Attach the combiner's stage-1 transform to the entry [`register_uv`] just made: its own rows
/// on `lane`, which the caller builds from the stage-1 loops as it built stage 0's, their slots in
/// `stage1.z` (scroll) and `stage1.w` (affine), measured from the built `stage1.xy`.
fn attach_stage1(
    reg: &mut UvAnimMaterials,
    table: &mut crate::mat_anim_table::MatAnimTable,
    materials: &mut bevy::asset::Assets<benilla_assets::materials::WowModelMaterial>,
    id: bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>,
    lane: UvLoop,
    loops: &UvLoops,
) {
    // Once per material: a shared material is registered by every placement that draws it.
    let Some(entry) = reg.0.get_mut(&id).filter(|e| e.stage1.is_none()) else {
        return;
    };
    let Some(slot) = table.alloc() else {
        bevy::log::warn_once!(
            "mat-anim table full — a stage-1 texture transform stays at its seed"
        );
        return;
    };
    let turns = loops.rot.is_some() || loops.scale.is_some();
    let affine_slot = turns.then(|| table.alloc()).flatten();
    let seed = crate::model_render::lazy::with_material_mut(materials, id, |mat| {
        mat.extension.stage1.z = f32::from(slot);
        if let Some(a) = affine_slot {
            mat.extension.stage1.w = f32::from(a);
        }
        [mat.extension.stage1.x, mat.extension.stage1.y]
    });
    let Some(seed) = seed else {
        table.free(slot);
        if let Some(a) = affine_slot {
            table.free(a);
        }
        return;
    };
    entry.stage1 = Some(Box::new(UvAnimEntry {
        anim: lane,
        slot,
        seed,
        affine: affine_slot.map(|slot| UvAffine {
            rot: loops.rot.clone(),
            scale: loops.scale.clone(),
            slot,
        }),
        stage1: None,
    }));
}

/// Attach the rotation and scaling half, if any, to the entry [`register_uv`] just made: a second
/// row, its slot in `anim_slots.z`, encoded `[cos − 1, sin, sx − 1, sy − 1]` so the zero row is
/// the identity. A rotate- or scale-only transform still owns a translation row.
pub(crate) fn attach_affine(
    reg: &mut UvAnimMaterials,
    table: &mut crate::mat_anim_table::MatAnimTable,
    materials: &mut bevy::asset::Assets<benilla_assets::materials::WowModelMaterial>,
    id: bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>,
    rot: Option<std::sync::Arc<benilla_formats::SeqLoops<[f32; 4]>>>,
    scale: Option<std::sync::Arc<benilla_formats::SeqLoops<[f32; 2]>>>,
) {
    if rot.is_none() && scale.is_none() {
        return;
    }
    let Some(entry) = reg.0.get_mut(&id) else {
        return;
    };
    if entry.affine.is_some() {
        return;
    }
    match table.alloc() {
        Some(slot) => {
            crate::model_render::lazy::with_material_mut(materials, id, |mat| {
                mat.extension.anim_slots.z = f32::from(slot);
            });
            entry.affine = Some(UvAffine { rot, scale, slot });
        }
        None => {
            bevy::log::warn_once!("mat-anim table full — a UV rotation/scale stays at the identity")
        }
    }
}

/// Put a world doodad batch's combiner stage 1 on the UV lane beside its stage 0: a per-sequence
/// set when there is a `host`, else the shared loop. A material its stage 0 left unregistered
/// gets a stage-0 row on `stage0`, whose seed it holds.
pub(crate) fn register_stage1(
    reg: &mut UvAnimMaterials,
    table: &mut crate::mat_anim_table::MatAnimTable,
    materials: &mut bevy::asset::Assets<benilla_assets::materials::WowModelMaterial>,
    id: bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>,
    stage1: &UvLoops,
    host: Option<Entity>,
    stage0: Option<std::sync::Arc<benilla_formats::UvAnim>>,
) {
    if !stage1.stage0_animates() {
        return;
    }
    if !reg.0.contains_key(&id) {
        register_uv(reg, table, materials, id, UvLoop::Shared(stage0));
    }
    let lane = match (stage1.seqs.clone(), host) {
        (Some(seqs), Some(host)) => UvLoop::PerSeq { seqs, host },
        _ => UvLoop::Shared(stage1.single.clone()),
    };
    attach_stage1(reg, table, materials, id, lane, stage1);
}

/// Put one spell-effect material clone on the per-instance UV lane, whole: the [`UvLoop`] effect
/// variant, [`register_uv`] and both table rows. `host` is the effect root whose player names the
/// clip, `attached_at` its `Time::elapsed_secs` origin, and the clone's `sun_scale.zw` the seed.
pub fn register_fx_uv(
    reg: &mut UvAnimMaterials,
    table: &mut crate::mat_anim_table::MatAnimTable,
    materials: &mut bevy::asset::Assets<benilla_assets::materials::WowModelMaterial>,
    id: bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>,
    loops: UvLoops,
    host: Entity,
    attached_at: f32,
) {
    let UvLoops {
        seqs,
        single,
        rot,
        scale,
        stage1,
    } = loops;
    let turns = rot.is_some() || scale.is_some();
    register_uv(
        reg,
        table,
        materials,
        id,
        UvLoop::Instance {
            seqs,
            single,
            host,
            attached_at,
        },
    );
    attach_affine(reg, table, materials, id, rot, scale);
    if let Some(s1) = stage1.filter(|s| s.any()) {
        let lane = UvLoop::Instance {
            seqs: s1.seqs.clone(),
            single: s1.single.clone(),
            host,
            attached_at,
        };
        attach_stage1(reg, table, materials, id, lane, &s1);
    }
    let Some(entry) = reg.0.get(&id) else {
        return;
    };
    let _ = turns;
    // Every row written now: an instance attached after this frame's tick would otherwise draw
    // its first frame on zero rows, the identity.
    for e in std::iter::once(entry).chain(entry.stage1.as_deref()) {
        table.set(e.slot, e.delta(attached_at, 0.0, None));
        if let Some((slot, row)) = e.affine(attached_at, 0.0, None) {
            table.set(slot, row);
        }
    }
}

/// Put one unit, GameObject or held-item batch material on the UV lane: [`UvLoop::PerSeq`] on the
/// caller's own clone when there is a `host` and the slots disagree, else [`UvLoop::Shared`] on
/// the deduped material. A period-0 translation registers only if the batch rotates or scales.
pub fn register_entity_uv(
    reg: &mut UvAnimMaterials,
    table: &mut crate::mat_anim_table::MatAnimTable,
    materials: &mut bevy::asset::Assets<benilla_assets::materials::WowModelMaterial>,
    id: bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>,
    loops: &UvLoops,
    host: Option<Entity>,
) {
    if !loops.animates() {
        return;
    }
    // A stage 0 that holds still keeps its loop, so its row is its seed, while stage 1 moves.
    let still = !loops.stage0_animates();
    let lane = |l: &UvLoops| match (l.seqs.clone(), host) {
        (Some(seqs), Some(host)) => UvLoop::PerSeq { seqs, host },
        _ => UvLoop::Shared(l.single.clone().filter(|a| still || a.period > 0.0)),
    };
    register_uv(reg, table, materials, id, lane(loops));
    attach_affine(
        reg,
        table,
        materials,
        id,
        loops.rot.clone(),
        loops.scale.clone(),
    );
    if let Some(s1) = loops.stage1.as_deref().filter(|s| s.any()) {
        let lane = match (s1.seqs.clone(), host) {
            (Some(seqs), Some(host)) => UvLoop::PerSeq { seqs, host },
            _ => UvLoop::Shared(s1.single.clone()),
        };
        attach_stage1(reg, table, materials, id, lane, s1);
    }
}

/// The four baked channels of one batch's texture transform: the translation as a per-slot set or
/// one loop, and the per-slot rotation and scaling sets.
#[derive(Default)]
pub struct UvLoops {
    pub seqs: Option<std::sync::Arc<benilla_formats::SeqLoops<[f32; 2]>>>,
    pub single: Option<std::sync::Arc<benilla_formats::UvAnim>>,
    pub rot: Option<std::sync::Arc<benilla_formats::SeqLoops<[f32; 4]>>>,
    pub scale: Option<std::sync::Arc<benilla_formats::SeqLoops<[f32; 2]>>>,
    /// A combiner's stage-1 transform, in the same channels ([`benilla_formats::StageUv`]).
    pub stage1: Option<Box<UvLoops>>,
}

impl UvLoops {
    /// The stage-1 channels of `geometry`'s combiner, `None` where stage 1 holds still.
    pub fn stage1_of(geometry: &benilla_formats::RenderSubmesh) -> Option<Box<Self>> {
        let uv = geometry.combiner.as_ref()?.uv1.as_ref()?;
        Some(Box::new(Self {
            seqs: uv.seq.clone(),
            single: uv.anim.clone(),
            rot: uv.rot_seq.clone(),
            scale: uv.scale_seq.clone(),
            stage1: None,
        }))
    }

    /// The one place the four channels are read off a submesh, so the registration and the spawn
    /// marker cannot disagree about which batches animate.
    pub fn of(sub: &benilla_assets::ModelSubmesh) -> Self {
        Self {
            seqs: sub.uv_seq.clone(),
            single: sub.uv_anim.clone(),
            rot: sub.uv_rot_seq.clone(),
            scale: sub.uv_scale_seq.clone(),
            stage1: Self::stage1_of(&sub.geometry),
        }
    }

    /// Whether any channel is present, the effect attach's test before cloning a material: a
    /// scale-only transform or a dead slot 0 leaves `single` empty.
    pub fn any(&self) -> bool {
        self.seqs.is_some()
            || self.single.is_some()
            || self.rot.is_some()
            || self.scale.is_some()
            || self.stage1.as_ref().is_some_and(|s| s.any())
    }

    /// Whether the batch moves: [`Self::any`] minus a period-0 translation, which is its seed. The
    /// one predicate the entity lane's registration and its [`AnimMatPart`] marker share.
    pub fn animates(&self) -> bool {
        self.stage0_animates() || self.stage1.as_ref().is_some_and(|s| s.stage0_animates())
    }

    /// Whether stage 0's own channels move.
    fn stage0_animates(&self) -> bool {
        self.seqs.is_some()
            || self.rot.is_some()
            || self.scale.is_some()
            || self.single.as_ref().is_some_and(|l| l.period > 0.0)
    }

    /// The offset the batch opens on, to seed a clone's `sun_scale.zw` at the loop's `t = 0`.
    pub fn open_offset(&self) -> [f32; 2] {
        self.seqs
            .as_ref()
            .and_then(|s| s.seq(None))
            .or(self.single.as_deref())
            .map_or([0.0, 0.0], |l| l.sample(0.0))
    }
}

/// Re-sample the drawn animated materials into the shared table, UV scroll and tint together:
/// sampling is clock-indexed, so a re-appearing one has nothing to catch up. Drawn is
/// `Visibility != Hidden` after `model_render::ModelVisSet`. Captures skip this, except the
/// spell-effect lane ([`UvAnimEntry::instance_lane`]).
#[allow(clippy::type_complexity)]
pub(super) fn tick_anim_materials(
    time: Res<Time>,
    real: Res<Time<bevy::time::Real>>,
    mut uv_reg: ResMut<UvAnimMaterials>,
    mut tint_reg: ResMut<TintAnimMaterials>,
    materials: Res<Assets<benilla_assets::materials::WowModelMaterial>>,
    mut table: ResMut<crate::mat_anim_table::MatAnimTable>,
    parts: Query<
        (
            &MeshMaterial3d<benilla_assets::materials::WowModelMaterial>,
            &Visibility,
        ),
        // A parked part is long hidden, so never drawn.
        (
            With<AnimMatPart>,
            Without<crate::model_render::park::ParkedMesh>,
        ),
    >,
    twins: Res<crate::model_render::FarSideTwins>,
    hosts: SeqHosts,
    mut drawn: Local<
        bevy::platform::collections::HashSet<AssetId<benilla_assets::materials::WowModelMaterial>>,
    >,
    // A registered material can only die on a frame its store reports one unused or removed.
    mut lifecycle: MessageReader<AssetEvent<benilla_assets::materials::WowModelMaterial>>,
) {
    // Read before any early return, so no frame's deaths are missed.
    let mut gc = false;
    for e in lifecycle.read() {
        gc |= matches!(e, AssetEvent::Unused { .. } | AssetEvent::Removed { .. });
    }
    if uv_reg.0.is_empty() && tint_reg.0.is_empty() {
        // Marked parts beside an empty registry mean this lane is dead, not that nothing animates.
        if parts.iter().next().is_some() {
            bevy::log::warn_once!(
                "mat-anim: parts are marked animated but NOTHING is registered — the UV/tint lane is dead"
            );
        }
        return;
    }
    if matanim_off(&real) {
        return;
    }
    // A capture freezes the shared-clock lanes at their seed but keeps the effect lane running.
    let frozen = crate::dev_state::deterministic_run() && !matanim_live();
    if frozen && !uv_reg.0.values().any(UvAnimEntry::instance_lane) {
        return;
    }
    drawn.clear();
    // Frozen, only the effect lane samples, and it skips the draw gate: no scan is needed.
    for (mat, vis) in parts.iter().filter(|_| !frozen) {
        if *vis != Visibility::Hidden {
            let id = mat.id();
            // A far-classified part carries its far twin's id, never a registry key: count it as
            // the near one, or a batch drawn only beyond the water plane would freeze.
            drawn.insert(twins.near_of(id).unwrap_or(id));
        }
    }
    let now = time.elapsed_secs();
    // Rows are deltas from each entry's seed, so no material changes per frame and its far twin
    // shares the row; quantized (1/4096, 1/255 for tint) so an unchanged row is not re-uploaded.
    let gseq_now = f64::from(now);
    uv_reg.0.retain(|id, entry| {
        // Alive means either half holds it: a material parked by `model_render::lazy` is not in
        // the store, and registration happens once, at spawn.
        if gc && !crate::model_render::lazy::holds(&materials, *id) {
            for e in std::iter::once(&*entry).chain(entry.stage1.as_deref()) {
                table.free(e.slot);
                if let Some(a) = &e.affine {
                    table.free(a.slot);
                }
            }
            return false;
        }
        // The effect lane skips the draw gate: its parts carry no `AnimMatPart`, and an effect
        // lives about a second, so an undrawn one costs little.
        let fx = entry.instance_lane();
        if (fx || drawn.contains(id)) && (!frozen || fx) {
            // A standing frame scene's lanes read the time it stood at, on the host's player.
            let host = entry.host();
            let at = lane_clock(&hosts, host, entry.attached_at(), now);
            let playing = host_seq(&hosts, host, at);
            for e in std::iter::once(&*entry).chain(entry.stage1.as_deref()) {
                table.set(e.slot, e.delta(at, gseq_now, playing));
                if let Some((slot, row)) = e.affine(at, gseq_now, playing) {
                    table.set(slot, row);
                }
            }
        }
        true
    });
    tint_reg.0.retain(|id, entry| {
        if gc && !crate::model_render::lazy::holds(&materials, *id) {
            table.free(entry.slot);
            return false;
        }
        if drawn.contains(id) && !frozen {
            let host = entry.host();
            let at = lane_clock(&hosts, host, None, now);
            table.set(
                entry.slot,
                entry.delta(at, gseq_now, host_seq(&hosts, host, at)),
            );
        }
        true
    });
}

/// `WOW_MATANIM_DUTY=<start_s>:<period_s>` turns [`tick_anim_materials`] off and on every `period`
/// seconds from `start` on `Time<Real>`; the ON/OFF difference is its per-frame cost.
fn matanim_off(time: &Time<bevy::time::Real>) -> bool {
    static SPEC: std::sync::OnceLock<Option<(f32, f32)>> = std::sync::OnceLock::new();
    let spec = SPEC.get_or_init(|| {
        let v = std::env::var("WOW_MATANIM_DUTY").ok()?;
        let (start, period) = v.split_once(':')?;
        Some((start.trim().parse().ok()?, period.trim().parse().ok()?))
    });
    spec.is_some_and(|(start, period)| {
        let t = time.elapsed_secs() - start;
        t >= 0.0 && period > 0.0 && ((t / period) as u32) % 2 == 1
    })
}

/// `WOW_MATANIM_LIVE=1` runs the shared lanes inside a deterministic capture too, so `fxview` can
/// show a unit's or GameObject's texture transform. Off by default; no golden scenario sets it.
fn matanim_live() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WOW_MATANIM_LIVE").is_ok_and(|v| v != "0"))
}

/// Which loop a registered tint material (an animated M2 colour track) animates on, [`UvLoop`]'s
/// RGB twin: `Shared`, with the same phase deviation as [`UvLoop::Shared`], or `PerSeq` on one
/// placement's slot. Spell-effect instances tick their own tint clones and never register here.
pub enum TintLoop {
    Shared(std::sync::Arc<benilla_formats::RgbAnim>),
    PerSeq {
        seqs: std::sync::Arc<benilla_formats::SeqLoops<[f32; 3]>>,
        host: Entity,
    },
}

/// One registered tint material, seeded from the built `tint.xyz`.
pub struct TintAnimEntry {
    pub anim: TintLoop,
    pub slot: u16,
    pub seed: [f32; 3],
}

impl TintAnimEntry {
    /// The tint's delta row, quantized at the display's 1/255 step. An unresolved host holds the
    /// seed, the first sequence's opening colour.
    pub(crate) fn delta(&self, now: f32, gseq_now: f64, playing: Option<(usize, f32)>) -> [f32; 4] {
        let rgb = match &self.anim {
            TintLoop::Shared(anim) => anim.sample(now),
            TintLoop::PerSeq { seqs, .. } => playing
                .and_then(|(seq, band_t)| {
                    seqs.seq(Some(seq))
                        .map(|l| l.sample(l.clock(band_t, gseq_now)))
                })
                .unwrap_or(self.seed),
        };
        let rgb = benilla_assets::quant255(rgb);
        [
            rgb[0] - self.seed[0],
            rgb[1] - self.seed[1],
            rgb[2] - self.seed[2],
            0.0,
        ]
    }
}

/// A spell effect batch's tint on its own instance's clock, [`UvLoop::Instance`]'s twin for a lane
/// that owns its material or its decal: the reference reads the colour in the sequence the model
/// plays (`0x82b0a6`-`0x82b0c4`), so an effect's Hold and Decay take their own.
#[derive(Component, Clone)]
pub struct FxTint {
    seqs: Option<std::sync::Arc<benilla_formats::SeqLoops<[f32; 3]>>>,
    single: Option<std::sync::Arc<benilla_formats::RgbAnim>>,
    host: Entity,
    /// The file sequence slot it opens in, sampled on its age while the host has no player.
    opening: Option<usize>,
    attached_at: f32,
}

impl FxTint {
    /// `None` for a batch whose colour never changes: the vertex colours carry it.
    pub fn new(
        single: Option<&std::sync::Arc<benilla_formats::RgbAnim>>,
        seqs: Option<&std::sync::Arc<benilla_formats::SeqLoops<[f32; 3]>>>,
        host: Entity,
        opening: Option<usize>,
        attached_at: f32,
    ) -> Option<Self> {
        (single.is_some() || seqs.is_some()).then(|| Self {
            seqs: seqs.cloned(),
            single: single.cloned(),
            host,
            opening,
            attached_at,
        })
    }

    /// The effect root whose player names the sequence it samples.
    pub fn host(&self) -> Entity {
        self.host
    }

    /// Goes on at `now` from where the tint stood at `since` (secs), the span its host's model
    /// frame scene stood ([`crate::rig_anim::resume_scene`]), as the texture lane of the same
    /// effect does.
    pub fn resume_clock(&mut self, since: f32, now: f32) {
        self.attached_at += now - self.attached_at.max(since);
    }

    /// The colour it opens with.
    pub fn opening(&self) -> [f32; 3] {
        self.at(self.attached_at, None)
    }

    /// The colour at the world's `now`, or where its host's model frame scene stood.
    pub fn sample(&self, now: f32, hosts: &SeqHosts) -> [f32; 3] {
        let host = Some(self.host);
        let at = lane_clock(hosts, host, Some(self.attached_at), now);
        self.at(at, host_seq(hosts, host, at))
    }

    fn at(&self, now: f32, playing: Option<(usize, f32)>) -> [f32; 3] {
        let age = now - self.attached_at;
        let (seq, band_t) = playing.map_or((self.opening, age), |(seq, t)| (Some(seq), t));
        self.seqs
            .as_ref()
            .and_then(|s| s.seq(seq))
            .or(self.single.as_deref())
            .map_or([1.0; 3], |l| l.sample(l.clock(band_t, f64::from(age))))
    }
}

#[derive(Resource, Default)]
pub struct TintAnimMaterials(
    pub  std::collections::HashMap<
        bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>,
        TintAnimEntry,
    >,
);

/// Register a tint material: its slot goes in `anim_slots.y`, its seed is the built `tint.xyz`.
pub fn register_tint(
    reg: &mut TintAnimMaterials,
    table: &mut crate::mat_anim_table::MatAnimTable,
    materials: &mut bevy::asset::Assets<benilla_assets::materials::WowModelMaterial>,
    id: bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>,
    anim: TintLoop,
) {
    if reg.0.contains_key(&id) {
        return;
    }
    let Some(slot) = table.alloc() else {
        bevy::log::warn_once!("mat-anim table full — a tint batch stays at its seed");
        return;
    };
    // Through the parked half, as in `register_uv`.
    let Some(seed) = crate::model_render::lazy::with_material_mut(materials, id, |mat| {
        let seed = [
            mat.extension.tint.x,
            mat.extension.tint.y,
            mat.extension.tint.z,
        ];
        mat.extension.anim_slots.y = f32::from(slot);
        seed
    }) else {
        bevy::log::warn_once!("mat-anim: no material behind {id} — a tint batch stays at its seed");
        table.free(slot);
        return;
    };
    reg.0.insert(id, TintAnimEntry { anim, slot, seed });
}

#[cfg(test)]
mod delta_tests {
    use super::*;

    fn fx_entry(attached_at: f32) -> UvAnimEntry {
        UvAnimEntry {
            anim: UvLoop::Instance {
                seqs: None,
                single: Some(uv_loop()),
                host: Entity::from_raw_u32(11).expect("a valid test entity"),
                attached_at,
            },
            slot: 9,
            seed: [0.0, 0.0],
            affine: None,
            stage1: None,
        }
    }

    /// An effect's texture lane on a standing frame scene goes on from where it stood: its gseq
    /// cursor is its age (`sceneNow − attach`), and the frame's scene time stood while it did
    /// (`0x960313` only on the shown frame's update); another host's lane is left alone.
    #[test]
    fn a_standing_effects_texture_lane_goes_on_where_it_stood() {
        let host = Entity::from_raw_u32(11).expect("a valid test entity");
        let other = Entity::from_raw_u32(12).expect("a valid test entity");
        let mut reg = UvAnimMaterials::default();
        let id = |i: u128| bevy::asset::AssetId::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(i),
        };
        reg.0.insert(id(1), fx_entry(10.0));
        let mut theirs = fx_entry(10.0);
        if let UvLoop::Instance { host: h, .. } = &mut theirs.anim {
            *h = other;
        }
        reg.0.insert(id(2), theirs);
        reg.resume_instance_lanes(host, 11.0, 15.0);
        let attached = |reg: &UvAnimMaterials, i| match &reg.0[&id(i)].anim {
            UvLoop::Instance { attached_at, .. } => *attached_at,
            _ => unreachable!("an instance lane"),
        };
        assert_eq!(attached(&reg, 1), 14.0, "moved on by the 4 s it stood");
        assert_eq!(attached(&reg, 2), 10.0, "another host's lane runs");
        let mut late = fx_entry(12.0);
        if let UvLoop::Instance { host: h, .. } = &mut late.anim {
            *h = host;
        }
        reg.0.insert(id(3), late);
        reg.resume_instance_lanes(host, 11.0, 15.0);
        assert_eq!(
            attached(&reg, 3),
            15.0,
            "attached while it stood: it opens now"
        );
        // The effect's tint on the same clock, standing 3 s, off its 2 s loop, so an unmoved
        // tint reads another colour.
        let mut tint = FxTint::new(Some(&rgb_loop()), None, host, None, 10.0).unwrap();
        tint.resume_clock(11.0, 14.0);
        let moved = FxTint::new(Some(&rgb_loop()), None, host, None, 13.0).unwrap();
        let unmoved = FxTint::new(Some(&rgb_loop()), None, host, None, 10.0).unwrap();
        assert_eq!(
            tint.at(15.5, None),
            moved.at(15.5, None),
            "moved on by the 3 s it stood"
        );
        assert_ne!(
            tint.at(15.5, None),
            unmoved.at(15.5, None),
            "not where it was"
        );
        assert_eq!(tint.host(), host);
    }

    /// 12340 samples a frame model's texture and colour tracks at its own scene's time
    /// (`0x82e32c`), which stands while the frame is hidden and goes on from there on the first
    /// update after the show, stood + dt (`0x960313`), and never advances for a round portrait
    /// (`0x6196bb`). So a standing host's effect lanes (texture and tint) and per-sequence lanes
    /// (texture and tint) read the time it stood at, the shown pane's first frame too (its resume
    /// lands after the material tick, as the rigs' does after their pose), and the next frame the
    /// stood time plus that frame's dt, on the clocks the resume moved; one attached while it
    /// stood opens at age 0. A world host reads the world's time.
    #[test]
    fn a_standing_hosts_lanes_stand_and_go_on_one_frame_later() {
        use crate::rig_anim::{resume_scene, stop_scene, AnimClock, AnimPlayer, ArmParams};
        use benilla_assets::materials::WowModelMaterial;
        use bevy::ecs::system::RunSystemOnce;
        use std::time::Duration;
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Time<bevy::time::Real>>()
            .init_resource::<UvAnimMaterials>()
            .init_resource::<TintAnimMaterials>()
            .init_resource::<Assets<WowModelMaterial>>()
            .init_resource::<crate::mat_anim_table::MatAnimTable>()
            .init_resource::<crate::model_render::FarSideTwins>()
            .init_resource::<Messages<AssetEvent<WowModelMaterial>>>()
            .add_systems(Update, tick_anim_materials);
        let secs = |ms: u64| Duration::from_millis(ms).as_secs_f32();
        let frame = |app: &mut App, ms: u64| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_to(Duration::from_millis(ms));
            app.update();
        };
        // A 4 s looping sequence armed at 10 s, on the pane's unit and on a world unit.
        let clip = crate::rig_anim::scene_stop_test_clip(4.0);
        let anims = ModelAnimations {
            clips: vec![clip.clone()],
            ..Default::default()
        };
        let unit = |app: &mut App| {
            let mut p = AnimPlayer::default();
            p.arm_bone(0, 0, &clip, ArmParams::default(), &AnimClock::at(10_000));
            app.world_mut().spawn((p, anims.clone())).id()
        };
        let pane = unit(&mut app);
        let world_unit = unit(&mut app);
        // A player-less effect in the pane: its lanes run on their age. And one in the world.
        let fx = app.world_mut().spawn_empty().id();
        let world_fx = app.world_mut().spawn_empty().id();
        let band = std::sync::Arc::new(benilla_formats::UvAnim {
            period: 4.0,
            step: false,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, [0.0, 0.0]), (4.0, [1.0, 0.5])],
        });
        let per_seq = std::sync::Arc::new(
            benilla_formats::SeqLoops::new(vec![Some((*band).clone())]).expect("one slot"),
        );
        let tint_seqs = std::sync::Arc::new(
            benilla_formats::SeqLoops::new(vec![Some(benilla_formats::RgbAnim {
                period: 4.0,
                step: false,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, [0.0; 3]), (4.0, [1.0; 3])],
            })])
            .expect("one slot"),
        );
        let instance = |host: Entity, attached_at: f32, slot: u16| UvAnimEntry {
            anim: UvLoop::Instance {
                seqs: None,
                single: Some(band.clone()),
                host,
                attached_at,
            },
            slot,
            seed: [0.0, 0.0],
            affine: None,
            stage1: None,
        };
        let placement = |host: Entity| UvAnimEntry {
            anim: UvLoop::PerSeq {
                seqs: per_seq.clone(),
                host,
            },
            slot: 2,
            seed: [0.0, 0.0],
            affine: None,
            stage1: None,
        };
        let tint = |host: Entity| TintAnimEntry {
            anim: TintLoop::PerSeq {
                seqs: tint_seqs.clone(),
                host,
            },
            slot: 3,
            seed: [0.0; 3],
        };
        let id = |i: u128| bevy::asset::AssetId::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(i),
        };
        // The per-placement lanes pass the draw gate through a drawn part of their material.
        let drawn = app
            .world_mut()
            .resource_mut::<Assets<WowModelMaterial>>()
            .reserve_handle();
        app.world_mut().spawn((
            MeshMaterial3d(drawn.clone()),
            Visibility::Visible,
            AnimMatPart,
        ));
        {
            let mut uv = app.world_mut().resource_mut::<UvAnimMaterials>();
            uv.0.insert(id(1), instance(pane, secs(10_000), 1));
            uv.0.insert(drawn.id(), placement(pane));
            uv.0.insert(id(4), instance(fx, secs(10_000), 4));
            uv.0.insert(id(5), instance(world_unit, secs(10_000), 5));
            uv.0.insert(id(7), instance(world_fx, secs(10_000), 7));
        }
        app.world_mut()
            .resource_mut::<TintAnimMaterials>()
            .0
            .insert(drawn.id(), tint(pane));
        let fx_tint = |host| {
            FxTint::new(None, Some(&tint_seqs), host, Some(0), secs(10_000)).expect("it moves")
        };
        let (mut pane_tint, mut fx_tint) = (fx_tint(pane), fx_tint(fx));
        let rows = |app: &App| -> Vec<[f32; 4]> {
            let table = app
                .world()
                .resource::<crate::mat_anim_table::MatAnimTable>();
            [1, 2, 3, 4].map(|s| table.row(s)).to_vec()
        };
        // What an unstopped pane draws at scene time `t` (ms). Armed outside the walk at 10,000,
        // its sequence starts at 10,001 (`0x826bde`), so its clip is at `t` − 10,001 ms.
        let scene_at = |t: u64| -> Vec<[f32; 4]> {
            let (now, clip_t) = (secs(t), secs(t - 10_001));
            let playing = Some((0, clip_t % 4.0));
            vec![
                instance(pane, secs(10_000), 1).delta(now, f64::from(now), playing),
                placement(pane).delta(now, f64::from(now), playing),
                tint(pane).delta(now, f64::from(now), playing),
                instance(fx, secs(10_000), 4).delta(now, f64::from(now), None),
            ]
        };
        let near = |got: &[[f32; 4]], want: &[[f32; 4]], what: &str| {
            for (g, w) in got.iter().zip(want) {
                assert!(
                    // Under 1 ms of a 4 s band (2.5e-4), so the start's 1 ms shows.
                    g.iter().zip(w).all(|(a, b)| (a - b).abs() < 1e-4),
                    "{what}: {got:?} vs {want:?}"
                );
            }
        };
        let tints = |app: &mut App, now: f32, a: &FxTint, b: &FxTint| {
            let (a, b) = (a.clone(), b.clone());
            app.world_mut()
                .run_system_once(move |hosts: SeqHosts| {
                    [a.sample(now, &hosts), b.sample(now, &hosts)]
                })
                .expect("the tints sample")
        };
        let tints_at = |t: u64| {
            let (now, clip_t) = (secs(t), secs(t - 10_001));
            [
                fx_tint_ref(&tint_seqs, pane, now, Some((0, clip_t % 4.0))),
                fx_tint_ref(&tint_seqs, fx, now, None),
            ]
        };
        let near3 = |got: [[f32; 3]; 2], want: [[f32; 3]; 2], what: &str| {
            assert!(
                got.iter()
                    .flatten()
                    .zip(want.iter().flatten())
                    .all(|(a, b)| (a - b).abs() < 1e-4),
                "{what}: {got:?} vs {want:?}"
            );
        };
        frame(&mut app, 11_300);
        near(&rows(&app), &scene_at(11_300), "running");
        let stood = rows(&app);
        // The pane hides: its scene stands from this frame on.
        stop_scene(app.world_mut(), &[pane, fx]);
        for t in [12_000, 15_000] {
            frame(&mut app, t);
            assert_eq!(rows(&app), stood, "{t} ms: where it stood");
            near3(
                tints(&mut app, secs(t), &pane_tint, &fx_tint),
                tints_at(11_300),
                "the effect tints stand",
            );
            // The world's unit runs on the world's time.
            let world = instance(world_unit, secs(10_000), 5).delta(
                secs(t),
                f64::from(secs(t)),
                Some((0, secs(t - 10_001) % 4.0)),
            );
            near(
                &[app
                    .world()
                    .resource::<crate::mat_anim_table::MatAnimTable>()
                    .row(5)],
                &[world],
                "the world's unit",
            );
        }
        // The show frame: sampled before its resume, it draws where it stood, as its rigs.
        frame(&mut app, 16_300);
        assert_eq!(rows(&app), stood, "the show frame");
        resume_scene(app.world_mut(), &[pane, fx]);
        for t in [&mut pane_tint, &mut fx_tint] {
            t.resume_clock(secs(11_300), secs(16_300));
        }
        // The next frame: 50 ms on from where it stood, not the world's 6.35 s.
        frame(&mut app, 16_350);
        near(&rows(&app), &scene_at(11_350), "one frame on");
        near3(
            tints(&mut app, secs(16_350), &pane_tint, &fx_tint),
            tints_at(11_350),
            "the effect tints go on one frame",
        );
        // The pane's resume leaves a world effect's lane, which runs on its age, on the world's
        // time: only the frame's own scene stood (the world's advances apart, `0x79ac08`).
        near(
            &[app
                .world()
                .resource::<crate::mat_anim_table::MatAnimTable>()
                .row(7)],
            &[instance(world_fx, secs(10_000), 7).delta(
                secs(16_350),
                f64::from(secs(16_350)),
                None,
            )],
            "the world's effect after the resume",
        );
        // An effect attached while its scene stands (a round portrait's) opens at age 0.
        let still = app.world_mut().spawn_empty().id();
        stop_scene(app.world_mut(), &[still]);
        app.world_mut()
            .resource_mut::<UvAnimMaterials>()
            .0
            .insert(id(6), instance(still, secs(17_000), 6));
        let late = FxTint::new(None, Some(&tint_seqs), still, Some(0), secs(17_000)).unwrap();
        let opened = late.at(secs(17_000), None);
        frame(&mut app, 18_000);
        let table = app
            .world()
            .resource::<crate::mat_anim_table::MatAnimTable>();
        assert_eq!(
            table.row(6),
            instance(still, secs(17_000), 6).delta(secs(17_000), 17.0, None),
            "age 0"
        );
        assert_eq!(
            tints(&mut app, secs(18_000), &late, &late)[0],
            opened,
            "age 0"
        );
    }

    /// An unstopped effect tint on `tint_seqs` attached at 10 s, at `now` with `playing`.
    fn fx_tint_ref(
        tint_seqs: &std::sync::Arc<benilla_formats::SeqLoops<[f32; 3]>>,
        host: Entity,
        now: f32,
        playing: Option<(usize, f32)>,
    ) -> [f32; 3] {
        let attached = std::time::Duration::from_millis(10_000).as_secs_f32();
        FxTint::new(None, Some(tint_seqs), host, Some(0), attached)
            .expect("it moves")
            .at(now, playing)
    }

    fn rgb_loop() -> std::sync::Arc<benilla_formats::RgbAnim> {
        std::sync::Arc::new(benilla_formats::RgbAnim {
            period: 2.0,
            step: false,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, [0.0; 3]), (2.0, [1.0; 3])],
        })
    }

    /// A registered material stands while any holder keeps it, and leaves the registry, freeing
    /// its slot, once its last handle drops and the store reports it unused; the registry asks the
    /// store only on such frames.
    #[test]
    fn a_dropped_material_leaves_the_registry() {
        use benilla_assets::materials::WowModelMaterial;
        use bevy::asset::AssetPlugin;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<WowModelMaterial>()
            .init_resource::<UvAnimMaterials>()
            .init_resource::<TintAnimMaterials>()
            .init_resource::<crate::mat_anim_table::MatAnimTable>()
            .init_resource::<crate::model_render::FarSideTwins>()
            .add_systems(Update, tick_anim_materials);
        let handle = app
            .world()
            .resource::<Assets<WowModelMaterial>>()
            .reserve_handle();
        let id = handle.id();
        let slot = app
            .world_mut()
            .resource_mut::<crate::mat_anim_table::MatAnimTable>()
            .alloc()
            .expect("a fresh table has room");
        let mut entry = fx_entry(0.0);
        entry.slot = slot;
        app.world_mut()
            .resource_mut::<UvAnimMaterials>()
            .0
            .insert(id, entry);
        app.update();
        app.update();
        assert!(
            app.world()
                .resource::<UvAnimMaterials>()
                .0
                .contains_key(&id),
            "a held material keeps its entry"
        );
        drop(handle);
        for _ in 0..3 {
            app.update();
        }
        assert!(
            !app.world()
                .resource::<UvAnimMaterials>()
                .0
                .contains_key(&id),
            "the dropped material's entry is reaped"
        );
    }

    /// A rotation-only loop: a quarter turn about Z over two seconds, in file slot 0 only.
    fn quarter_turn() -> std::sync::Arc<benilla_formats::SeqLoops<[f32; 4]>> {
        const Q: f32 = std::f32::consts::FRAC_1_SQRT_2;
        const QUARTER: [f32; 4] = [0.0, 0.0, Q, Q];
        std::sync::Arc::new(
            benilla_formats::SeqLoops::new(vec![Some(benilla_formats::KeyAnim {
                period: 2.0,
                step: false,
                wrap: true,
                gseq: false,
                // 90° about Z = (0, 0, sin 45°, cos 45°).
                keys: vec![(0.0, [0.0, 0.0, 0.0, 1.0]), (2.0, QUARTER)],
            })])
            .expect("one animating slot"),
        )
    }

    /// `animates()` is not `uv_anim.is_some()`: a rotate-only batch moves, a constant does not.
    #[test]
    fn the_animates_predicate_sees_a_rotation_only_batch() {
        let rot_only = UvLoops {
            rot: Some(quarter_turn()),
            ..Default::default()
        };
        assert!(rot_only.single.is_none(), "the obvious channel is empty");
        assert!(rot_only.animates(), "and it still moves");

        let constant = UvLoops {
            single: Some(std::sync::Arc::new(benilla_formats::UvAnim {
                period: 0.0,
                step: false,
                wrap: false,
                gseq: false,
                keys: vec![(0.0, [0.25, 0.0])],
            })),
            ..Default::default()
        };
        assert!(constant.any(), "it has a channel");
        assert!(
            !constant.animates(),
            "…but a period-0 translation is a seed, never a per-frame sample"
        );
        assert!(!UvLoops::default().animates());
    }

    #[test]
    fn a_shared_entry_turns_on_the_scene_clock() {
        let e = UvAnimEntry {
            anim: UvLoop::Shared(None),
            slot: 4,
            seed: [0.0, 0.0],
            affine: Some(UvAffine {
                rot: Some(quarter_turn()),
                scale: None,
                slot: 5,
            }),
            stage1: None,
        };
        // No translation channel: its row stays at zero.
        assert_eq!(e.delta(1.0, 1.0, None), [0.0, 0.0, 0.0, 0.0]);
        // Half-way through the turn the lerp `(0, 0, 0.35355, 0.85355)` is normalised as 12340
        // does (`0x982570`, one Newton step at `|q|²` 0.853553) to `(0, 0, 0.382643, 0.923782)`:
        // `c = 1 − 2z² = 0.707169` and `s = 2zw = 0.706957`. The raw lerp gave 0.75 and 0.60355.
        let (slot, row) = e.affine(1.0, 1.0, None).expect("the affine row");
        assert_eq!(slot, 5);
        assert!(
            (row[0] + 0.292_831).abs() < 1e-5 && (row[1] - 0.706_957).abs() < 1e-5,
            "the normalised lerp at t = 1 s of a 2 s turn: {row:?}"
        );
        assert!(
            row[2].abs() < 1e-6 && row[3].abs() < 1e-6,
            "no scaling authored, so the scale half is the identity: {row:?}"
        );
        let later = e.affine(1.5, 1.5, None).expect("the affine row").1;
        assert!(
            (later[1] - row[1]).abs() > 1e-2,
            "the shared lane's affine must move with the scene clock: {row:?} vs {later:?}"
        );
    }

    #[test]
    fn the_effect_lane_reads_its_own_play_head() {
        let anim = uv_loop();
        let want = anim.sample(0.75);
        for (attached_at, now) in [(0.0_f32, 0.75_f32), (600.0, 600.75), (600.0, 12.0)] {
            let d = fx_entry(attached_at).delta(now, f64::from(now), Some((0, 0.75)));
            assert!(
                (d[0] - benilla_assets::quantize(want[0], 4096.0)).abs() < 1e-4
                    && (d[1] - benilla_assets::quantize(want[1], 4096.0)).abs() < 1e-4,
                "attach {attached_at}, scene {now}: the play head decides, {d:?}"
            );
        }
    }

    #[test]
    fn a_player_less_effect_falls_back_to_its_age() {
        let anim = uv_loop();
        let want = anim.sample(0.5);
        let d = fx_entry(600.0).delta(600.5, 600.5, None);
        assert!(
            (d[0] - benilla_assets::quantize(want[0], 4096.0)).abs() < 1e-4,
            "age 0.5 s at scene 600.5 s: {d:?}"
        );
    }

    #[test]
    fn the_effect_lane_samples_rotation_and_scale_on_the_same_clock() {
        let mut e = fx_entry(100.0);
        assert!(
            e.affine(100.5, 0.0, Some((0, 0.5))).is_none(),
            "a translation-only transform takes no affine row"
        );
        e.affine = Some(UvAffine {
            rot: None,
            scale: Some(std::sync::Arc::new(
                benilla_formats::SeqLoops::new(vec![Some(benilla_formats::UvAnim {
                    period: 2.0,
                    step: false,
                    wrap: false,
                    gseq: false,
                    keys: vec![(0.0, [1.0, 1.0]), (2.0, [0.25, 0.25])],
                })])
                .expect("one animating slot"),
            )),
            slot: 12,
        });
        let (slot, row) = e
            .affine(100.0, 0.0, Some((0, 1.0)))
            .expect("the affine row");
        assert_eq!(slot, 12);
        // Half-way: scale 0.625, encoded `sx − 1`; no rotation, so `cos − 1` and `sin` are zero.
        assert!(
            row[0].abs() < 1e-6 && row[1].abs() < 1e-6,
            "no rotation authored: {row:?}"
        );
        assert!(
            (row[2] + 0.375).abs() < 1e-3 && (row[3] + 0.375).abs() < 1e-3,
            "scale 0.625 as a delta from the identity: {row:?}"
        );
    }

    fn uv_loop() -> std::sync::Arc<benilla_formats::UvAnim> {
        std::sync::Arc::new(benilla_formats::UvAnim {
            period: 2.0,
            step: false,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, [0.1, 0.2]), (1.0, [0.5, 0.6]), (2.0, [0.1, 0.2])],
        })
    }

    #[test]
    fn the_delta_reproduces_the_old_absolute_write() {
        let anim = uv_loop();
        let seed = anim.sample(0.0);
        let entry = UvAnimEntry {
            anim: UvLoop::Shared(Some(anim.clone())),
            slot: 3,
            seed,
            affine: None,
            stage1: None,
        };
        for t in [0.0_f32, 0.35, 1.0, 1.7] {
            let d = entry.delta(t, f64::from(t), None);
            let s = anim.sample(t);
            let old = [
                benilla_assets::quantize(s[0], 4096.0),
                benilla_assets::quantize(s[1], 4096.0),
            ];
            assert_eq!(
                seed[0] + d[0],
                old[0],
                "t={t}: shader fold == old write (u)"
            );
            assert_eq!(
                seed[1] + d[1],
                old[1],
                "t={t}: shader fold == old write (v)"
            );
            assert_eq!(d[2], 0.0);
            assert_eq!(d[3], 0.0);
        }
    }

    /// A lava bubble's shape: slot 0 bakes nothing and slot 1 the flipbook.
    #[test]
    fn the_per_placement_lane_reads_its_hosts_sequence() {
        let seqs = std::sync::Arc::new(
            benilla_formats::SeqLoops::new(vec![
                None, // slot 0: the dead hold the shared lane is pinned to
                Some(benilla_formats::UvAnim {
                    period: 4.0,
                    step: true,
                    wrap: true,
                    gseq: false,
                    keys: vec![(0.0, [0.0, 0.0]), (2.0, [0.0, 0.605])],
                }),
            ])
            .expect("slot 1 animates"),
        );
        let entry = UvAnimEntry {
            anim: UvLoop::PerSeq {
                seqs,
                host: Entity::from_raw_u32(7).expect("a valid test entity"),
            },
            slot: 5,
            seed: [0.0, 0.0],
            affine: None,
            stage1: None,
        };
        // On slot 1, past its step key: the whole V flip shows.
        let d = entry.delta(0.0, 0.0, Some((1, 3.0)));
        assert!(
            (d[1] - 0.605).abs() < 1e-3,
            "the flipbook's V offset: {d:?}"
        );
        // Slot 0 has no loop: the zero offset, here the built seed.
        assert_eq!(entry.delta(0.0, 0.0, Some((0, 3.0))), [0.0; 4]);
        // An unresolvable host degrades to the same identity, never a shared-clock sample.
        assert_eq!(entry.delta(99.0, 99.0, None), [0.0; 4]);
    }

    /// Registering the same id twice with a UV rotation allocates its affine row once.
    #[test]
    fn a_second_registration_does_not_take_a_second_affine_row() {
        use benilla_assets::materials::WowModelMaterial;
        let mut reg = UvAnimMaterials::default();
        let mut table = crate::mat_anim_table::MatAnimTable::default();
        let mut materials = bevy::asset::Assets::<WowModelMaterial>::default();
        let id = materials.reserve_handle().id();
        // The entry `register_uv` leaves behind; the store has no GPU buffer in a unit test.
        reg.0.insert(
            id,
            UvAnimEntry {
                anim: UvLoop::Shared(None),
                slot: table.alloc().expect("a fresh table has room"),
                seed: [0.0, 0.0],
                affine: None,
                stage1: None,
            },
        );
        let rot = Some(quarter_turn());
        attach_affine(&mut reg, &mut table, &mut materials, id, rot.clone(), None);
        let free_after_first = table.free_remaining();
        let slot = reg.0[&id]
            .affine
            .as_ref()
            .expect("the first call takes the affine row")
            .slot;
        attach_affine(&mut reg, &mut table, &mut materials, id, rot, None);
        assert_eq!(
            table.free_remaining(),
            free_after_first,
            "the second registration allocates nothing"
        );
        assert_eq!(
            reg.0[&id].affine.as_ref().map(|a| a.slot),
            Some(slot),
            "and keeps the first row"
        );
    }

    /// A placement's tint follows the sequence its host plays, a constant black one included; with
    /// no host yet it stays at the seed, so an unseen black glow never flashes white.
    #[test]
    fn a_per_placement_tint_reads_the_playing_slot_and_waits_at_its_seed() {
        let held = |c: [f32; 3]| benilla_formats::RgbAnim {
            period: 0.0,
            step: false,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, c)],
        };
        let seqs =
            benilla_formats::SeqLoops::new(vec![Some(held([0.0; 3])), Some(held([1.0, 0.0, 0.0]))]);
        let entry = TintAnimEntry {
            anim: TintLoop::PerSeq {
                seqs: std::sync::Arc::new(seqs.expect("two slots")),
                host: Entity::PLACEHOLDER,
            },
            slot: 1,
            seed: [0.0; 3],
        };
        assert_eq!(entry.delta(0.0, 0.0, None), [0.0; 4]);
        assert_eq!(entry.delta(0.0, 0.0, Some((0, 0.3))), [0.0; 4]);
        assert_eq!(entry.delta(0.0, 0.0, Some((1, 0.3))), [1.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn the_tint_delta_reproduces_the_old_absolute_write() {
        let anim = std::sync::Arc::new(benilla_formats::RgbAnim {
            period: 1.0,
            step: false,
            wrap: true,
            gseq: false,
            keys: vec![(0.0, [1.0, 0.5, 0.25]), (1.0, [1.0, 0.5, 0.25])],
        });
        let seed = {
            let s = benilla_assets::quant255(anim.sample(0.0));
            [s[0], s[1], s[2]]
        };
        let entry = TintAnimEntry {
            anim: TintLoop::Shared(anim.clone()),
            slot: 4,
            seed,
        };
        let d = entry.delta(0.4, 0.4, None);
        let old = benilla_assets::quant255(anim.sample(0.4));
        for i in 0..3 {
            assert_eq!(seed[i] + d[i], old[i], "channel {i}");
        }
    }
}
