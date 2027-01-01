//! M2 particle emitters, simulated on the CPU as the reference client does: each
//! [`ParticleEmitter`] ages and integrates its pool every frame and expands it into camera-facing
//! quads in the shared effect stream ([`buffer::EffectQuads`]) that the effect lane ([`render`])
//! draws. File flag `0x10` picks a particle's storage frame, and so whether a moving host leaves a
//! trail; colour, alpha, size and texture cell follow the [`benilla_formats::OverLife`] channels
//! by normalized age, each particle varying its life, size and spin by its own birth rolls.

use benilla_assets::ModelEmitter;
use benilla_formats::{ParamsNow, ParticleEmitterDef};
use bevy::prelude::*;

#[cfg(test)]
pub(crate) mod animate_list_tests;
pub mod buffer;
mod depthdump;
mod dumps;
pub(crate) mod emit;
mod emitdump;
mod ground_map;
mod model;
mod quads;
pub mod render;
pub(crate) mod sim;

use emit::{emit_local, next_u32, rand01, rand_s11};
use sim::simulate_particles;
// The water-plane classification, shared with the ribbon sim.
pub(crate) use sim::{far_side_of_water, model_far_side, water_height, WaterInterleave};

/// The largest pool of a child emitter (`0x97ee91`); a parent's has no bound of its own.
const MAX_CHILD_POOL: usize = 0x1000;

/// The vertices one emitter draws at most (`0xaa2ca4`), a child as well as its parent.
const MAX_DRAWN_VERTS: usize = 0x4000;

/// The emission scalar, the particle manager's global scale, which only the `particleDensity`
/// callback (`0x78d860`) writes, through its setter (`0x980f70`).
#[derive(Resource)]
pub struct ParticleTuning {
    /// It scales emission rate only (its getter's two callers are the spawn-count `fmul`s), never
    /// size, alpha or draw distance.
    pub(crate) density: f32,
}

impl Default for ParticleTuning {
    fn default() -> Self {
        Self { density: 1.0 }
    }
}

impl ParticleTuning {
    /// The scale setter (`0x980f70`): clamp to [0.0, 1.0] and store.
    pub fn set_density(&mut self, density: f32) {
        self.density = density.clamp(0.0, 1.0);
    }

    pub fn density(&self) -> f32 {
        self.density
    }
}

/// Keeps an emitter's full rate at any distance: its flag `0x400000`, at which `0x97d8cf` jumps
/// past the distance factor. A recursion model's child emitters never carry it (`0x97ae00` sets
/// only their `0x1`).
#[derive(Component, Clone, Copy, Debug)]
pub struct FullEmissionRate;

/// One live particle, in the frame file flag `0x10` picks. Clear (world mode): `pos`/`vel` are
/// world coordinates, Bevy axes (a transport's deck while riding one); the birth bakes bone pose,
/// rotation, scale and position through the live emitter matrix and the draw folds nothing back
/// (omits `rt+0x1fc`), so a moving host leaves a trail. Set (model mode): `pos`/`vel` are WoW model
/// space, Z up, and the draw re-applies the live placement, the rigid ride of a carried torch.
struct Particle {
    pos: Vec3,
    vel: Vec3,
    age: f32,
    /// `max(lifespan + life_seed·lifespanVary, 1 ms)` against the emitter's live lifespan,
    /// refreshed every frame (`0x97de97`; it animates: Frost Nova's runs 0.47 to 0.80 s). The
    /// particle dies at `age >= life`, and its over-life channels normalize by it.
    life: f32,
    /// The birth roll that varies the life, a fixed16 in [−1, 1] (particle `+0x1c`, `0x9798ec`).
    life_seed: f32,
    /// The size variance roll per axis (`0x97a04b`); `[1, 1]` without variance.
    size_mul: [f32; 2],
    /// The rolled base rotation and spin, rad and rad/s (`0x97a130`).
    base_spin: f32,
    spin: f32,
    /// The random head cell of a random-cell emitter (`0x979f8a`), else 0.
    cell: u16,
    /// A random twinkle-table phase; the reference hashes the particle's pointer to the same end.
    phase: u32,
    /// `particle+0xd` bit 1: the first integrate skips the follow-delta add.
    fresh: bool,
}

/// Geometry-particle tumble state, kept parallel to [`ParticleEmitter::particles`] only when
/// [`ParticleEmitter::geometry`] is authored so quad particles stay within one 64-byte cache line.
#[derive(Clone, Copy)]
struct ModelTumble {
    quat: Quat,
    angvel: Vec3,
}

/// One birth's per-particle rolls. The reference keeps a seed per particle and re-rolls the same
/// values from it every frame (`0x97a130`, `0x979e90`); rolled once here, they are the same.
struct BirthRolls {
    life_seed: f32,
    size_mul: [f32; 2],
    base_spin: f32,
    spin: f32,
    cell: u16,
}

impl BirthRolls {
    fn roll(def: &ParticleEmitterDef, rng: &mut u32) -> Self {
        let life_seed = rand_s11(rng);
        // Size variance: `max(1 + S11·vary, 1e-4)`, one roll for both axes unless per-axis.
        let vary = |v: f32, r: f32| (1.0 + r * v).max(1e-4);
        let size_mul = if def.scale_vary_per_axis() {
            [
                vary(def.scale_vary[0], rand_s11(rng)),
                vary(def.scale_vary[1], rand_s11(rng)),
            ]
        } else if def.scale_vary[0] != 0.0 {
            [vary(def.scale_vary[0], rand_s11(rng)); 2]
        } else {
            [1.0; 2]
        };
        // Spin: each value rolls `x + S11·vary` only where its variance is non-zero.
        let mut spun = |x: f32, v: f32| if v != 0.0 { x + rand_s11(rng) * v } else { x };
        let base_spin = spun(def.base_spin, def.base_spin_vary);
        let spin = spun(def.spin, def.spin_vary);
        // A random cell: `(rand · cells) >> 32` (`0x979fa0`).
        let cell = if def.random_cell() {
            let cells = u64::from(def.tile_rows) * u64::from(def.tile_cols);
            ((u64::from(next_u32(rng)) * cells) >> 32) as u16
        } else {
            0
        };
        Self {
            life_seed,
            size_mul,
            base_spin,
            spin,
            cell,
        }
    }

    /// The particle at birth, its life against the emitter's current `lifespan`.
    #[allow(clippy::too_many_arguments)] // one birth's whole state, in the sim's order
    fn particle(
        self,
        def: &ParticleEmitterDef,
        lifespan: f32,
        pos: Vec3,
        vel: Vec3,
        age: f32,
        phase: u32,
    ) -> Particle {
        Particle {
            pos,
            vel,
            age,
            life: life_of(lifespan, self.life_seed, def.lifespan_vary),
            life_seed: self.life_seed,
            size_mul: self.size_mul,
            base_spin: self.base_spin,
            spin: self.spin,
            cell: self.cell,
            phase,
            fresh: true,
        }
    }
}

/// A particle's life: `max(lifespan + seed·vary, 0.001)` (`0x97de97`, 1 ms at `[0x9e1134]`).
fn life_of(lifespan: f32, seed: f32, vary: f32) -> f32 {
    (lifespan + seed * vary).max(0.001)
}

impl ParticleEmitter {
    /// The rig bone this emitter is mounted on, which the depth probes filter by.
    pub fn bone(&self) -> u16 {
        self.def.bone
    }
}

/// One spawned emitter: def, placement, live pool and emission state.
#[derive(Component)]
pub struct ParticleEmitter {
    def: ParticleEmitterDef,
    /// Model to world, Bevy space, refreshed from [`Self::owner`] when set.
    placement: Transform,
    /// World-mode particles' frame: world, or a ridden transport's deck ([`crate::ride_frame`]), as
    /// the reference divides the ride matrix out at birth (`rt+0x1fc = srcMx · A⁻¹`) and folds it
    /// back at draw (`= A · T · S`), so a rider's cloud does not trail the vehicle.
    pub(crate) ride: crate::ride_frame::StoredFrame,
    /// The entity followed, whose world transform becomes [`Self::placement`] each frame.
    owner: Option<Entity>,
    on_owner_loss: OwnerLoss,
    /// Draining after the owner's loss: no emission, the pool ages out in place, then despawns, as
    /// the reference's live-particles latch keeps a disabled emitter ticking.
    draining: bool,
    /// The model instance whose composed alpha multiplies this cloud: `0x830c05` clamps the
    /// model's `+0x198` (`0x82f26e`, stored `0x82f279`) into `emitter+0x130` (`0x830c29`), which
    /// `0x979dc4` and `0x97a77c` multiply into the sampled over-life alpha. A doodad multiplies
    /// its distance fade.
    alpha_src: Option<Entity>,
    /// What [`Self::alpha_src`] last gave, for the particles that outlive it.
    kept_alpha: crate::model_fade::KeptAlpha,
    alpha: f32,
    /// The model frame's pane alpha (12340's model `+0x178` folded into `+0x198` at `0x82f26e`,
    /// which `0x830c05` clamps into the emitter's `+0x130`), set per frame by a UI tile or booth
    /// pane; 1.0 in the world.
    pane_alpha: f32,
    /// The model (never the bone joint) whose live translation is this pool's sort point, and
    /// only that: a world-mode store is frozen at birth. `None` sorts at the spawn placement.
    anchor: Option<Entity>,
    /// The object's light node ([`crate::interior::ParticleLight`]), held so a lit child wired
    /// under an unlit parent can register its edge late ([`wire_child_emitters`]).
    light_node: Option<Entity>,
    /// The anchor's last known world translation, kept so a draining pool stays in place.
    anchor_pos: Vec3,
    particles: Vec<Particle>,
    /// Per-particle orientation and angular velocity, populated only for geometry emitters.
    tumble: Vec<ModelTumble>,
    /// Cached `(eye_submerged, far_side)` verdict for static doodads (`owner` and `anchor` both
    /// `None`), invalidated whenever `WaterIndex` changes or the eye crosses the water surface.
    water_cache: Option<(bool, bool)>,
    accumulator: f32,
    /// The slots of the pool ([`pool_slots`]), which only grow.
    pool: usize,
    /// The emitter origin's world position last frame, the reference's `rt+0x248`: the delta behind
    /// follow-delta and velocity inherit.
    emitter_prev: Option<Vec3>,
    /// Velocity inherit (file flag `0x40`): the ~30 Hz trigger accumulator (`rt+0x254`) and the
    /// velocity held between triggers (`rt+0x258`).
    inherit_accum: f32,
    inherit_vel: Vec3,
    /// Last frame's `enabled && rate > 0`: a burst emitter (file flag `0x8000`) births its one
    /// `ftol(rate)` puff on the rising edge (the reference's `block+0x168`).
    gate_prev: bool,
    /// The last sampled parameter tracks and base rate, held while the enable track is zero once
    /// the model has animated at full alpha (`0x82d3e3`-`0x82d3f3` skips every track sample past
    /// `model+0x90`, set at `0x828f7b` when `0x828f6d` finds `+0x198` equal to 1.0).
    params_now: ParamsNow,
    rate_now: f32,
    /// Seconds since spawn, the clip clock of a pinned lane's rate track.
    age: f32,
    /// The entity whose live `AnimPlayer` picks the sequence and clip time the tracks sample.
    host: Option<Entity>,
    /// The sequence slot the timing samples: the idle seed, then the rig's or host's resolved one.
    seq: Option<usize>,
    rng: u32,
    /// The owner's reach in world yards, the draw-order rung ([`owner_last_bias`]) of this cloud
    /// and its children, which draw at the parent's anchor and so must clear the parent's owner.
    owner_reach: f32,
    /// [`EmitterFrames::sort_group`].
    sort_group: Option<u64>,
    /// [`EmitterFrames::sort_host`].
    sort_host: Option<Entity>,
    /// The owner's model-local bound sphere, for the water-plane classification.
    water_bound: (Vec3, f32),
    /// No quads until it is resident, or the engine fallback flashes through the additive blend.
    texture: Handle<Image>,
    /// The model root whose scene animate list membership governs this cloud's tick
    /// (`0x821bfd` -> `0x828a00` -> `0x8309c0` -> `0x97eb10`): a placed doodad's
    /// [`crate::doodad_anim::DoodadAnimHost`] or a unit's or GameObject's
    /// [`crate::scene_list::SceneAnimLinked`]; `None` follows the draw set alone. An attached child
    /// model under another root is reached only while the parent's attachment visibility track
    /// shows its slot (`0x82e550` -> `0x82e5b8`, read at `0x828f50`/`0x828f57`).
    link_root: Option<Entity>,
    /// True while the cloud did not draw this frame (unlinked or outside the draw set); a
    /// gated pool pushes no quads and hides its model instances.
    gated: bool,
    /// The owner's freeze, for a scene its camera cannot report (all `<Model>` tile panes share one
    /// camera): it holds pool and age, but never on a [`Self::draining`] emitter.
    frozen: bool,
    /// The seconds a frame scene's cloud has stood out of its frame's walk
    /// ([`crate::scene_list::FrameReach`]) while the scene's clock ran on: its model's scene time
    /// since it last animated (`model+0x8c`), which its next animate steps by
    /// (`0x828ccc`-`0x828cfe`).
    away: f32,
    /// A frame scene's cloud that passed its frame's walk in this frame's step, so it may have
    /// drawn: only these can have draws for the click's frame to withdraw
    /// ([`Self::walked_in_frame`]).
    walked: bool,
    /// The pending recursion model; [`wire_child_emitters`] turns up to 4 of its emitters into
    /// [`Self::children`].
    recursion: Option<Handle<benilla_assets::M2Model>>,
    /// Child emitters, driven once per live parent particle per frame, never ambiently.
    children: Vec<ChildEmitter>,
    /// The geometry model: when authored, particles draw as its instances instead of quads
    /// ([`model::update_model_particles`]).
    geometry: Option<Handle<benilla_assets::M2Model>>,
    /// One instance per drawn particle, grown on demand and hidden past the live count.
    model_instances: Vec<model::ModelInstance>,
    /// The half-extent unit ([`quads::DrawFrame::size_scale`]): a yard, or a UI tile's pixels.
    size_scale: f32,
    /// The render-target rectangle, in pixels, this cloud is confined to ([`Self::set_clip`]).
    pub(crate) clip: Option<Vec4>,
    /// The def's half of the GPU pool record, built on the first drawn frame; the inner `None`
    /// marks a pool the CPU writer takes.
    gpu_template: Option<Option<Box<buffer::GpuPool>>>,
}

/// An emitter's drawn alpha: its source model's render alpha, a placed doodad's distance fade,
/// and its model frame's pane alpha (12340 folds model `+0x178` into `+0x198` at `0x82f26e`,
/// stored at `0x82f279`, which `0x830c05` clamps into the emitter's `+0x130` at `0x830c29`).
pub(crate) fn emitter_alpha(source: f32, fade: f32, pane: f32) -> f32 {
    source * fade * pane
}

/// A child emitter: the recursion model's def, texture and pool, drawn at the parent's anchor.
struct ChildEmitter {
    def: ParticleEmitterDef,
    texture: Handle<Image>,
    particles: Vec<Particle>,
    accumulator: f32,
    /// As [`ParticleEmitter`]'s, times the slots its parent asks for ([`Self::grow_pool`]).
    pool: usize,
    gate_prev: bool,
    /// The values the emitter was built with (`0x833c02`-`0x833cdd`, `0x833bf3`-`0x833c00`); its
    /// recursion model never animates, so they never change.
    built_params: ParamsNow,
    built_rate: f32,
    rng: u32,
    /// As [`ParticleEmitter`]'s.
    gpu_template: Option<Option<Box<buffer::GpuPool>>>,
}

/// Marks a geometry-particle instance ([`model`]), keeping the sim's reads and writes disjoint.
#[derive(Component)]
pub struct ChildDraw;

/// An entity no effect sim writes: never an emitter, a child draw or a ribbon strip.
pub(crate) type NoEffect = (
    Without<ParticleEmitter>,
    Without<ChildDraw>,
    Without<crate::ribbons::RibbonTrail>,
);

/// A scene object the effect sims write, filtered off every other effect writer's entities.
pub(crate) type EffectWrite = (
    crate::view::SceneObject,
    Without<ParticleEmitter>,
    Without<ChildDraw>,
);

impl ChildEmitter {
    /// Grow the pool with the parent's: the child's own slots once per slot the parent asks for
    /// (`0x97ee50`-`0x97eea0`).
    fn grow_pool(&mut self, parent_slots: usize) {
        let own = pool_slots(
            self.built_params.lifespan,
            self.def.lifespan_vary,
            self.built_rate,
            self.def.rate_vary,
        );
        let slots = own.saturating_mul(parent_slots).min(MAX_CHILD_POOL);
        self.pool = self.pool.max(slots);
    }
}

#[cfg(test)]
impl ChildEmitter {
    fn bare(def: ParticleEmitterDef) -> Self {
        let built_params = def.params.built();
        let built_rate = def.timing.built_rate();
        Self {
            def,
            texture: Handle::default(),
            particles: Vec::new(),
            accumulator: 0.0,
            pool: MAX_CHILD_POOL,
            gate_prev: false,
            built_params,
            built_rate,
            rng: 7,
            gpu_template: None,
        }
    }
}

/// What a live pool does when its owner entity goes away, which only the spawn site knows. On a
/// ribbon trail it is a component, and a trail without one is freed.
#[derive(Component, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum OwnerLoss {
    /// The owner model was destroyed (an item replaced, a unit streamed out): free the pool with
    /// it, as the reference frees a model's emitters at its dtor.
    Free,
    /// The effect ended (a missile impacted): stop emitting and let the pool age out in place, as
    /// the reference's model outlives its draining emitters.
    #[default]
    Drain,
}

/// The live entities an emitter rides, named so a call site cannot swap them.
#[derive(Clone, Copy, Default)]
pub struct EmitterFrames {
    /// The entity whose live transform is the placement: `(entity, [0; 3])` for a whole model,
    /// `(joint, bone_pivot)` on an animated bone; `None` for a static doodad.
    pub owner: Option<(Entity, [f32; 3])>,
    /// The cloud anchor: the model, never the bone ([`ParticleEmitter::anchor`]).
    pub anchor: Option<Entity>,
    /// The model instance whose render alpha multiplies these particles.
    pub alpha: Option<Entity>,
    /// The light node: a creature's root, an equipped item's wearer (the reference aliases the
    /// wearer's collector into each attached model); `None` for a doodad, a WMO prop or a booth.
    pub light_node: Option<Entity>,
    /// What losing `owner` means ([`OwnerLoss`]).
    pub on_owner_loss: OwnerLoss,
    /// The model instance ([`crate::model_render::M2BatchSort::group`]) among whose transparent
    /// batches the cloud sorts; `None`, for a model whose batches carry no key, draws it after them.
    pub sort_group: Option<u64>,
    /// The model at the head of an attached model's chain of parents, whose origin is the cloud's
    /// sort depth ([`crate::model_render::M2BatchSort::hung_from`]); `None` sorts at `anchor`.
    pub sort_host: Option<Entity>,
    /// The model root whose animate list membership gates this cloud's tick; `None` for an
    /// effect with no scene model.
    pub link_root: Option<Entity>,
}

impl ParticleEmitter {
    /// Live particle count, for the perf probe ([`crate::capture`]).
    pub fn live(&self) -> usize {
        self.particles.len()
    }

    /// Set the half-extent unit; a UI model tile passes the reference's pixels per model unit.
    pub fn set_size_scale(&mut self, size_scale: f32) {
        self.size_scale = size_scale;
    }

    /// Confine this cloud's quads to a UI tile's cell of the shared atlas, in pixels
    /// ([`crate::particles::buffer::EffectDrawSpec::clip`]), as the reference draws each `<Model>`
    /// with the widget's rect as its viewport; `None` draws over the whole target.
    pub fn set_clip(&mut self, clip: Option<Vec4>) {
        if self.clip != clip {
            self.clip = clip;
        }
    }

    /// Scale this cloud by its model frame's pane alpha; 12340 multiplies the model's `+0x178`
    /// into `+0x198` (`0x82f26e`) and clamps that into the emitter's `+0x130` (`0x830c05`).
    pub fn set_alpha(&mut self, alpha: f32) {
        self.pane_alpha = alpha;
    }

    /// Freeze or thaw this cloud from the owner's side ([`Self::frozen`]). Thawing clears
    /// [`Self::gated`], so the cloud draws from its next step.
    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen;
        if !frozen {
            self.gated = false;
        }
    }

    /// Whether the owner froze this cloud, so an owner can skip a same-value write.
    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// The model a frame scene's walk must reach for this cloud to tick and draw
    /// ([`crate::scene_list::FrameReach`]): its anchor, else its alpha source, else its owner.
    pub fn frame_model(&self) -> Option<Entity> {
        self.anchor.or(self.alpha_src).or(self.owner)
    }

    /// A frame scene's cloud that passed its frame's walk in this frame's step (it may have drawn):
    /// every draw it made this frame carries it as producer, and no other frame scene's cloud has
    /// one.
    pub fn walked_in_frame(&self) -> bool {
        self.walked
    }

    /// Marks the cloud as past its frame's walk in this frame's step, for dependent-crate tests
    /// that draw without the sim.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_walked_for_test(&mut self) {
        self.walked = true;
    }

    /// [`EmitterFrames::sort_group`], for dependent-crate tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn sort_group(&self) -> Option<u64> {
        self.sort_group
    }

    /// [`EmitterFrames::sort_host`], for dependent-crate tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn sort_host(&self) -> Option<Entity> {
        self.sort_host
    }

    /// The authored def, for the particle census probe ([`crate::capture`]).
    pub fn def(&self) -> &ParticleEmitterDef {
        &self.def
    }

    /// The particle texture, for the phase probe ([`crate::capture`]).
    pub fn texture(&self) -> &Handle<Image> {
        &self.texture
    }

    /// The owner-last rung ([`owner_last_bias`]), which geometry particles share too: the
    /// reference draws a model's emitters in one bracket.
    pub(super) fn owner_rung(&self) -> f32 {
        owner_last_bias(self.owner_reach)
    }

    /// Whether this emitter drew this frame: linked and admitted by its draw set.
    pub fn drawn(&self) -> bool {
        !self.gated
    }

    /// This frame's model render alpha, for the geometry-particle lane's `MeshTag`.
    pub fn render_alpha(&self) -> f32 {
        self.alpha
    }

    /// The model instance this emitter belongs to, by which an effect lane finds its emitters.
    pub fn anchor(&self) -> Option<Entity> {
        self.anchor
    }

    /// The emission clock's host ([`EmitClock::Host`]); `None` for a pinned or effect clock.
    pub fn emit_host(&self) -> Option<Entity> {
        self.host
    }

    /// Switch to [`OwnerLoss::Drain`]: the effect is ending, so its particles finish rather than
    /// pop. The reference's effect teardown only hides and queues the node, which stops emission;
    /// the draw admits by live-particle count (`emitter+0x64`), so the survivors age out, and the
    /// reference frees the node once the model's `+0x3d8` reads zero. An attached instance
    /// spawns `Free`, since a model dtor frees its emitters at once.
    pub fn drain_on_owner_loss(&mut self) {
        self.on_owner_loss = OwnerLoss::Drain;
    }

    /// Switch to [`OwnerLoss::Free`]: the effect is released, so its particles go with it.
    pub fn free_on_owner_loss(&mut self) {
        self.on_owner_loss = OwnerLoss::Free;
    }

    /// Whether losing its owner leaves its live particles to finish ([`OwnerLoss::Drain`]).
    pub fn drains_on_owner_loss(&self) -> bool {
        self.on_owner_loss == OwnerLoss::Drain
    }

    /// The cloud's live world anchor, the census probe's distance subject.
    pub fn anchor_world(&self) -> Vec3 {
        self.anchor_pos
    }

    /// The largest half-extent of a live quad as the writer draws it, the census probe's size.
    pub fn max_quad_half(&self) -> f32 {
        let frame = quads::DrawFrame {
            anchored: !self.def.model_space(),
            ride: self.ride,
            alpha: self.alpha,
            size_scale: self.size_scale,
        };
        let axis = if self.def.xy_quad() {
            quads::plane_axes(&frame, &self.placement).0.length()
        } else {
            1.0
        };
        self.particles
            .iter()
            .map(|p| {
                let [x, y] = quads::particle_half(&self.def, &self.placement, p, self.size_scale);
                x.max(y) * axis
            })
            .fold(0.0, f32::max)
    }

    /// The cloud's world centroid, plane normal, RMS thickness and RMS in-plane radius as the
    /// quads draw it, the census probe's orientation measure; `None` under 4 particles.
    pub fn cloud_fingerprint(&self) -> Option<(Vec3, Vec3, f32, f32)> {
        if self.particles.len() < 4 {
            return None;
        }
        let anchored = !self.def.model_space();
        let world: Vec<Vec3> = self
            .particles
            .iter()
            .map(|p| {
                if anchored {
                    self.ride.to_world(p.pos)
                } else {
                    self.placement
                        .transform_point(benilla_assets::coords::wow_to_bevy([
                            p.pos.x, p.pos.y, p.pos.z,
                        ]))
                }
            })
            .collect();
        let n = world.len() as f32;
        let centroid = world.iter().sum::<Vec3>() / n;
        // The normal crosses the covariance's two largest axes, found by power iteration.
        let mut cov = Mat3::ZERO;
        for w in &world {
            let d = *w - centroid;
            cov += Mat3::from_cols(d * d.x, d * d.y, d * d.z);
        }
        let power = |m: &Mat3, seed: Vec3| {
            let mut v = seed;
            for _ in 0..32 {
                let next = *m * v;
                if next.length_squared() < 1e-12 {
                    return seed.normalize_or(Vec3::X);
                }
                v = next.normalize();
            }
            v
        };
        let v1 = power(&cov, Vec3::new(0.7, 0.5, 0.5));
        // Deflate v1, then find the second axis in the remaining plane.
        let l1 = (cov * v1).dot(v1);
        let deflated = cov - Mat3::from_cols(v1 * v1.x, v1 * v1.y, v1 * v1.z) * l1;
        let v2 = power(&deflated, v1.any_orthonormal_vector());
        let normal = v1.cross(v2).normalize_or(Vec3::Y);
        let (mut thick2, mut radial2) = (0.0f32, 0.0f32);
        for w in &world {
            let d = *w - centroid;
            let t = d.dot(normal);
            thick2 += t * t;
            radial2 += d.length_squared() - t * t;
        }
        Some((centroid, normal, (thick2 / n).sqrt(), (radial2 / n).sqrt()))
    }
}

/// A placed model's cull sphere, fade and rooms, on its host and on each emitter, which takes the
/// distance fade from it. An emitter of a model the culls left out does not draw, though it still
/// ticks while its model is linked in the animate list (`0x821bfd` -> `0x828a00` -> `0x8309c0` ->
/// `0x97eb10`, which a doodad rejected within 10 yd joins at `0x799a79` -> `0x799aab`); unlinked it
/// freezes. Entity-owned emitters carry none: server visibility bounds them.
#[derive(Component, Clone)]
pub struct EmitterFade {
    /// The owner doodad's world bounding-sphere radius, for the far-clip and window tests.
    pub radius: f32,
    /// The owner's placed box's largest side, which picks the fade level
    /// ([`crate::model_fade::fade_level`]).
    pub size: f32,
    /// The owner's world bbox centre, which the fade measures to, not the emitter's position.
    pub center: Vec3,
    /// The WMO placement whose doodad set holds the owner (`None` for an ADT doodad), whose group
    /// culls and room walk judge it.
    pub(crate) instance: Option<Entity>,
    /// The rooms of [`Self::instance`] naming the owner, built with it in `terrain_stream::spawn`:
    /// the reference admits a WMO prop to the frame's scene only for the groups its portal walk
    /// reaches, so a prop in a culled room has no emitters to tick. By value, since a `WmoGroupVis`
    /// component would enlist the emitter in `apply_model_visibility`.
    pub(crate) room: Option<crate::wmo_portal::WmoGroupVis>,
    /// The map doodad flag `0x800` (`0x7beda0`/`0x7beda6` sets it from MDDF flag `0x1`), which
    /// skips the scene add's feather (`0x791d65`/`0x791d6a`): its chunk's class alone cuts it.
    pub(crate) no_fade: bool,
}

impl EmitterFade {
    /// The gate of a placement that is nobody's furniture, `center` in world space; a building's
    /// prop goes through [`crate::terrain_stream::emitter_fade`].
    pub(crate) fn sphere(radius: f32, center: Vec3) -> Self {
        Self {
            radius,
            // The sphere's own box, until the caller knows the placed one.
            size: radius * 2.0,
            center,
            instance: None,
            room: None,
            no_fade: false,
        }
    }

    /// The tag that draws the owner's batches with its rooms.
    pub(crate) fn room_tag(&self) -> Option<crate::wmo_portal::WmoGroupVis> {
        self.room.clone()
    }

    /// The gate of a placement that is nobody's furniture, for dependent-crate tests.
    #[cfg(feature = "test-support")]
    pub fn test_sphere(radius: f32, size: f32, center: Vec3) -> Self {
        Self {
            radius,
            size,
            center,
            instance: None,
            room: None,
            no_fade: false,
        }
    }

    /// The owner's distance-fade alpha, which multiplies its particles as it does its batches;
    /// the draw set ends at its zero. Def flag `0x800` (`0x791d65`/`0x791d6a`) keeps the 1.0
    /// `0x791d5a` loads at any distance: only the class of the cull that visits it cuts it
    /// (`0x7999bc`).
    pub fn distance_alpha(&self, cam_pos: Vec3) -> f32 {
        if self.no_fade {
            return 1.0;
        }
        crate::model_fade::doodad_fade_alpha(self.size, self.center.distance(cam_pos))
    }

    /// Whether a prop riding a moving object, which no map cull visits, is in the frame's draw set.
    /// The terms test its fade sphere (`[rec+0x68]`):
    /// 1. the size-levelled distance fade is above zero ([`crate::model_fade`]),
    /// 2. the sphere is inside the far-clip wall ([`crate::view::within_farclip`]), since term 1
    ///    admits a never-fading owner (a brazier) at any distance,
    /// 3. `lateral_in_frustum`, the side and near planes,
    /// 4. `exterior_admitted`: the reference draws a doodad admitted through the per-window
    ///    populate walk, and an unlinked one draws nothing.
    pub fn in_draw_set(
        &self,
        cam_pos: Vec3,
        cam_fwd: Vec3,
        farclip: f32,
        lateral_in_frustum: bool,
        exterior_admitted: bool,
    ) -> bool {
        self.distance_alpha(cam_pos) > 0.0
            && crate::view::within_farclip(farclip, cam_pos, cam_fwd, self.center, self.radius)
            && lateral_in_frustum
            && exterior_admitted
    }
}

/// Spawn an emitter for one [`ModelEmitter`] at `placement`; `None` when it would draw nothing.
pub fn spawn_emitter(
    commands: &mut Commands,
    emitter: &ModelEmitter,
    placement: Transform,
    frames: EmitterFrames,
    clock: EmitClock,
) -> Option<Entity> {
    // Perf-bisect kill-switch: $WOW_NO_PARTICLES spawns no emitters at all.
    if std::env::var_os("WOW_NO_PARTICLES").is_some() {
        return None;
    }
    // No texture: a quad emitter draws nothing, a geometry one keeps a never-resident default.
    let texture = match emitter.texture.clone() {
        Some(t) => t,
        None if emitter.geometry.is_some() => Handle::default(),
        None => return None,
    };
    let mut def = emitter.def.clone();
    let owner = frames.owner.map(|(entity, pivot)| {
        // Rebase the emitter origin into the owner's frame, bone-local for a joint (raw WoW axes).
        def.position = [
            def.position[0] - pivot[0],
            def.position[1] - pivot[1],
            def.position[2] - pivot[2],
        ];
        entity
    });
    // The rate's peak over every sequence, not its first key: a one-shot burst keys `0 → 200 → 0`.
    if def.params.peak_lifespan() <= 0.0 || def.timing.peak_rate() <= 0.0 {
        return None; // emits nothing
    }
    // The model's loader-idle sequence, which the reference arms on every M2 at load; slot 0 can
    // be a Spawn flourish (a Spawn/Stand/Despawn GameObject).
    let idle = Some(emitter.idle_seq);
    let (host, seq) = match clock {
        EmitClock::Pinned => (None, idle),
        EmitClock::Effect(s) => (None, s.or(idle)),
        EmitClock::Host(h) => (Some(h), idle),
    };
    // The reach is model-local and the rung a view-space distance, so it takes the scale.
    let owner_reach = emitter.owner_reach * placement.scale.max_element();
    // A lit emitter consumes its object's light node as a lit batch does, and is often the only
    // consumer (the Onyxia lava trap's batches are all unlit), so it registers the edge itself.
    let lit_node = frames.light_node.filter(|_| def.lit);
    let mut spawned = commands.spawn_empty();
    let rng = emitter_seed(spawned.id());
    spawned.insert((
        // The sim writes the anchor here for the probes; the draw's sort key rides its record.
        Transform::IDENTITY,
        ParticleEmitter {
            def,
            placement,
            ride: crate::ride_frame::StoredFrame::default(),
            owner,
            on_owner_loss: frames.on_owner_loss,
            draining: false,
            alpha_src: frames.alpha,
            kept_alpha: default(),
            alpha: 1.0,
            pane_alpha: 1.0,
            anchor: frames.anchor,
            light_node: frames.light_node,
            anchor_pos: placement.translation,
            particles: Vec::new(),
            tumble: Vec::new(),
            water_cache: None,
            accumulator: 0.0,
            pool: 0,
            emitter_prev: None,
            inherit_accum: 0.0,
            inherit_vel: Vec3::ZERO,
            gate_prev: false,
            params_now: ParamsNow::default(),
            rate_now: 0.0,
            age: 0.0,
            host,
            seq,
            rng,
            owner_reach,
            sort_group: frames.sort_group,
            sort_host: frames.sort_host,
            water_bound: emitter.water_bound,
            texture,
            link_root: frames.link_root,
            gated: false,
            frozen: false,
            away: 0.0,
            walked: false,
            recursion: emitter.recursion.clone(),
            children: Vec::new(),
            geometry: emitter.geometry.clone(),
            model_instances: Vec::new(),
            size_scale: 1.0,
            clip: None,
            gpu_template: None,
        },
    ));
    if emitter.recursion.is_some() {
        spawned.insert(PendingChildren);
    }
    if emitter.geometry.is_some() {
        spawned.insert(GeometryEmitter);
    }
    if let Some(node) = lit_node {
        spawned.insert(crate::interior::EmitterLitBy(node));
    }
    Some(spawned.id())
}

/// The random seed of an emitter, its own for every instance as 12340's `rand()` pair is
/// (`0x97f18e`-`0x97f1a8`, `0x981196`-`0x9811b0`): two emitters of one model at one place, or one
/// effect played twice, don't throw the same particles. Never 0, where xorshift32 stays.
fn emitter_seed(emitter: Entity) -> u32 {
    let mut x = emitter.to_bits();
    x = (x ^ (x >> 33)).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x = (x ^ (x >> 33)).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    (x >> 32) as u32 | 1
}

/// An emitter that draws geometry-model instances ([`model::update_model_particles`]), so the
/// instance pass skips every quad-only emitter.
#[derive(Component)]
pub(crate) struct GeometryEmitter;

/// The depth bias that draws an effect after its model's transparent batches where it has no place
/// in their order: a batch with no sort key, or a geometry particle. Sort keys are view z plus bias, ascending
/// ([`crate::sky_order`]); every batch centre lies within `reach` world yards of the origin and
/// view z is 1-Lipschitz, so a rung above `reach` clears them;
/// [`benilla_formats::owner_last_rung`] rounds it.
pub(crate) fn owner_last_bias(reach: f32) -> f32 {
    benilla_formats::owner_last_rung(reach)
}

/// An emitter whose recursion model has not resolved, the only kind [`wire_child_emitters`] visits.
#[derive(Component)]
pub(crate) struct PendingChildren;

/// Once a parent's recursion model resolves, make up to 4 of its emitters the parent's children, as
/// the reference does at the model's async-load completion.
pub(crate) fn wire_child_emitters(
    mut commands: Commands,
    models: Res<Assets<benilla_assets::M2Model>>,
    mut emitters: Query<
        (
            Entity,
            &mut ParticleEmitter,
            Has<crate::interior::EmitterLitBy>,
        ),
        With<PendingChildren>,
    >,
) {
    for (entity, mut emitter, registered) in &mut emitters {
        let Some(model) = emitter.recursion.as_ref().and_then(|h| models.get(h)) else {
            continue;
        };
        let mut rng_seed = emitter.rng.rotate_left(7) | 1;
        let children: Vec<ChildEmitter> = model
            .emitters
            .iter()
            .take(4)
            .filter_map(|em| {
                let texture = em.texture.clone()?;
                if em.def.params.peak_lifespan() <= 0.0 || em.def.timing.peak_rate() <= 0.0 {
                    return None;
                }
                let built_params = em.def.params.built();
                let built_rate = em.def.timing.built_rate();
                Some(ChildEmitter {
                    def: em.def.clone(),
                    texture,
                    particles: Vec::new(),
                    accumulator: 0.0,
                    pool: 0,
                    gate_prev: false,
                    built_params,
                    built_rate,
                    rng: {
                        rng_seed = rng_seed.wrapping_mul(0x9E37_79B9) | 1;
                        rng_seed
                    },
                    gpu_template: None,
                })
            })
            .collect();
        emitter.recursion = None;
        emitter.children = children;
        commands.entity(entity).remove::<PendingChildren>();
        // A child has its own flag word and so its own lighting verdict: a lit child under an
        // unlit parent registers the light edge here, since nothing did at spawn.
        if !registered && emitter.children.iter().any(|c| c.def.lit) {
            if let Some(node) = emitter.light_node {
                commands
                    .entity(entity)
                    .insert(crate::interior::EmitterLitBy(node));
            }
        }
    }
}

/// The sequence clock the rate and enabled tracks sample ([`benilla_formats::EmitTiming`]).
#[derive(Clone, Copy, Default)]
pub enum EmitClock {
    /// The loader-idle slot on the spawn-age clock: a placed doodad, a booth, a lane with no rig.
    #[default]
    Pinned,
    /// The opening slot (`None` is the idle) of a spell effect that arms no player, on the
    /// spawn-age clock: the instance is fresh per play, so its global-sequence loops open at phase
    /// 0 with it.
    Effect(Option<usize>),
    /// A live `AnimPlayer` picks the slot and clip time each frame, as the reference's animate
    /// kernel samples the current sequence.
    Host(Entity),
}

/// Load `accumulator` with this frame's owed births (the reference's emitter pass and spawn
/// driver), gated on `emitting && rate > 0`. A continuous emitter (file flag `0x8000` clear) pours
/// `rate · scale · dt`, and keeps what it owes while the gate is shut (`0x97d9d6`); a burst loads
/// `ftol(rate · scale)` once on the gate's rising edge and re-arms when it falls. Returns the burst,
/// for the `fx` trace.
fn accumulate_emission(
    is_burst: bool,
    rate: f32,
    emitting: bool,
    scale: f32,
    dt: f32,
    accumulator: &mut f32,
    gate_prev: &mut bool,
) -> f32 {
    let rate = if emitting { rate.max(0.0) } else { 0.0 };
    let gate = rate > 0.0;
    let mut burst = 0.0;
    if is_burst {
        if gate && !*gate_prev {
            burst = (rate * scale).trunc();
            *accumulator = burst;
        }
    } else if gate {
        *accumulator += rate * scale * dt;
    }
    *gate_prev = gate;
    burst
}

/// The slots an emitter's pool has at these values (`0x97edf0`): room for 1.15 times the particles
/// that its rate keeps alive, both at their widest variance, truncated.
fn pool_slots(lifespan: f32, lifespan_vary: f32, rate: f32, rate_vary: f32) -> usize {
    let life = f64::from(lifespan) + f64::from(lifespan_vary);
    let rate = f64::from(rate) + f64::from(rate_vary);
    (life * rate * f64::from(1.15_f32)) as usize
}

/// This frame's births out of `accumulator`, no more than the pool's `free` slots. A burst's
/// particles past them are lost (`0x97d98c`-`0x97d9be`); a pour goes on owing them
/// (`0x97db07`-`0x97db5b`). A pour rounds what it owes (`0x97daf5`, and `0x97da3a` with file flag
/// `0x800`), so its first birth comes after half an interval and leaves it up to half a particle
/// ahead.
/// A shut gate bears nothing.
fn take_births(is_burst: bool, emitting: bool, accumulator: &mut f32, free: usize) -> usize {
    if !emitting {
        return 0;
    }
    let owed = if is_burst {
        *accumulator
    } else {
        *accumulator + 0.5
    };
    // The cast floors a negative count at 0.
    let births = (owed as usize).min(free);
    *accumulator = if is_burst {
        0.0
    } else {
        *accumulator - births as f32
    };
    births
}

/// How many of an emitter's `live` particles are drawn, the first in its list (`0x97e7d3`-`0x97e7ec`):
/// 4096 with a head or a tail quad, 2048 with both. Those past them live on unseen.
fn drawn_count(def: &ParticleEmitterDef, live: usize) -> usize {
    let verts = 4 * (usize::from(def.draws_head()) + usize::from(def.draws_tail()));
    MAX_DRAWN_VERTS
        .checked_div(verts)
        .map_or(live, |most| live.min(most))
}

/// Moves the particles a depth-sorted emitter draws to the front of its list when it has more than
/// [`drawn_count`]: the farthest ones, by `depth` of the stored position (`0x97e5a0`-`0x97e642`).
fn farthest_first(
    def: &ParticleEmitterDef,
    particles: &mut [Particle],
    depth: impl Fn(Vec3) -> f32,
) {
    let drawn = drawn_count(def, particles.len());
    if def.depth_sorted() && drawn < particles.len() {
        particles.select_nth_unstable_by(drawn, |a, b| depth(b.pos).total_cmp(&depth(a.pos)));
    }
}

/// Registers the effect lane and the particle systems; emitters come from [`spawn_emitter`].
pub struct ParticlePlugin;

impl Plugin for ParticlePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(render::EffectLanePlugin)
            .init_resource::<ParticleTuning>()
            .init_resource::<buffer::EffectQuads>()
            // After the animate: an emitter reads its bone's place of this frame.
            // `begin_effect_frame` clears the stream before both writers, this sim and the ribbon
            // sim, so their order is free.
            .add_systems(
                PostUpdate,
                (
                    buffer::begin_effect_frame
                        .before(simulate_particles)
                        .before(crate::ribbons::simulate_ribbons),
                    wire_child_emitters,
                    simulate_particles,
                    model::update_model_particles,
                )
                    .chain()
                    .in_set(crate::schedule::SceneStep::Effects)
                    // After card facing: an item's emitter can ride a meshless billboard card.
                    .after(crate::billboard::face_billboards),
            )
            // Re-arm the write-order tripwire (`buffer::EffectQuads::cleared_this_frame`).
            .add_systems(Last, buffer::clear_effect_frame_flag);
    }
}

/// Adds the particle sim alone to a dependent crate's minimal app, for tests through the real
/// system.
#[cfg(feature = "test-support")]
pub fn add_particle_sim(app: &mut App) {
    if !app.world().contains_resource::<Assets<Image>>() {
        app.init_asset::<Image>();
    }
    app.init_resource::<ParticleTuning>()
        .init_resource::<buffer::EffectQuads>()
        .init_resource::<crate::view::ViewDistance>()
        .init_resource::<crate::wmo_portal::ExteriorWindows>()
        .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
        .init_resource::<crate::liquid::Underwater>()
        .init_resource::<crate::liquid::WaterIndex>()
        .init_resource::<avian3d::collider_tree::ColliderTrees>()
        .add_systems(
            PostUpdate,
            simulate_particles.in_set(crate::schedule::SceneStep::Effects),
        );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use benilla_formats::ParticleShape;

    /// The minimal def, for sibling-module tests.
    pub(crate) fn plain_def() -> ParticleEmitterDef {
        super::emit::tests::def(ParticleShape::Plane)
    }

    fn model_emitter(idle_seq: usize) -> ModelEmitter {
        ModelEmitter {
            def: plain_def(),
            texture: Some(Handle::default()),
            bone_pivot: [0.0; 3],
            billboard: None,
            recursion: None,
            geometry: None,
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
            idle_seq,
        }
    }

    fn seeded_slot(emitter: ModelEmitter, clock: EmitClock) -> Option<usize> {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        let e = app
            .world_mut()
            .run_system_once(move |mut c: Commands| {
                spawn_emitter(&mut c, &emitter, Transform::IDENTITY, default(), clock)
            })
            .unwrap()?;
        app.world().get::<ParticleEmitter>(e).unwrap().seq
    }

    /// Spawn a minimal emitter, set its pane alpha to `pane`, and run one frame of the sim; returns
    /// the emitter's stored `pane_alpha` and `alpha` (the draw alpha its quads carry).
    fn simulated_alpha(pane: f32) -> (f32, f32) {
        use bevy::camera::primitives::Frustum;
        use bevy::camera::{Camera, PerspectiveProjection, Projection};
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.add_plugins(bevy::MinimalPlugins);
        app.init_resource::<ParticleTuning>();
        app.init_resource::<buffer::EffectQuads>();
        app.init_resource::<crate::view::ViewDistance>();
        app.init_resource::<crate::wmo_portal::ExteriorWindows>();
        app.init_resource::<crate::wmo_portal::CameraInteriorClaim>();
        app.init_resource::<crate::liquid::Underwater>();
        app.init_resource::<crate::liquid::WaterIndex>();
        app.init_resource::<avian3d::collider_tree::ColliderTrees>();
        app.insert_resource(Assets::<Image>::default());
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_millis(16));
        app.insert_resource(time);
        let e = app
            .world_mut()
            .run_system_once(move |mut c: Commands| {
                spawn_emitter(
                    &mut c,
                    &model_emitter(0),
                    Transform::IDENTITY,
                    default(),
                    EmitClock::Pinned,
                )
            })
            .unwrap()
            .unwrap();
        app.world_mut()
            .entity_mut(e)
            .insert(GlobalTransform::IDENTITY);
        app.world_mut()
            .entity_mut(e)
            .get_mut::<ParticleEmitter>()
            .unwrap()
            .set_alpha(pane);
        app.world_mut().spawn((
            crate::view::WorldCamera,
            GlobalTransform::IDENTITY,
            Frustum::default(),
            Camera::default(),
            Projection::from(PerspectiveProjection::default()),
        ));
        app.world_mut()
            .run_system_once(super::sim::simulate_particles)
            .unwrap();
        let cloud = app.world().get::<ParticleEmitter>(e).unwrap();
        (cloud.pane_alpha, cloud.alpha)
    }

    /// A model frame's pane alpha multiplies the emitter cloud's alpha, as 12340 folds the model's
    /// `+0x178` into `+0x198` (`0x82f26e`, stored `0x82f279`), which `0x830c05` clamps into the
    /// emitter's `+0x130` (`0x830c29`).
    #[test]
    fn a_pane_alpha_scales_the_emitter_cloud() {
        assert_eq!(emitter_alpha(1.0, 1.0, 1.0), 1.0);
        assert!((emitter_alpha(1.0, 1.0, 0.25) - 0.25).abs() < 1e-6);
        assert!((emitter_alpha(0.5, 0.5, 0.5) - 0.125).abs() < 1e-6);
        // The sim stores the folded alpha in `*alpha`, the value `DrawFrame.alpha` carries: a
        // half-alpha pane must reach the emitter's stored alpha.
        let (pane, alpha) = simulated_alpha(0.5);
        assert_eq!(pane, 0.5);
        assert!(
            (alpha - 0.5).abs() < 1e-6,
            "pane alpha 0.5 -> stored cloud alpha {alpha}"
        );
        let (_, full) = simulated_alpha(1.0);
        assert!((full - 1.0).abs() < 1e-6, "pane alpha 1 -> {full}");
    }

    /// A Spawn/Stand/Despawn GameObject (the battlefield banners) keeps its idle in slot 1, slot 0
    /// being the Spawn flourish. Every clock takes the seed: `Host` because its player may arm
    /// nothing, `Effect(None)` because an unarmed rig rests on the idle.
    #[test]
    fn an_emitter_opens_on_its_models_idle_slot_not_slot_zero() {
        let host = Entity::from_raw_u32(1).unwrap();
        for clock in [
            EmitClock::Pinned,
            EmitClock::Effect(None),
            EmitClock::Host(host),
        ] {
            assert_eq!(seeded_slot(model_emitter(1), clock), Some(1));
        }
        // An armed effect slot still wins: the seed is a default.
        assert_eq!(
            seeded_slot(model_emitter(1), EmitClock::Effect(Some(2))),
            Some(2)
        );
        assert_eq!(seeded_slot(model_emitter(0), EmitClock::Pinned), Some(0));
    }

    /// `GeometryEmitter` marks only emitters with a geometry model, so `update_model_particles`
    /// skips quad-only emitters without touching them.
    #[test]
    fn geometry_emitter_marker_tracks_geometry_model() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        let quad = model_emitter(0);
        let mut geom = model_emitter(0);
        geom.geometry = Some(Handle::default());
        let (e_quad, e_geom) = app
            .world_mut()
            .run_system_once(move |mut c: Commands| {
                (
                    spawn_emitter(
                        &mut c,
                        &quad,
                        Transform::IDENTITY,
                        default(),
                        EmitClock::Pinned,
                    )
                    .unwrap(),
                    spawn_emitter(
                        &mut c,
                        &geom,
                        Transform::IDENTITY,
                        default(),
                        EmitClock::Pinned,
                    )
                    .unwrap(),
                )
            })
            .unwrap();
        assert!(!app.world().entity(e_quad).contains::<GeometryEmitter>());
        assert!(app.world().entity(e_geom).contains::<GeometryEmitter>());
    }

    /// An attached instance spawns `Free`, so a model dtor takes its pool; an ending effect flips
    /// it to `Drain` (frees it once drained).
    #[test]
    fn an_ending_instance_switches_its_emitters_from_free_to_drain() {
        use bevy::ecs::system::RunSystemOnce;
        let root = Entity::from_raw_u32(7).unwrap();
        let mut app = App::new();
        let e = app
            .world_mut()
            .run_system_once(move |mut c: Commands| {
                spawn_emitter(
                    &mut c,
                    &model_emitter(0),
                    Transform::IDENTITY,
                    EmitterFrames {
                        anchor: Some(root),
                        on_owner_loss: OwnerLoss::Free,
                        ..default()
                    },
                    EmitClock::Pinned,
                )
            })
            .unwrap()
            .expect("the emitter spawns");

        assert_eq!(
            app.world().get::<ParticleEmitter>(e).unwrap().anchor(),
            Some(root),
            "the instance root is the identity its lane finds this emitter by",
        );
        assert_eq!(
            app.world().get::<ParticleEmitter>(e).unwrap().on_owner_loss,
            OwnerLoss::Free,
            "spawned Free — a torn-down model must not strand its cloud",
        );

        app.world_mut()
            .get_mut::<ParticleEmitter>(e)
            .unwrap()
            .drain_on_owner_loss();
        assert_eq!(
            app.world().get::<ParticleEmitter>(e).unwrap().on_owner_loss,
            OwnerLoss::Drain,
            "the ending instance's particles finish instead of popping",
        );
    }

    /// The camera at the origin looking down −Z, the owner `depth` yd straight ahead, its box
    /// `size` yd on its largest side and its sphere `size / 2`.
    fn gate(size: f32, depth: f32, farclip: f32) -> bool {
        EmitterFade {
            radius: size / 2.0,
            size,
            center: Vec3::new(0.0, 0.0, -depth),
            instance: None,
            room: None,
            no_fade: false,
        }
        .in_draw_set(Vec3::ZERO, Vec3::NEG_Z, farclip, true, true)
    }

    /// The rung must clear the reach strictly, or a batch at the model's edge ties with the effect;
    /// an integer reach would tie under a bare `ceil`. 3.666 yd is a voidwalker's vertex bound.
    #[test]
    fn the_owner_last_rung_always_clears_the_owner() {
        for reach in [0.0f32, 0.5, 1.0, 3.666, 4.0, 7.999, 12.0, 31.5] {
            let rung = owner_last_bias(reach);
            assert!(rung > reach, "rung {rung} must clear reach {reach}");
            assert_eq!(rung, rung.trunc(), "rung {rung} must be a whole yard");
        }
        // Capped below `sky_order`'s rungs: a huge model loses its own ordering, not the world's.
        assert_eq!(owner_last_bias(500.0), 32.0);
        assert_eq!(owner_last_bias(-1.0), 1.0);
    }

    #[test]
    fn a_never_fading_owner_is_still_bounded_by_the_wall() {
        // Level 4 fades only past 1200 yd, so inside 1200 the wall alone bounds it.
        let big = 150.0;
        assert_eq!(
            crate::model_fade::doodad_fade_alpha_at(big, 1000.0, 1.0),
            1.0
        );
        assert!(gate(big, 500.0, 777.0), "inside the wall: draws");
        assert!(!gate(big, 1000.0, 777.0), "past the wall: must NOT draw");
        // The live farclip, not a constant: out at the minimum view distance, in at the maximum.
        assert!(!gate(big, 500.0, 177.0));
        assert!(gate(big, 1000.0, 1200.0));
    }

    #[test]
    fn the_wall_does_not_replace_the_size_fade() {
        assert!(gate(0.6, 27.0, 777.0), "level 0 mid-band: still drawing");
        assert!(
            !gate(0.6, 31.0, 777.0),
            "past level 0's 30-yd end, nowhere near the wall"
        );
    }

    /// Def flag `0x800` (`0x791d65`/`0x791d6a`) skips the scene add's feather: the owner keeps
    /// alpha 1.0 (`0x791d5a`) at any distance, and the class of the cull that visits it cuts it
    /// (`0x7999bc`).
    #[test]
    fn a_no_fade_owner_keeps_full_alpha_at_any_distance() {
        let mut f = EmitterFade {
            radius: 1.0,
            size: 0.6, // fade level 0: the 25..30 yd band
            center: Vec3::new(0.0, 0.0, -27.0),
            instance: None,
            room: None,
            no_fade: true,
        };
        assert_eq!(
            f.distance_alpha(Vec3::ZERO),
            1.0,
            "no feather inside the band"
        );
        assert!(f.in_draw_set(Vec3::ZERO, Vec3::NEG_Z, 2000.0, true, true));
        f.no_fade = false;
        assert!(
            (f.distance_alpha(Vec3::ZERO) - 0.6).abs() < 1e-6,
            "feathers at 27 yd"
        );
        f.center = Vec3::new(0.0, 0.0, -1000.0);
        f.no_fade = true;
        assert_eq!(
            f.distance_alpha(Vec3::ZERO),
            1.0,
            "its own distance cuts nothing past the 30 yd far edge"
        );
    }

    #[test]
    fn the_lateral_frustum_term_is_anded() {
        let f = EmitterFade {
            radius: 2.0,
            size: 4.0,
            center: Vec3::new(0.0, 0.0, -60.0),
            instance: None,
            room: None,
            no_fade: false,
        };
        assert!(f.in_draw_set(Vec3::ZERO, Vec3::NEG_Z, 777.0, true, true));
        assert!(!f.in_draw_set(Vec3::ZERO, Vec3::NEG_Z, 777.0, false, true));
        // So is the exterior-window term.
        assert!(!f.in_draw_set(Vec3::ZERO, Vec3::NEG_Z, 777.0, true, false));
    }

    /// Level-4 owners inside their 1200 yd band only: there the fade term is a constant 1, so the
    /// gate is the wall alone; nearer levels keep the mesh drawing while the fade feathers it out.
    #[test]
    fn the_emitter_gate_agrees_with_the_owner_meshs_cull() {
        let (cam, fwd) = (Vec3::ZERO, Vec3::NEG_Z);
        for farclip in [177.0f32, 777.0, 1200.0] {
            for depth in [100.0f32, 700.0, 776.0, 777.0, 778.0, 900.0, 1150.0] {
                for radius in [50.01f32, 60.0, 80.0] {
                    let center = Vec3::new(0.0, 0.0, -depth);
                    let size = radius * 2.0;
                    assert_eq!(
                        crate::model_fade::doodad_fade_alpha_at(size, depth, 1.0),
                        1.0,
                        "precondition: this owner does not size-fade here"
                    );
                    let mesh_drawn = crate::view::within_farclip(farclip, cam, fwd, center, radius);
                    let emitter_drawn = EmitterFade {
                        radius,
                        size,
                        center,
                        instance: None,
                        room: None,
                        no_fade: false,
                    }
                    .in_draw_set(cam, fwd, farclip, true, true);
                    assert_eq!(
                        mesh_drawn, emitter_drawn,
                        "wall disagreement at farclip {farclip} depth {depth} radius {radius}"
                    );
                }
            }
        }
    }

    /// File flag `0x8000`, as on the Feint and Eviscerate impact puffs.
    #[test]
    fn burst_emitter_fires_once_on_the_rising_edge() {
        let (mut acc, mut prev) = (0.0, false);
        assert_eq!(
            accumulate_emission(true, 0.0, true, 1.0, 0.016, &mut acc, &mut prev),
            0.0,
            "rate 0 — no gate, no burst"
        );
        assert_eq!(acc, 0.0);
        assert_eq!(
            accumulate_emission(true, 30.0, true, 1.0, 0.016, &mut acc, &mut prev),
            30.0,
            "the frame the rate rises: one full-count burst"
        );
        assert_eq!(acc, 30.0);
        acc = 0.0; // the birth loop drains it
        accumulate_emission(true, 30.0, true, 1.0, 0.016, &mut acc, &mut prev);
        accumulate_emission(true, 30.0, true, 1.0, 0.016, &mut acc, &mut prev);
        assert_eq!(acc, 0.0, "held-high gate stays latched — never a pour");
        // The gate falls and re-arms; the next rise bursts again, truncated through the scale.
        accumulate_emission(true, 30.0, false, 1.0, 0.016, &mut acc, &mut prev);
        assert_eq!(
            accumulate_emission(true, 30.0, true, 0.55, 0.016, &mut acc, &mut prev),
            16.0,
            "ftol(30 · 0.55) = 16"
        );
    }

    /// The stock emitters named here, with their file's lifespan and rate.
    #[test]
    fn a_pool_holds_what_the_rate_keeps_alive_and_no_more() {
        assert_eq!(pool_slots(0.3, 0.0, 250.0, 0.0), 86, "FootstepSprayWater");
        assert_eq!(pool_slots(3.0, 2.0, 3000.0, 0.0), 17249, "past 1024");
        assert_eq!(pool_slots(3.0, 0.0, 0.15, 0.0), 0, "less than one slot");
        assert_eq!(
            pool_slots(1.0, 1.0, 10.0, 10.0),
            45,
            "both variances widen it"
        );
        assert_eq!(
            pool_slots(1.0, 0.0, 20.0, 0.0),
            22,
            "1.15 is stored as a float just under it"
        );
    }

    #[test]
    fn an_emitter_draws_4096_particles_or_half_as_many_with_two_quads() {
        let drawn = |flags, live| {
            let def = ParticleEmitterDef {
                flags,
                ..plain_def()
            };
            drawn_count(&def, live)
        };
        assert_eq!(drawn(0x20000, 5000), 4096, "the head");
        assert_eq!(drawn(0x40000, 5000), 4096, "the tail");
        assert_eq!(drawn(0x60000, 5000), 2048, "both");
        assert_eq!(drawn(0x20000, 4000), 4000);
    }

    #[test]
    fn a_burst_loses_what_finds_no_slot_and_a_pour_goes_on_owing_it() {
        let mut owed = 250.0;
        assert_eq!(take_births(true, true, &mut owed, 86), 86);
        assert_eq!(owed, 0.0, "the rest of the burst is lost");
        owed = 250.0;
        assert_eq!(take_births(true, true, &mut owed, 0), 0);
        assert_eq!(owed, 0.0, "all of it in a full pool");
        owed = 5.25;
        assert_eq!(take_births(false, true, &mut owed, 2), 2);
        assert_eq!(owed, 3.25, "a pour keeps the rest");
        assert_eq!(take_births(false, true, &mut owed, 9), 3);
        assert_eq!(owed, 0.25, "and its fraction");
        owed = 30.75;
        assert_eq!(take_births(true, true, &mut owed, 86), 30, "never rounded");
    }

    /// Trample's wave pours 8 a second: its first particle is due after 63 ms, not after 125.
    #[test]
    fn a_pour_starts_half_an_interval_in_and_then_keeps_its_rate() {
        let (mut acc, mut prev) = (0.0, false);
        let born: Vec<u32> = (1..=1000)
            .filter(|_| {
                accumulate_emission(false, 8.0, true, 1.0, 0.001, &mut acc, &mut prev);
                match take_births(false, true, &mut acc, 9) {
                    0 => false,
                    n => {
                        assert_eq!(n, 1);
                        true
                    }
                }
            })
            .collect();
        assert_eq!(born.len(), 8, "{born:?}");
        for (i, ms) in born.iter().enumerate() {
            let due = 62.5 + 125.0 * i as f32;
            assert!((*ms as f32 - due).abs() <= 1.5, "birth {i} at {ms} ms");
        }
    }

    #[test]
    fn a_childs_pool_is_its_own_slots_per_slot_of_its_parent_and_bounded() {
        let mut child = ChildEmitter::bare(plain_def());
        child.pool = 0;
        child.built_params.lifespan = 1.0;
        child.built_rate = 10.0;
        child.grow_pool(5);
        assert_eq!(child.pool, 55, "11 slots per parent slot");
        child.grow_pool(2);
        assert_eq!(child.pool, 55, "it never shrinks");
        child.grow_pool(100_000);
        assert_eq!(child.pool, 0x1000);
    }

    /// A continuous emitter keeps what it owes while disabled, ahead or behind, and bears none of it.
    #[test]
    fn continuous_emitter_pours_rate_dt() {
        let (mut acc, mut prev) = (0.0, false);
        accumulate_emission(false, 30.0, true, 1.0, 0.1, &mut acc, &mut prev);
        accumulate_emission(false, 30.0, true, 1.0, 0.1, &mut acc, &mut prev);
        assert!((acc - 6.0).abs() < 1e-4, "30/s × 0.2 s, no burst latch");
        accumulate_emission(false, 30.0, false, 1.0, 0.1, &mut acc, &mut prev);
        assert!((acc - 6.0).abs() < 1e-4, "disabled adds nothing: {acc}");
        assert_eq!(take_births(false, false, &mut acc, 9), 0);
        assert!((acc - 6.0).abs() < 1e-4, "and bears nothing: {acc}");
        acc = 0.75;
        assert_eq!(take_births(false, true, &mut acc, 9), 1);
        accumulate_emission(false, 30.0, false, 1.0, 0.1, &mut acc, &mut prev);
        assert_eq!(acc, -0.25, "a particle ahead stays ahead");
    }

    /// Emitters attached to a unit all spawn at the identity.
    #[test]
    fn emitters_at_one_place_have_seeds_of_their_own() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        let spawn = |app: &mut App| {
            app.world_mut()
                .run_system_once(|mut c: Commands| {
                    spawn_emitter(
                        &mut c,
                        &model_emitter(0),
                        Transform::IDENTITY,
                        default(),
                        EmitClock::Pinned,
                    )
                })
                .unwrap()
                .expect("the emitter spawns")
        };
        let seed = |app: &App, e: Entity| app.world().get::<ParticleEmitter>(e).unwrap().rng;
        let (a, b) = (spawn(&mut app), spawn(&mut app));
        assert_ne!(seed(&app, a), seed(&app, b), "side by side");
        let last = seed(&app, b);
        app.world_mut().despawn(b);
        let next = spawn(&mut app);
        assert_ne!(seed(&app, next), last, "one after the other");
    }

    /// The follow-delta response: the line through the two authored (speed, fraction) samples,
    /// zeroed for equal speeds as in the reference.
    #[test]
    fn follow_line_matches_the_authored_two_point_response() {
        let mut d = super::emit::tests::def(ParticleShape::Plane);
        d.follow_speed1 = 1.0;
        d.follow_scale1 = 0.2;
        d.follow_speed2 = 3.0;
        d.follow_scale2 = 0.8;
        let (slope, intercept) = d.follow_line().expect("distinct speeds");
        assert!((slope * 2.0 + intercept - 0.5).abs() < 1e-6, "midpoint");
        assert!((slope * 1.0 + intercept - 0.2).abs() < 1e-6, "sample 1");
        d.follow_speed2 = 1.0;
        assert!(
            d.follow_line().is_none(),
            "equal speeds → the reference zeroes the response"
        );
    }
}
