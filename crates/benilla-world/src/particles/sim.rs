use avian3d::prelude::SpatialQuery;
use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use bevy::camera::visibility::RenderLayers;
use bevy::camera::Projection;
use bevy::prelude::*;

use crate::view::WorldCamera;

use super::buffer::{
    EffectDrawSpec, EffectFog, EffectLightOverride, EffectLighting, EffectQuads, EffectVertex,
};
use super::quads::{expand_quads, CamBasis, DrawFrame};
use super::{
    accumulate_emission, drawn_count, emit_local, farthest_first, life_of, next_u32, pool_slots,
    rand01, rand_s11, take_births, BirthRolls, ChildDraw, ChildEmitter, EmitterFade,
    FullEmissionRate, ModelTumble, OwnerLoss, Particle, ParticleEmitter, ParticleTuning,
};

/// The emitter-constant inputs of one integrator step ([`integrate_particle`]).
struct StepEnv {
    dt: f32,
    half_g_dt2: f32,
    g_dt: f32,
    drag_f: f32,
    anchored: bool,
    has_follow: bool,
    kill_origin: Option<Vec3>,
    /// The frame's shared follow-delta vector, stored frame (zero when unauthored).
    follow: Vec3,
    /// Precomputed life when `lifespan_vary == 0.0`, else `None` to vary per particle.
    const_life: Option<f32>,
    /// The emitter's live lifespan and its variance, which every live particle's life follows.
    lifespan: f32,
    lifespan_vary: f32,
}

impl StepEnv {
    #[allow(clippy::too_many_arguments)]
    fn new(
        dt: f32,
        gravity: f32,
        drag: f32,
        anchored: bool,
        kill_origin: Option<Vec3>,
        follow: Vec3,
        lifespan: f32,
        lifespan_vary: f32,
    ) -> Self {
        Self {
            dt,
            half_g_dt2: 0.5 * gravity * dt * dt,
            g_dt: gravity * dt,
            drag_f: if drag != 0.0 {
                (dt * drag).min(1.0)
            } else {
                0.0
            },
            anchored,
            has_follow: follow != Vec3::ZERO,
            kill_origin,
            follow,
            const_life: (lifespan_vary == 0.0).then(|| lifespan.max(0.001)),
            lifespan,
            lifespan_vary,
        }
    }
}

/// One step of the reference integrator: age and kill; the follow-delta add, skipped on a fresh
/// particle; `pos += dt·v` with gravity on the frame's up axis (`pos.up −= ½·g·dt²`,
/// `v.up −= g·dt`); drag `v −= min(dt·drag, 1)·v`. A kill-outbound emitter (`rt 0x800`) kills once
/// `dot(stepVelocity, pos − origin) > 0`, with the pre-gravity velocity and the emitter origin in
/// the stored frame. False is dead.
#[inline]
fn integrate_particle(p: &mut Particle, env: &StepEnv) -> bool {
    let dt = env.dt;
    p.age += dt;
    // The life follows the emitter's live lifespan, varied by the particle's own seed (`0x97de97`).
    p.life = match env.const_life {
        Some(life) => life,
        None => life_of(env.lifespan, p.life_seed, env.lifespan_vary),
    };
    if p.age >= p.life {
        return false;
    }
    // Follow-delta (file 0x4000), skipped on the first integrate (particle+0xd).
    if p.fresh {
        p.fresh = false;
    } else if env.has_follow {
        p.pos += env.follow;
    }
    let step_vel = p.vel;
    p.pos += p.vel * dt;
    if env.anchored {
        p.pos.y -= env.half_g_dt2;
        p.vel.y -= env.g_dt;
    } else {
        p.pos.z -= env.half_g_dt2;
        p.vel.z -= env.g_dt;
    }
    if env.drag_f != 0.0 {
        p.vel -= env.drag_f * p.vel;
    }
    if let Some(origin) = env.kill_origin {
        if step_vel.dot(p.pos - origin) > 0.0 {
            return false;
        }
    }
    true
}

/// Integrate every particle in `particles`. A dead one's place in the list goes to the last
/// (`0x97de13`-`0x97de52`), so the first of a long list are of every age: only those are drawn
/// ([`drawn_count`]). (`simulate_particles` already fans emitters out across `ComputeTaskPool`, so a
/// nested `pool.scope` only adds mutex/park overhead.)
fn integrate_pool(particles: &mut Vec<Particle>, env: &StepEnv) {
    let mut i = 0;
    while i < particles.len() {
        if integrate_particle(&mut particles[i], env) {
            i += 1;
        } else {
            particles.swap_remove(i);
        }
    }
}

/// Integrate `particles` and, for geometry emitters, advance their parallel `tumble` array in
/// lockstep. Quad emitters leave `tumble` empty and take [`integrate_pool`] directly.
fn integrate_pool_with_tumble(
    particles: &mut Vec<Particle>,
    tumble: &mut Vec<ModelTumble>,
    env: &StepEnv,
) {
    if tumble.is_empty() {
        integrate_pool(particles, env);
        return;
    }
    let dt = env.dt;
    let len = particles.len().min(tumble.len());
    particles.truncate(len);
    tumble.truncate(len);
    let mut i = 0;
    while i < particles.len() {
        if !integrate_particle(&mut particles[i], env) {
            particles.swap_remove(i);
            tumble.swap_remove(i);
            continue;
        }
        let tb = &mut tumble[i];
        // Model-particle tumble: a body-frame Rodrigues step, skipped under 1e-4.
        let theta = tb.angvel.length();
        if theta > 1e-4 {
            tb.quat = (tb.quat * Quat::from_axis_angle(tb.angvel / theta, theta * dt)).normalize();
        }
        i += 1;
    }
}

/// The follow-delta fraction (file flag `0x4000`, rt `0x40000`): the share of the emitter's
/// per-frame translation added to every live particle, keyed on `speed` = |Δ|/dt in yd/s; zero when
/// unauthored or degenerate. The ride-vs-trail baseline is the storage space, not this term, which
/// applies whatever `0x10` says (the reference builds `rt+0x26c` and adds `rt+0x278`).
fn follow_fraction(def: &benilla_formats::ParticleEmitterDef, speed: f32) -> f32 {
    if !def.follow_emitter() {
        return 0.0;
    }
    def.follow_line().map_or(0.0, |(slope, intercept)| {
        (slope * speed + intercept).clamp(0.0, 1.0)
    })
}

/// The velocity-inherit trigger: past 1/30 s of dt, hold `oneFrameΔ · ((1/30)/accum) · scale`, zero
/// with nothing live, and reset.
fn inherit_trigger(accum: &mut f32, held: &mut Vec3, dt: f32, delta: Vec3, live: bool, scale: f32) {
    const INTERVAL: f32 = 1.0 / 30.0;
    *accum += dt;
    if *accum > INTERVAL {
        *held = if live {
            delta * (INTERVAL / *accum) * scale
        } else {
            Vec3::ZERO
        };
        *accum = 0.0;
    }
}

/// The child drive: a child's `rate·dt` accumulation runs once per live parent particle, births
/// landing at that particle through the parent's rotation (the child's record position never
/// composes). Child flag 0x40 adds `(1 + S11·var)·v` of the parent particle's velocity. A child
/// never emits on its own.
fn drive_child(
    child: &mut ChildEmitter,
    now: &benilla_formats::ParamsNow,
    parent: &[Particle],
    rate: f32,
    emitting: bool,
    scale: f32,
    dt: f32,
    anchored: bool,
    placement: &Transform,
) {
    let origin = Vec3::from(child.def.position);
    for p in parent {
        accumulate_emission(
            child.def.burst(),
            rate,
            emitting,
            scale,
            dt,
            &mut child.accumulator,
            &mut child.gate_prev,
        );
        let free = child.pool.saturating_sub(child.particles.len());
        for _ in 0..take_births(child.def.burst(), emitting, &mut child.accumulator, free) {
            let (base, dir) = emit_local(&child.def, now, &mut child.rng);
            let local = base - origin;
            let speed = now.emission_speed * (1.0 + now.speed_variation * rand_s11(&mut child.rng));
            // In world mode the parent particle is in world: the fold is rotation and scale only.
            let fold = |v: Vec3| {
                if anchored {
                    placement.rotation * (placement.scale * wow_to_bevy(v.to_array()))
                } else {
                    v
                }
            };
            let mut vel = fold(dir * speed);
            if child.def.inherits_emitter_motion() {
                vel += (1.0 + now.speed_variation * rand_s11(&mut child.rng)) * p.vel;
            }
            let phase = next_u32(&mut child.rng);
            let age = birth_age(child.def.burst(), dt, &mut child.rng);
            let rolls = BirthRolls::roll(&child.def, &mut child.rng);
            child.particles.push(rolls.particle(
                &child.def,
                now.lifespan,
                p.pos + fold(local),
                vel,
                age,
                phase,
            ));
        }
    }
}

/// This frame's rate with its variance, `rate + S11·rateVary` (`0x97d952`), floored at 0 as the
/// sampled rate is; an emitter without variance draws nothing.
fn vary_rate(def: &benilla_formats::ParticleEmitterDef, rate: f32, rng: &mut u32) -> f32 {
    if def.rate_vary == 0.0 {
        return rate;
    }
    (rate + rand_s11(rng) * def.rate_vary).max(0.0)
}

/// How the particle step splits one animate's dt (`0x97acb0`, called at `0x97edc6`): `subs` steps
/// of 0.1 s, then one of `rest`, the emitter's move shared `share` to each.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ParticleSteps {
    pub(crate) subs: u32,
    pub(crate) rest: f32,
    pub(crate) share: f64,
}

impl ParticleSteps {
    /// The emitter's move shared to each step: each part times `share`, which stays at 53 bits,
    /// rounded once to a float (`0x97ad83`-`0x97adb5`).
    pub(crate) fn share_of(self, v: Vec3) -> Vec3 {
        let part = |x: f32| (f64::from(x) * self.share) as f32;
        Vec3::new(part(v.x), part(v.y), part(v.z))
    }

    /// The steps' dts in order: `subs` of 0.1 s, then `rest`.
    pub(crate) fn dts(self) -> impl Iterator<Item = f32> {
        std::iter::repeat_n(SUBSTEP_SECS, self.subs as usize).chain(std::iter::once(self.rest))
    }
}

/// The particle step's substep, `[0x9e3004]`.
const SUBSTEP_SECS: f32 = 0.1;

/// The split of `dt` ([`ParticleSteps`]): up to 0.1 s one step of all of it (`0x97acc9`,
/// `0x97ad14`). Past it, `n = floor(dt·10)`, capped at `floor(lifespan·10)` (the system's lifespan,
/// `[ps+0xa4]`, which `0x830b77` writes from the emitter's sampled lifespan track;
/// `0x97ad16`-`0x97ad5e`); the count is `n − 0.5` stored through `fistp`, which rounds half to even
/// (`0x97ad5f`-`0x97ad68`), so an odd `n` takes one step fewer; those steps of 0.1 s run
/// (`0x97adc3`-`0x97add8`), then one of `dt − floor(dt·10)·0.1`, the rest of the uncapped count
/// (`0x97adda`-`0x97ade5`). The emitter's move is divided by the count plus one
/// (`0x97ad6e`-`0x97adbb`). A cap or an odd count leaves part of `dt` unstepped, as in 12340.
pub(crate) fn particle_steps(dt: f32, lifespan: f32) -> ParticleSteps {
    if dt <= SUBSTEP_SECS || dt.is_nan() {
        return ParticleSteps {
            subs: 0,
            rest: dt,
            share: 1.0,
        };
    }
    // 12340 runs its FPU at 53-bit precision, round to nearest (`0x40c377(0x9001f)` at
    // `0x406d86`; the device keeps it, FPU_PRESERVE at `0x68f4cf`-`0x68f4d4`): its products by 10
    // (`0x97ad16`, `0x97ad3c`) are exact, so a float just under a tenth (a lifespan of 1.4 s)
    // floors one lower than an f32 product, which rounds up to the whole. The rest is taken at
    // that precision and stored as a float (`0x97ad27`-`0x97ad33`).
    let whole = (f64::from(dt) * 10.0).floor();
    let rest = (f64::from(dt) - whole * f64::from(SUBSTEP_SECS)) as f32;
    let n = whole.min((f64::from(lifespan) * 10.0).floor());
    let subs = (n - 0.5).round_ties_even().max(0.0) as u32;
    ParticleSteps {
        subs,
        rest,
        share: 1.0 / f64::from(subs + 1),
    }
}

/// Birth age `U01 · w`, the kernels' third argument: `w` is 0 for a burst and the substep dt for a
/// pour, so a stream's same-frame births de-synchronise. Deviation: `w` is the frame dt clamped to
/// 0.1 s, because we do not substep as the reference does at 0.1 s; they differ only on a hitch.
fn birth_age(is_burst: bool, dt: f32, rng: &mut u32) -> f32 {
    if is_burst {
        return 0.0;
    }
    rand01(rng) * dt.min(0.1)
}

/// What the sim asks of an emitter's owner: where it is, whether its model is drawn, and what it
/// rides. Never an emitter or child-draw entity, so disjoint from the emitters' transform writes.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Owners<'w, 's> {
    transforms: Query<'w, 's, &'static GlobalTransform, crate::particles::NoEffect>,
    /// The transport the owner's model rides, if any: world-mode particles' stored frame.
    rides: crate::ride_frame::RideFrames<'w, 's>,
    /// The model roots' scene animate list membership written by the frame's culls.
    links: crate::scene_list::ModelLinks<'w, 's>,
    /// The unit visibility check's hidden result on the model an emitter belongs to: the world
    /// model's particle-list bit is clear (`0x4f8e7e`-`0x4f8e8c`, or the mount handoff's
    /// `0x731027`-`0x731082`).
    model_hidden: Query<'w, 's, &'static crate::model_render::UnitModelHidden>,
    /// Models that have animated at full alpha (`0x828f7b` sets `model+0x90`).
    full_alpha: Query<'w, 's, &'static crate::model_fade::ModelAnimatedFullAlpha>,
    /// Every live entity, so a host that despawned is never armed.
    live: Query<'w, 's, Entity>,
}

impl Owners<'_, '_> {
    /// The owner's live world position; a frozen emitter's stored anchor goes stale.
    fn at(&self, owner: Entity) -> Option<Vec3> {
        self.transforms.get(owner).ok().map(|gt| gt.translation())
    }

    /// Does the scene draw the owner's model? An unreadable owner is drawn.
    fn drawn(&self, owner: Entity) -> bool {
        self.links.scene.drawn(owner)
    }

    /// Is the model's particle-list bit clear (`0x730fd3`, `0x731027`-`0x731082`)?
    fn model_hidden(&self, model: Entity) -> bool {
        self.model_hidden.get(model).is_ok_and(|h| h.particles_off)
    }

    /// Has this model already animated at full alpha (`model+0x90`)? A despawned model reads false.
    fn animated_full_alpha(&self, model: Entity) -> bool {
        self.full_alpha.contains(model)
    }

    /// Is this host model still alive? A despawned model runs no animate pass (`0x828f7b`).
    fn model_alive(&self, model: Entity) -> bool {
        self.live.contains(model)
    }
}

/// The water-plane interleave inputs ([`crate::sky_order::FAR_SIDE_BIAS`]): liquid surfaces, the
/// eye's submersion, and the rooms an anchor's liquid claim resolves from.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct WaterInterleave<'w, 's> {
    water: Query<'w, 's, &'static crate::liquid::WaterChunkInfo>,
    /// The spatial pre-filter every per-draw classification goes through.
    index: Res<'w, crate::liquid::WaterIndex>,
    underwater: Res<'w, crate::liquid::Underwater>,
    rooms: Query<'w, 's, &'static crate::wmo_portal::UnitWmoRoom>,
    placements: crate::liquid::RoomPlacements<'w, 's>,
    parents: Query<'w, 's, &'static ChildOf>,
}

impl WaterInterleave<'_, '_> {
    /// The eye's side of the water, which inverts every verdict (`far = above XOR submerged`).
    pub(crate) fn eye_submerged(&self) -> bool {
        self.underwater.0.any()
    }

    /// The loaded surfaces changed since this system last ran, so any verdict may have moved.
    pub(crate) fn surfaces_changed(&self) -> bool {
        self.index.is_changed()
    }

    /// No loaded surface lies over this point's XY: every plane test here answers above.
    pub(crate) fn dry_at(&self, point_world: Vec3) -> bool {
        let wow = benilla_assets::coords::bevy_to_wow(point_world);
        self.index.over(wow[0], wow[1]).is_empty()
    }
}

/// Is this draw on the eye's far side of its local water plane? The reference draws that side's
/// transparents before the water pass (dry eye: below; submerged: above). Above is `d ≥ −r` against
/// the nearest admitted surface, and no surface counts as above (`+0x19c == 0`). `r` is the lane's
/// slack: the model's bound radius for emitters and ribbons ([`model_far_side`]), 0 for meshes.
pub(crate) fn far_side_of_water_at(
    w: &WaterInterleave,
    claim_seed: Option<Entity>,
    point_world: Vec3,
    r: f32,
) -> bool {
    let above = water_height(w, claim_seed, point_world).is_none_or(|d| is_above(d, r));
    if w.underwater.0.any() {
        above
    } else {
        !above
    }
}

/// `d = point − surface` in yd against the nearest admitted surface over the point, the claim
/// taken from `claim_seed`'s nearest ancestor with a room verdict; `None` without one.
pub(crate) fn water_height(
    w: &WaterInterleave,
    claim_seed: Option<Entity>,
    point_world: Vec3,
) -> Option<f32> {
    let wow = benilla_assets::coords::bevy_to_wow(point_world);
    // The spatial pre-filter first (a full walk per draw is too slow); no candidate over this
    // XY, the dry-land case, skips the room walk too.
    let candidates = w.index.over(wow[0], wow[1]);
    if candidates.is_empty() {
        return None;
    }
    let mut seed = claim_seed;
    let mut room = None;
    for _ in 0..8 {
        let Some(e) = seed else { break };
        if let Ok(rm) = w.rooms.get(e) {
            room = Some(rm);
            break;
        }
        seed = w.parents.get(e).ok().map(ChildOf::parent);
    }
    let claim = crate::liquid::unit_claim(room, &w.placements);
    let surfaces = candidates.iter().filter_map(|&e| w.water.get(e).ok());
    crate::liquid::surfaces_at(surfaces, wow, claim)
        .map(|z| wow[2] - z)
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))
}

/// The mesh lane's test, at the batch's own transform with r = 0.
pub(crate) fn far_side_of_water(
    w: &WaterInterleave,
    claim_seed: Option<Entity>,
    anchor_world: Vec3,
) -> bool {
    far_side_of_water_at(w, claim_seed, anchor_world, 0.0)
}

/// The emitter and ribbon lanes' water side is the model's: the reference tests the plane once per
/// model at `world_matrix × bound centre` with slack `|row 0| × sphere radius`, and every emitter
/// reads that verdict. `model` is the instance root, `bound` its
/// [`benilla_assets::ModelEmitter::water_bound`]; with no matrix, r = 0 at `fallback_point`.
pub(crate) fn model_far_side(
    w: &WaterInterleave,
    model: Option<Entity>,
    model_gt: Option<&GlobalTransform>,
    bound: (Vec3, f32),
    fallback_point: Vec3,
) -> bool {
    match model_gt {
        Some(gt) => {
            let point = gt.transform_point(bound.0);
            let r = gt.affine().matrix3.x_axis.length() * bound.1;
            far_side_of_water_at(w, model, point, r)
        }
        None => far_side_of_water_at(w, model, fallback_point, 0.0),
    }
}

/// `d ≥ −r`: a tie is above, NaN below.
fn is_above(d: f32, r: f32) -> bool {
    d >= -r
}

/// Does a booth-layered emitter freeze this frame (the camera's half of [`scene_frozen`])? A
/// sleeping booth camera freezes it, as the reference ticks an emitter only inside a draw. A
/// draining pool never freezes, or it could never empty.
fn booth_frozen(cam_active: bool, draining: bool) -> bool {
    !cam_active && !draining
}

/// Does this emitter's scene freeze it: its booth camera, or its owner
/// ([`super::ParticleEmitter::set_frozen`]), since one tile-atlas camera draws many panes?
/// `booth` is whether the booth camera is active, `None` in the world; draining overrides both.
fn scene_frozen(booth: Option<bool>, owner_frozen: bool, draining: bool) -> bool {
    booth.is_some_and(|cam_active| booth_frozen(cam_active, draining))
        || (owner_frozen && !draining)
}

/// Per frame: emit, integrate and expand each emitter's pool into the shared stream.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn simulate_particles(
    // Paired to stay inside Bevy's 16-parameter limit.
    (time, tuning): (Res<Time>, Res<ParticleTuning>),
    // The far-clip wall bounds an entity-owned emitter's draw.
    view: Res<crate::view::ViewDistance>,
    interleave: WaterInterleave,
    mut commands: Commands,
    cam: Query<(Entity, &GlobalTransform, &Camera, &Projection), With<WorldCamera>>,
    owners: Owners,
    // Model-particle instances, hidden with their frozen emitter.
    mut child_draws: Query<
        (&mut Transform, &mut GlobalTransform, &mut Visibility),
        (
            With<ChildDraw>,
            Without<ParticleEmitter>,
            crate::view::SceneObject,
        ),
    >,
    images: Res<Assets<Image>>,
    mut quads: ResMut<EffectQuads>,
    // The ground-snap probe (file 0x2000): the walking collision geometry.
    spatial: SpatialQuery,
    owner_mul: OwnerMultipliers,
    // `Without<WorldCamera>` keeps the `&mut GlobalTransform` disjoint from the camera read.
    mut emitters: Query<
        (
            Entity,
            &mut ParticleEmitter,
            &mut Transform,
            &mut GlobalTransform,
            Option<&EmitterFade>,
            Option<&RenderLayers>,
            Option<&EffectLightOverride>,
            Option<&crate::interior::EmitterLitBy>,
            Has<FullEmissionRate>,
            Has<crate::scene_list::FrameSceneMember>,
        ),
        crate::view::SceneObject,
    >,
    // Booth cameras: a booth-layered emitter faces its own, matched by layer.
    booth_cams: Query<
        (Entity, &GlobalTransform, &RenderLayers, &Camera),
        (
            With<Camera3d>,
            Without<WorldCamera>,
            Without<ParticleEmitter>,
            Without<ChildDraw>,
        ),
    >,
    // A hosted emitter's clock: its host's live bone state at the emitter's own bone.
    hosts: crate::scene_list::BoneHostQuery,
    mut dumps: super::dumps::Dumps,
    mut scratch: Local<WalkScratch>,
) {
    let Ok((world_cam, cam_tf, camera, projection)) = cam.single() else {
        return;
    };
    // Clamped so a load hitch cannot fling every particle out in one step.
    let dt = time.delta_secs().min(0.1);
    if dt <= 0.0 {
        return;
    }
    // A frame scene's clock runs on whole while one of its models is out of its walk.
    let raw_dt = time.delta_secs();
    let cam_pos = cam_tf.translation();
    // The emission scalar, unfloored: the reference's emission (`0x97d8c0`) multiplies it straight
    // in.
    let density = tuning.density;
    let snap_filter = crate::collision::WorldCollision::body_filter();
    let (_, cam_rot, _) = cam_tf.to_scale_rotation_translation();
    let cam_right = cam_rot * Vec3::X;
    let cam_up = cam_rot * Vec3::Y;
    // The far-clip axis the owner doodad's own cull uses, so the two cross the wall together.
    let cam_fwd = Vec3::from(cam_tf.forward());
    let farclip = view.farclip;
    let eye_submerged = interleave.eye_submerged();
    let water_dirty = interleave.surfaces_changed();
    let dump_frame = dumps.depth_frame(time.elapsed_secs());
    let emit_dump = dumps.emit.due(time.elapsed_secs());
    let shared_now = time.elapsed_secs_f64();

    // The walk runs on the compute pool: an emitter's step reads the shared world and writes
    // only its own row. Hiding a frozen pool's model instances, despawns and the drawn pools are
    // collected per thread and applied after, the pools in entity order so the stream is stable.
    let scratch = &mut *scratch;
    let dumps_cell = std::sync::Mutex::new(&mut dumps);
    emitters
        .par_iter_mut()
        .batching_strategy(bevy::ecs::batching::BatchingStrategy::fixed(64))
        .for_each(
            |(
                entity,
                mut emitter,
                mut entity_tf,
                mut entity_global,
                fade,
                layers,
                light_override,
                lit_by,
                full_rate,
                frame_member,
            )| {
                let ParticleEmitter {
                    def,
                    ride,
                    placement,
                    owner,
                    on_owner_loss,
                    draining,
                    alpha_src,
                    kept_alpha,
                    alpha,
                    pane_alpha,
                    anchor,
                    anchor_pos,
                    particles,
                    tumble,
                    water_cache,
                    accumulator,
                    pool,
                    emitter_prev,
                    inherit_accum,
                    inherit_vel,
                    gate_prev,
                    params_now,
                    rate_now,
                    age,
                    host,
                    seq,
                    rng,
                    owner_reach,
                    sort_group,
                    sort_host,
                    size_scale,
                    water_bound,
                    texture,
                    recursion: _,
                    light_node: _,
                    children,
                    geometry: _,
                    model_instances,
                    link_root,
                    gated,
                    frozen,
                    away,
                    walked,
                    clip,
                    gpu_template,
                } = &mut *emitter;
                // Set again below once it may draw this frame.
                *walked = false;
                // 0. Track a streamed owner's transform; once it is gone, free or drain per
                //    `on_owner_loss`, whatever the animate list or a freeze says: the reference
                //    frees a model's emitters in its destructor.
                if let Some(o) = *owner {
                    match owners.transforms.get(o) {
                        Ok(gt) => *placement = gt.compute_transform(),
                        Err(_) => {
                            *owner = None;
                            match *on_owner_loss {
                                OwnerLoss::Free => {
                                    for slot in model_instances.iter() {
                                        for (e, _) in &slot.meshes {
                                            scratch.despawns.borrow_local_mut().push(*e);
                                        }
                                    }
                                    scratch.despawns.borrow_local_mut().push(entity);
                                    return;
                                }
                                OwnerLoss::Drain => {
                                    *draining = true;
                                    // The pool lives out its lifespans in place, like a missile's impact.
                                    if !particles.is_empty() {
                                        debug!(
                                        "fx orphan: emitter {entity} ({}) lost its owner with {} \
                                     live particles frozen at {:?}",
                                        texture
                                            .path()
                                            .map_or_else(|| "<no path>".into(), |p| p.to_string()),
                                        particles.len(),
                                        *anchor_pos
                                    );
                                    }
                                }
                            }
                        }
                    }
                }
                // The scene animate list's membership: a linked model's emitters tick
                // (`0x821bfd` -> `0x828a00` -> `0x8309c0` -> `0x97eb10`); unlinked they freeze. An
                // attached child model's slot byte is the parent's attachment visibility track
                // (`0x82e550` -> `0x82e5b8`, read at `0x828f50`/`0x828f57`, called at `0x828f5e`).
                let root = (*link_root).or(*anchor).or(*owner);
                let linked = root.is_none_or(|r| owners.links.linked(r))
                    && match (*link_root, *anchor) {
                        (Some(parent), Some(model)) if parent != model => {
                            owners.links.shown(model, shared_now)
                        }
                        _ => true,
                    };
                // A placed doodad's gated emitter stays gated while no cull links its model.
                if *gated
                    && !linked
                    && owner.is_none()
                    && fade.is_some()
                    && layers.is_none()
                    && !*draining
                {
                    return;
                }
                // The camera the quads face, the LOD measures from and the draw targets: a booth-layered
                // emitter's booth camera, else the world camera.
                let booth = layers
                    .filter(|l| !l.intersects(&RenderLayers::default()))
                    .and_then(|l| booth_cams.iter().find(|(_, _, cl, ..)| cl.intersects(l)));
                let is_booth = booth.is_some();
                // A frozen scene holds pool and age, pushes no quads, and hides model instances once.
                if scene_frozen(booth.map(|(_, _, _, c)| c.is_active), *frozen, *draining) {
                    if !*gated {
                        *gated = true;
                        for slot in model_instances.iter() {
                            for (e, _) in &slot.meshes {
                                scratch.hides.borrow_local_mut().push(*e);
                            }
                        }
                    }
                    return;
                }
                // A frame scene's model out of its frame's walk (a select record another replaced,
                // one under a stage still loading; [`crate::scene_list::FrameReach`]): the walk
                // never reaches it (`0x828a12`, `0x828f30`-`0x828f5e`), so its clouds neither tick
                // nor draw, children included, while the scene's clock runs on. Its next animate
                // steps them by the whole time since it last animated (`model+0x8c`,
                // `0x828ccc`-`0x828cfe`).
                if frame_member
                    && !*draining
                    && (*anchor)
                        .or(*alpha_src)
                        .or(*owner)
                        .is_some_and(|m| !owners.links.frame.reached(m))
                {
                    *away += raw_dt;
                    if !*gated {
                        *gated = true;
                        for slot in model_instances.iter() {
                            for (e, _) in &slot.meshes {
                                scratch.hides.borrow_local_mut().push(*e);
                            }
                        }
                    }
                    return;
                }
                // Unlinked: the owner model is not in this frame's scene animate list, so the
                // reference's effect pass (`0x821bfd` -> `0x828a00`) never reaches it; pool and age
                // freeze (`[obj+0x88]` accumulates nothing) and resume with one frame's dt. A
                // draining pool never freezes, or it could never empty.
                if !linked && !*draining {
                    if !*gated {
                        *gated = true;
                        for slot in model_instances.iter() {
                            for (e, _) in &slot.meshes {
                                scratch.hides.borrow_local_mut().push(*e);
                            }
                        }
                    }
                    return;
                }
                if is_booth {
                    *gated = false;
                }
                // A frame scene's cloud past the walk may draw this frame: the click's frame may
                // still withdraw it (`retract_unreached_frame_effects` in the app).
                *walked = frame_member;
                let (draw_cam, e_cam_pos, e_right, e_up) = match booth {
                    Some((cam_entity, tf, ..)) => {
                        let (_, rot, _) = tf.to_scale_rotation_translation();
                        (cam_entity, tf.translation(), rot * Vec3::X, rot * Vec3::Y)
                    }
                    None => (world_cam, cam_pos, cam_right, cam_up),
                };
                // A linked model's emitters tick whether the culls kept it or not, and one they left
                // out draws nothing: the effect pass updates them (`0x828eca`) and then tests the
                // model's draw bits (`0x828eda`, `0x828f05`). Its model instances hide once.
                let drawn = if fade.is_some() {
                    // A placed doodad's: its model's own cull.
                    root.is_none_or(|r| owners.links.drawn(r))
                } else if !is_booth && !*draining {
                    // Entity-owned emitters carry no `EmitterFade`, and vmangos streams transports
                    // map-wide, so the far-clip wall bounds their draw too. Exempt: booth emitters
                    // (their own camera), draining ones (a frozen pool never empties), a vanished
                    // owner (it drains). The subject is the owner's live position.
                    let subject = match *owner {
                        Some(o) => owners.at(o),
                        None => Some(*anchor_pos),
                    };
                    // And the owner's own draw verdict and its model's: an emitter is a world root,
                    // so no hide or cull on its model's hierarchy reaches it.
                    let model_drawn = owner.is_none_or(|o| owners.drawn(o))
                        && root.is_none_or(|r| owners.links.drawn(r));
                    // The unit visibility check's hidden result clears the base model's
                    // particle-list bit (`0x4f8e7e`-`0x4f8e8c`), so its own emitters draw nothing.
                    let model_hidden = alpha_src.is_some_and(|a| owners.model_hidden(a));
                    subject.is_none_or(|at| {
                        model_drawn
                            && !model_hidden
                            && crate::view::within_farclip(farclip, cam_pos, cam_fwd, at, 0.0)
                    })
                } else {
                    true
                };
                if drawn {
                    *gated = false;
                } else if !*gated {
                    *gated = true;
                    for slot in model_instances.iter() {
                        for (e, _) in &slot.meshes {
                            scratch.hides.borrow_local_mut().push(*e);
                        }
                    }
                }
                // The water test's model frame, before `anchor` is shadowed: the instance root. A joint
                // owner only seeds the room walk, as a joint's transform is not the instance matrix.
                let water_model = (*anchor).or(*owner);
                let water_gt = (*anchor).and_then(|e| owners.transforms.get(e).ok().copied());
                let water_bound = *water_bound;
                // The animate's dt: one frame's, or, back in its frame's walk, the whole time since
                // the model last animated (`0x828ccc`-`0x828cfe`: scene time less `model+0x8c`).
                let dt = if *away > 0.0 {
                    std::mem::take(away) + raw_dt
                } else {
                    dt
                };
                *age += dt;
                // The tracks sample the emitter's own bone state (array at model+0x94, stride 0xac, indexed at `0x82d377`/`0x82d37d`): primary slot/time, plus the secondary slot/time and blend factor the float tracks mix by (`0x82b3ca`-`0x82b447`).
                let clock = match *host {
                    Some(h) => match hosts.get(h) {
                        Ok(host) => {
                            let clock = crate::scene_list::AttachmentPose::from_host(host)
                                .bone_play(def.bone, shared_now);
                            match clock.seq {
                                Some(s) => {
                                    *seq = Some(s);
                                    clock
                                }
                                None => benilla_formats::TrackClock::primary(*seq, 0.0),
                            }
                        }
                        Err(_) => benilla_formats::TrackClock::primary(*seq, 0.0),
                    },
                    None => benilla_formats::TrackClock::primary(*seq, *age),
                };
                let (clock_seq, elapsed_s) = (clock.seq, clock.time);
                // The global-sequence cursor: the spawn age is `sceneNow − attach`.
                let gseq_now = f64::from(*age);
                // `anchored` is world mode (file flag `0x10` clear); see [`Particle`].
                let anchored = !def.model_space();

                if *draining
                    && particles.is_empty()
                    && children.iter().all(|c| c.particles.is_empty())
                {
                    for slot in model_instances.iter() {
                        for (e, _) in &slot.meshes {
                            scratch.despawns.borrow_local_mut().push(*e);
                        }
                    }
                    scratch.despawns.borrow_local_mut().push(entity);
                    return;
                }
                // The draw alpha this cloud's particles take: the model's render alpha (`+0x178`
                // into model `+0x198` at `0x82f26e`, clamped into `emitter+0x130` at `0x830c05`),
                // the distance fade, or the model frame's pane alpha on a UI pane.
                *alpha = super::emitter_alpha(
                    alpha_src.map_or(1.0, |e| kept_alpha.read(&owner_mul.alphas, e)),
                    fade.map_or(1.0, |f| f.distance_alpha(cam_pos)),
                    *pane_alpha,
                );
                // The model's animate pass arms `model+0x90` once it runs at full alpha
                // (`0x828f6d` compares `+0x198` with 1.0, `0x828f7b` stores 1), per model, not per
                // emitter: its own emitters hold every track sample while the enable byte is zero
                // (`0x82d3e3`-`0x82d3f3`). A child cloud belongs to the recursion model its emitter
                // created (`0x97aeb0` -> `0x97ae00`), which never joins the animate list.
                let host_model = (*alpha_src).or(*anchor).or(*link_root).or(*owner);
                let model_host = host_model.unwrap_or(entity);
                if owners.model_alive(model_host)
                    && *alpha >= 1.0
                    && !owners.animated_full_alpha(model_host)
                {
                    scratch.armed.borrow_local_mut().push(model_host);
                }
                let model_armed = owners.animated_full_alpha(model_host);
                // Dormant: the reference's effect pass skips an inactive emitter (`0x830c2f`,
                // `+0x85` clear): nothing live, not draining and not emitting at this clock, which
                // must run every frame.
                if particles.is_empty()
                    && !*draining
                    && children.iter().all(|c| c.particles.is_empty())
                    && !def.timing.emitting(clock_seq, elapsed_s, gseq_now)
                {
                    // Its burst arms again all the same (`0x830a47`-`0x830a49`, ahead of the skip).
                    *gate_prev = false;
                    return;
                }
                // The model's live translation, or the last known while the pool drains.
                match *anchor {
                    Some(a) => {
                        if let Ok(gt) = owners.transforms.get(a) {
                            *anchor_pos = gt.translation();
                        }
                    }
                    None if owner.is_none() => *anchor_pos = placement.translation,
                    None => {} // joint-owned, unanchored (placed doodads): the spawn placement stands
                }
                // `$WOW_EMIT_DUMP`'s model, taken before `anchor` is shadowed below.
                let dump_owner = (*host).or(*anchor);

                // 0a. The ride frame (model `[+0x17c]`): the transport the model stands on, inherited
                //     down the `ParentModel` chain; one that streamed out reads as none.
                let deck = anchor
                    .or(*owner)
                    .and_then(|model| owners.rides.source(model))
                    .and_then(|t| {
                        owners
                            .transforms
                            .get(t)
                            .ok()
                            .map(|gt| (t, crate::ride_frame::ride_matrix(gt)))
                    })
                    // Model mode ignores the ride frame: it rides its host.
                    .filter(|_| anchored);
                // Boarding and leaving re-express every live particle; a moving deck folds nothing, the
                // draw's live `A` carries it.
                if let Some(fold) = ride.retarget(deck) {
                    let rot = Quat::from_mat3a(&fold.matrix3);
                    for p in particles
                        .iter_mut()
                        .chain(children.iter_mut().flat_map(|c| &mut c.particles))
                    {
                        p.pos = fold.transform_point3(p.pos);
                        p.vel = rot * p.vel;
                    }
                    // The emitter-motion state crosses too, or the frame change reads as motion;
                    // whether the reference re-expresses `rt+0x248` is untraced.
                    *emitter_prev = emitter_prev.map(|prev| fold.transform_point3(prev));
                    *inherit_vel = rot * *inherit_vel;
                }
                // Births bake through `rt+0x1fc = srcMx · A⁻¹`, so the stored-frame terms below are
                // deck-relative; `placement` stays world for the LOD, water side and model draw.
                let emit_place = match ride.matrix() {
                    Some(a) => {
                        let inv = a.inverse();
                        Transform {
                            translation: inv.transform_point3(placement.translation),
                            rotation: Quat::from_mat3a(&inv.matrix3) * placement.rotation,
                            scale: placement.scale,
                        }
                    }
                    None => *placement,
                };

                // 0b. The emitter-motion terms feed off the origin's one-frame Δ in the stored frame
                //     (`rt+0x22c`, the translation row of `rt+0x1fc`), refreshed every frame
                //     (`rt+0x248`). Deviation: in model mode the reference adds the raw world vector to
                //     local coordinates; we fold it into the local frame, because our world axes are
                //     Bevy's, not WoW's.
                let emitter_world = emit_place.transform_point(wow_to_bevy(def.position));
                let emitter_delta = emitter_prev.map_or(Vec3::ZERO, |prev| emitter_world - prev);
                *emitter_prev = Some(emitter_world);
                // R(+Z, 90°) is applied at emission, so stored vectors are post-R and these folds R-free;
                // the reference folds it in its draw matrix, an equivalent composition.
                // World to the stored frame: the identity in world mode.
                let to_stored = |world: Vec3, placement: &Transform| {
                    if anchored {
                        world
                    } else {
                        Vec3::from(bevy_to_wow(
                            (placement.rotation.inverse() * world)
                                / placement.scale.max(Vec3::splat(1e-6)),
                        ))
                    }
                };
                let fraction = follow_fraction(def, emitter_delta.length() / dt);
                let follow = if fraction == 0.0 || emitter_delta == Vec3::ZERO {
                    Vec3::ZERO
                } else {
                    to_stored(fraction * emitter_delta, &emit_place)
                };
                // Velocity inherit (file 0x40): the 30 Hz trigger, zeroed with nothing live (rt+0x64).
                if def.inherits_emitter_motion() {
                    inherit_trigger(
                        inherit_accum,
                        inherit_vel,
                        dt,
                        emitter_delta,
                        !particles.is_empty(),
                        def.inherit_scale,
                    );
                }

                // Every track samples per frame on the current sequence's clock: a hosted emitter's
                // host's playing sequence and clip time, else its slot on the spawn-age clock. Births
                // read the frame's values (Frost Nova's radius grows with its ring). A zero enable
                // byte once the model has animated at full alpha holds every sampled track
                // (`0x82d3e3`-`0x82d3f3`).
                let gate_on = def.timing.emitting(clock_seq, elapsed_s, gseq_now);
                let (now, base_rate) = if model_armed && !gate_on {
                    (*params_now, *rate_now)
                } else {
                    let now = def.params.sample_at(clock, gseq_now);
                    let rate = def.timing.rate_at(clock, gseq_now);
                    *params_now = now;
                    *rate_now = rate;
                    (now, rate)
                };

                // 1. Integrate the live pool ([`integrate_particle`]): up is WoW +Z in model mode and Bevy
                //    +Y in world mode; gravity is read live each frame, as the reference does.
                let g = now.gravity;
                let drag = def.drag;
                // Kill-outbound: the emitter's live origin in the stored frame, composed like a birth.
                let kill_origin = def.kill_outbound().then(|| {
                    if anchored {
                        emitter_world
                    } else {
                        Vec3::from(def.position)
                    }
                });
                // 2. Emit, in each step below: [`accumulate_emission`] owes births from a continuous
                //    pour or a burst's rising edge, at the rate track step-sampled on the clip clock;
                //    the enabled track (file +0x1dc) gates new births only. The reference's one particle distance
                //    mechanism is this emission LOD: × clamp(1 − (camDist − 50)·0.02, 0.25, 1), then ×
                //    `particleDensity`. A [`FullEmissionRate`] emitter skips the LOD (`0x97d8cf`).
                let emitting = !*draining && gate_on;
                let rate = vary_rate(def, base_rate, rng);
                let dist_lod = (1.0 - (placement.translation.distance(e_cam_pos) - 50.0) * 0.02)
                    .clamp(0.25, 1.0);
                let own_lod = if full_rate { 1.0 } else { dist_lod };
                // The particle step's split of the animate's dt ([`particle_steps`]), at most one
                // 0.1 s step on a clamped frame; the emitter's move is shared over the steps.
                let steps = particle_steps(dt, now.lifespan);
                let follow = steps.share_of(follow);
                for dt in steps.dts() {
                    let env = StepEnv::new(
                        dt,
                        g,
                        drag,
                        anchored,
                        kill_origin,
                        follow,
                        now.lifespan,
                        def.lifespan_vary,
                    );
                    integrate_pool_with_tumble(particles, tumble, &env);

                    let burst = accumulate_emission(
                        def.burst(),
                        rate,
                        emitting,
                        density * own_lod,
                        dt,
                        accumulator,
                        gate_prev,
                    );
                    if burst > 0.0 && benilla_assets::trace::enabled() {
                        benilla_assets::trace::line(
                            "fx",
                            &format!("burst n={burst} t={elapsed_s:.2}s"),
                        );
                    }
                    // The pool grows on the steps that can bear (`0x97dd3b`-`0x97dd5b`): a pour's
                    // enabled ones, a burst's own.
                    if emitting && (burst > 0.0 || !def.burst()) {
                        let slots =
                            pool_slots(now.lifespan, def.lifespan_vary, base_rate, def.rate_vary);
                        *pool = (*pool).max(slots);
                        for child in children.iter_mut() {
                            child.grow_pool(slots);
                        }
                    }
                    let free = pool.saturating_sub(particles.len());
                    for _ in 0..take_births(def.burst(), emitting, accumulator, free) {
                        let rolls = BirthRolls::roll(def, rng);
                        let (base, dir) = emit_local(def, &now, rng);
                        let speed = now.emission_speed
                            * (1.0 + now.speed_variation * (rand01(rng) * 2.0 - 1.0));
                        // World mode (`0x10` clear) bakes a birth into world through the live emitter
                        // matrix; model mode stores it local and the draw re-applies the matrix.
                        let (mut pos, vel) = if anchored {
                            (
                                emit_place.transform_point(wow_to_bevy(base.to_array())),
                                emit_place.rotation
                                    * (emit_place.scale * wow_to_bevy((dir * speed).to_array())),
                            )
                        } else {
                            (base, dir * speed)
                        };
                        // Ground snap (file 0x2000): at birth, in world mode, a 20 yd probe down against
                        // the walking collision sets a hit particle on the surface, lifted by its birth
                        // size.
                        if anchored && def.ground_snap() {
                            // Probed at the world point and stored back; a yaw-only `A` keeps world down.
                            let world = ride.to_world(pos);
                            if let Some(hit) =
                                spatial.cast_ray(world, Dir3::NEG_Y, 20.0, true, &snap_filter)
                            {
                                let lift = def.over_life.sample(0.0).size[1] * rolls.size_mul[1];
                                pos = ride.to_stored(world.with_y(world.y - hit.distance + lift));
                            }
                        }
                        // Inherit (the kernels' closing block): `vel += (1 + S11·speedVariation) · inherit`.
                        let vel = if def.inherits_emitter_motion() && *inherit_vel != Vec3::ZERO {
                            vel + (1.0 + now.speed_variation * rand_s11(rng))
                                * to_stored(*inherit_vel, &emit_place)
                        } else {
                            vel
                        };
                        // Model particles: orientation from the birth basis; the tumble's X is
                        // `min + u·range`, but Y and Z are a [1, 2) mantissa times the range, their min
                        // unused, as the reference rolls them.
                        if def.geometry_model.is_some() {
                            let amin = def.angular_velocity_min;
                            let amax = def.angular_velocity_max;
                            let mut w = [
                                amin[0] + rand01(rng) * (amax[0] - amin[0]),
                                (1.0 + rand01(rng)) * (amax[1] - amin[1]),
                                (1.0 + rand01(rng)) * (amax[2] - amin[2]),
                            ];
                            if def.random_spin_sign() {
                                for a in &mut w {
                                    if next_u32(rng) & 1 == 0 {
                                        *a = -*a;
                                    }
                                }
                            }
                            // R(+Z, 90°) is a +90° turn about Bevy +Y, appended to the frame rotation.
                            let r90 = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
                            let quat = if anchored {
                                emit_place.rotation * r90
                            } else {
                                r90
                            };
                            tumble.push(ModelTumble {
                                quat,
                                angvel: wow_to_bevy(w),
                            });
                        }
                        let phase = next_u32(rng);
                        let age = birth_age(def.burst(), dt, rng);
                        particles.push(rolls.particle(def, now.lifespan, pos, vel, age, phase));
                    }

                    // 2b. Children drive off the post-birth pool with the values their emitters were
                    //     built with: their recursion model never animates (`0x97aeb0` creates it
                    //     through the scene, `0x97ae00` takes up to 4 emitters and sets flag 0x1), so
                    //     no track is ever sampled for them. A draining parent stops driving them.
                    for child in children.iter_mut() {
                        let c_emitting = !*draining;
                        let (c_now, c_rate_base) = (child.built_params, child.built_rate);
                        let c_rate = vary_rate(&child.def, c_rate_base, &mut child.rng);
                        drive_child(
                            child,
                            &c_now,
                            particles,
                            c_rate,
                            c_emitting,
                            density * dist_lod,
                            dt,
                            anchored,
                            &emit_place,
                        );
                        let c_env = StepEnv::new(
                            dt,
                            c_now.gravity,
                            child.def.drag,
                            anchored,
                            None,
                            Vec3::ZERO,
                            c_now.lifespan,
                            child.def.lifespan_vary,
                        );
                        integrate_pool(&mut child.particles, &c_env);
                    }
                }

                // Linked but outside the draw set: the pool ticked this frame, nothing draws.
                if *gated {
                    return;
                }

                // 3. Expand each pool once its texture is resident, never the fallback. The anchor is
                //    the draw's sort point, also published on the entity for the instruments.
                let anchor = if anchored {
                    *anchor_pos
                } else {
                    placement.translation
                };
                // Written directly for same-frame readers: we run after the animate, at the world
                // root.
                if entity_tf.translation != anchor {
                    entity_tf.bypass_change_detection().translation = anchor;
                }
                entity_global.set_if_neq(GlobalTransform::from(*entity_tf));
                let frame = DrawFrame {
                    anchored,
                    alpha: *alpha,
                    ride: *ride,
                    size_scale: *size_scale,
                };
                let cam = CamBasis {
                    right: e_right,
                    up: e_up,
                };
                // A geometry emitter draws instances ([`super::model`]), never quads.
                let textured = images.contains(&*texture);
                let want_quads = def.geometry_model.is_none() && textured;
                let forward = e_up.cross(e_right);
                let depth = |p: Vec3| {
                    forward.dot(if anchored {
                        ride.to_world(p)
                    } else {
                        placement.transform_point(wow_to_bevy(p.to_array()))
                    })
                };
                if want_quads {
                    farthest_first(def, particles, depth);
                }
                for child in children.iter_mut() {
                    farthest_first(&child.def, &mut child.particles, depth);
                }
                // One rung for every effect of a model, plus the water interleave: a cloud on the eye's
                // far side sorts under the water pass, classified once per model. Static doodads never
                // move, so cache their verdict until water surfaces change or the eye crosses water.
                let far = if is_booth {
                    false
                } else if water_model.is_none() {
                    if !water_dirty
                        && matches!(*water_cache, Some((sub, _)) if sub == eye_submerged)
                    {
                        water_cache.unwrap().1
                    } else {
                        let f = model_far_side(
                            &interleave,
                            water_model,
                            water_gt.as_ref(),
                            water_bound,
                            placement.translation,
                        );
                        *water_cache = Some((eye_submerged, f));
                        f
                    }
                } else {
                    model_far_side(
                        &interleave,
                        water_model,
                        water_gt.as_ref(),
                        water_bound,
                        placement.translation,
                    )
                };
                // Trace tag `fx`: which clouds sorted under the water pass this frame.
                if far && !particles.is_empty() && benilla_assets::trace::enabled() {
                    benilla_assets::trace::line(
                        "fx",
                        &format!(
                            "far-side cloud at=[{:.1},{:.1},{:.1}] n={}",
                            placement.translation.x,
                            placement.translation.y,
                            placement.translation.z,
                            particles.len()
                        ),
                    );
                }
                // The place among the model's batches, by the emitter's own plane; a child pool takes
                // its own plane at the parent's depth (`0x822ce3`).
                // An attached model's sort depth is its top model's (`0x82e371`).
                let sort_origin = sort_host.and_then(|h| owners.at(h)).unwrap_or(*anchor_pos);
                let sort = |plane: i16| {
                    sort_group.map(|group| crate::model_render::EffectSort {
                        group,
                        origin: sort_origin,
                        center: ride.to_world(emitter_world),
                        plane,
                        kind: crate::model_render::EffectKind::Particles,
                    })
                };
                let bias = if sort_group.is_some() {
                    0.0
                } else {
                    super::owner_last_bias(*owner_reach)
                } + if far {
                    crate::sky_order::FAR_SIDE_BIAS
                } else {
                    0.0
                };
                // `$WOW_EMIT_DUMP`, here so `live` counts this frame's births.
                if emit_dump {
                    dumps_cell
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .emit
                        .dump(
                            dump_owner,
                            &super::emitdump::Decision {
                                def,
                                seq: clock_seq,
                                elapsed: elapsed_s,
                                rate,
                                emitting,
                                live: particles.len(),
                                now: &now,
                                at: emitter_world,
                            },
                        );
                }
                // `$WOW_PARTICLE_DEPTHDUMP` over this pool's quads; booths draw to their own target.
                let dump_at = dump_frame
                    .filter(|_| {
                        !is_booth
                            && def.geometry_model.is_none()
                            && !particles.is_empty()
                            && super::depthdump::bone_selected(u32::from(def.bone))
                    })
                    // The world point: `emitter_world` is in the stored frame.
                    .map(|fidx| (fidx, ride.to_world(emitter_world)));
                // The model's committed light, shared by its child draws: one light node per model.
                let committed = owner_mul.committed_light(lit_by);
                let spec = EffectDrawSpec {
                    cam: draw_cam,
                    texture: texture.id(),
                    blend: def.blend.into(),
                    fog: EffectFog::for_blend(def.flags, def.blend),
                    // Set from the expansion's light fold.
                    lighting: EffectLighting::None,
                    anchor,
                    bias,
                    sort: sort(def.priority_plane),
                    raster_bias: 0,
                    raster_slope: 0.0,
                    cam_relative: false,
                    no_depth_test: false,
                    main_entity: entity,
                    light: light_override.map(|l| l.0.clone()),
                    // A UI model tile's pane cell (`set_clip`); `None` in the world.
                    clip: *clip,
                };
                // Child pools: their own texture, blend and fog, the parent's anchor and rung.
                let mut kids = Vec::new();
                let mut kid_specs = Vec::new();
                for (i, child) in children.iter().enumerate() {
                    if child.particles.is_empty() || !images.contains(&child.texture) {
                        continue;
                    }
                    kids.push(i);
                    kid_specs.push(EffectDrawSpec {
                        cam: draw_cam,
                        texture: child.texture.id(),
                        blend: child.def.blend.into(),
                        fog: EffectFog::for_blend(child.def.flags, child.def.blend),
                        // Its own record's lighting verdict, under the parent's light node.
                        lighting: EffectLighting::None,
                        anchor,
                        bias,
                        sort: sort(child.def.priority_plane),
                        raster_bias: 0,
                        raster_slope: 0.0,
                        cam_relative: false,
                        no_depth_test: false,
                        main_entity: entity,
                        light: light_override.map(|l| l.0.clone()),
                        // The parent's cell and clip.
                        clip: *clip,
                    });
                }
                scratch.walked.borrow_local_mut().push((
                    {
                        let quads = want_quads && !particles.is_empty();
                        // The GPU expansion takes every pool it can, unless the depth dump reads this
                        // pool's quads or `$WOW_FX_CPU` pins the CPU writer.
                        let gpu_ok = dump_at.is_none() && !fx_cpu();
                        let record =
                        |template: &mut Option<Option<Box<super::buffer::GpuPool>>>,
                         def: &benilla_formats::ParticleEmitterDef| {
                            template
                                .get_or_insert_with(|| {
                                    super::quads::pool_template(def).map(Box::new)
                                })
                                .as_deref()
                                .map(|t| {
                                    super::quads::pool_record(
                                        t, def, &frame, placement, &cam, committed,
                                    )
                                })
                        };
                        let gpu = (quads && gpu_ok)
                            .then(|| record(gpu_template, def))
                            .flatten();
                        let mut gpu_count = if gpu.is_some() {
                            drawn_count(def, particles.len())
                        } else {
                            0
                        };
                        let kid_gpu: Vec<_> = kids
                            .iter()
                            .map(|&i| {
                                let child = &mut children[i];
                                let rec = gpu_ok
                                    .then(|| record(&mut child.gpu_template, &child.def))
                                    .flatten();
                                if rec.is_some() {
                                    gpu_count += drawn_count(&child.def, child.particles.len());
                                }
                                rec
                            })
                            .collect();
                        ExpandJob {
                            entity,
                            frame,
                            placement: *placement,
                            cam,
                            quads,
                            committed,
                            kids,
                            gpu,
                            kid_gpu,
                            gpu_count,
                        }
                    },
                    CommitJob {
                        spec: Some(spec),
                        kid_specs,
                        dump_at,
                        textured,
                    },
                ));
            },
        );
    for e in scratch.hides.drain() {
        if let Ok((_, _, mut cv)) = child_draws.get_mut(e) {
            *cv = Visibility::Hidden;
        }
    }
    for e in scratch.despawns.drain() {
        commands.entity(e).despawn();
    }
    for e in scratch.armed.drain() {
        // `try_insert`: the host may carry a same-frame despawn already queued.
        commands
            .entity(e)
            .try_insert(crate::model_fade::ModelAnimatedFullAlpha);
    }
    // Index every walked job by `(entity, thread_slot, item_idx)` and sort the 16-byte keys
    // instead of moving 600-byte job structs; the per-thread Vecs keep their allocations.
    scratch.order.clear();
    let mut gpu_total: usize = 0;
    for (ti, jobs) in scratch.walked.iter_mut().enumerate() {
        for (ii, (job, _)) in jobs.iter().enumerate() {
            scratch.order.push((job.entity, ti as u32, ii as u32));
            gpu_total += job.gpu_count;
        }
    }
    scratch.order.sort_unstable_by_key(|&(e, _, _)| e);

    // Plan + pack pass: reserve GPU pools/draws directly in `quads`. Below `GPU_PACK_PARALLEL_MIN`
    // particles we pack inline in the same entity lookup (avoiding both zero-fill and thread-pool
    // wake overhead); above it we split large pools' particle ranges across `ComputeTaskPool`.
    let ro = emitters.as_readonly();
    scratch.gpu_slices.clear();
    scratch.cpu_draws.clear();
    scratch.cpu_slices.clear();
    let parallel_gpu = gpu_total >= GPU_PACK_PARALLEL_MIN;
    let gpu_base = quads.particles.len();
    let mut gpu_written: usize = 0;
    if !parallel_gpu && gpu_total > 0 {
        quads.particles.reserve(gpu_total);
    }

    let walked_vecs: Vec<&mut Vec<(ExpandJob, CommitJob)>> = scratch.walked.iter_mut().collect();
    // SAFETY-free indexed take: `scratch.order` visits each `(ti, ii)` at most once.
    let mut walked_vecs = walked_vecs;
    for &(_, ti, ii) in &scratch.order {
        let (job, commit) = &mut walked_vecs[ti as usize][ii as usize];
        let Ok((_, em, ..)) = ro.get(job.entity) else {
            continue;
        };
        let parent_len = drawn_count(&em.def, em.particles.len());
        if let Some(pool) = job.gpu.take() {
            if parent_len > 0 {
                let lighting = effect_lighting(em.def.lit, job.committed);
                let mut spec = commit.spec.take().expect("parent spec");
                spec.lighting = lighting;
                let dst_start = (gpu_base + gpu_written) as u32;
                let pool_idx =
                    quads.reserve_particle_draw(pool, parent_len as u32, dst_start, spec);
                if parallel_gpu {
                    push_gpu_slices(
                        &mut scratch.gpu_slices,
                        job.entity,
                        None,
                        pool_idx,
                        gpu_written,
                        parent_len,
                    );
                } else {
                    quads.particles.extend(
                        em.particles[..parent_len]
                            .iter()
                            .map(|p| super::quads::gpu_particle(p, pool_idx)),
                    );
                }
                gpu_written += parent_len;
            }
        } else if (job.quads && parent_len > 0) || commit.dump_at.is_some() {
            let lighting = effect_lighting(em.def.lit, job.committed);
            let mut spec = commit.spec.take().expect("parent spec");
            spec.lighting = lighting;
            // Reserve a slot in `quads.draws` so CPU draws keep exact walk order with GPU draws.
            let draw_idx = quads.draws.len();
            quads.reserve_placeholder_draw(spec);
            let slice_start = scratch.cpu_slices.len();
            if job.quads && parent_len > 0 {
                push_cpu_slices(
                    &mut scratch.cpu_slices,
                    job.entity,
                    None,
                    job.frame,
                    job.placement,
                    job.cam,
                    em.def.lit,
                    job.committed,
                    parent_len,
                );
            }
            let slice_end = scratch.cpu_slices.len();
            scratch.cpu_draws.push(CpuDraw {
                draw_idx,
                entity: job.entity,
                frame: job.frame,
                placement: job.placement,
                cam: job.cam,
                dump_at: commit.dump_at,
                textured: commit.textured,
                slices: slice_start..slice_end,
            });
        }

        for ((&child_idx, gpu), kid_spec) in job
            .kids
            .iter()
            .zip(job.kid_gpu.drain(..))
            .zip(commit.kid_specs.drain(..))
        {
            let child = &em.children[child_idx];
            let child_len = drawn_count(&child.def, child.particles.len());
            if child_len == 0 {
                continue;
            }
            let lighting = effect_lighting(child.def.lit, job.committed);
            let spec = EffectDrawSpec {
                lighting,
                ..kid_spec
            };
            if let Some(pool) = gpu {
                let dst_start = (gpu_base + gpu_written) as u32;
                let pool_idx = quads.reserve_particle_draw(pool, child_len as u32, dst_start, spec);
                if parallel_gpu {
                    push_gpu_slices(
                        &mut scratch.gpu_slices,
                        job.entity,
                        Some(child_idx),
                        pool_idx,
                        gpu_written,
                        child_len,
                    );
                } else {
                    quads.particles.extend(
                        child.particles[..child_len]
                            .iter()
                            .map(|p| super::quads::gpu_particle(p, pool_idx)),
                    );
                }
                gpu_written += child_len;
            } else {
                let draw_idx = quads.draws.len();
                quads.reserve_placeholder_draw(spec);
                let slice_start = scratch.cpu_slices.len();
                push_cpu_slices(
                    &mut scratch.cpu_slices,
                    job.entity,
                    Some(child_idx),
                    job.frame,
                    job.placement,
                    job.cam,
                    child.def.lit,
                    job.committed,
                    child_len,
                );
                let slice_end = scratch.cpu_slices.len();
                scratch.cpu_draws.push(CpuDraw {
                    draw_idx,
                    entity: job.entity,
                    frame: job.frame,
                    placement: job.placement,
                    cam: job.cam,
                    dump_at: None,
                    textured: true,
                    slices: slice_start..slice_end,
                });
            }
        }
    }
    for jobs in walked_vecs {
        jobs.clear();
    }

    // Pass 2 (large frames only): pack GPU particles directly into `quads.particles` across the
    // compute pool, splitting giant emitters' particle ranges across threads.
    if parallel_gpu && gpu_written > 0 {
        quads.particles.resize(
            gpu_base + gpu_written,
            super::buffer::GpuParticle::default(),
        );
        let dst = &mut quads.particles[gpu_base..];
        let slices = &scratch.gpu_slices;
        let pack_slice = |s: &GpuPackSlice, out: &mut [super::buffer::GpuParticle]| {
            let Ok((_, em, ..)) = ro.get(s.entity) else {
                return;
            };
            let src = match s.child_idx {
                Some(i) => &em.children[i].particles[s.src_start..s.src_start + s.len],
                None => &em.particles[s.src_start..s.src_start + s.len],
            };
            for (d, p) in out.iter_mut().zip(src) {
                *d = super::quads::gpu_particle(p, s.pool_idx);
            }
        };
        let pool = bevy::tasks::ComputeTaskPool::get();
        let batch_target = gpu_written
            .div_ceil(pool.thread_num().max(1) * 4)
            .max(GPU_PACK_CHUNK);
        let pack_slice = &pack_slice;
        pool.scope(|scope| {
            let mut rest = dst;
            let mut base_off = 0usize;
            let mut i = 0usize;
            while i < slices.len() {
                let start = i;
                let mut count = 0usize;
                while i < slices.len() && (count == 0 || count + slices[i].len <= batch_target) {
                    count += slices[i].len;
                    i += 1;
                }
                let (chunk_dst, tail) = rest.split_at_mut(count);
                rest = tail;
                let batch = &slices[start..i];
                let off = base_off;
                base_off += count;
                scope.spawn(async move {
                    for s in batch {
                        let local = s.dst_offset - off;
                        pack_slice(s, &mut chunk_dst[local..local + s.len]);
                    }
                });
            }
        });
    }

    // Pass 3: expand any CPU-writer pools (split by particle range across the compute pool) and
    // commit their vertex ranges into the reserved draw slots.
    if !scratch.cpu_draws.is_empty() {
        let expand_slice = |s: &CpuExpandSlice| -> Vec<EffectVertex> {
            let Ok((_, em, ..)) = ro.get(s.entity) else {
                return Vec::new();
            };
            let (def, src) = match s.child_idx {
                Some(i) => {
                    let c = &em.children[i];
                    (&c.def, &c.particles[s.src_start..s.src_start + s.len])
                }
                None => (&em.def, &em.particles[s.src_start..s.src_start + s.len]),
            };
            let mut verts = Vec::with_capacity(src.len() * 4);
            expand_quads(def, src, &s.frame, &s.placement, &s.cam, &mut verts);
            fold_committed_light(&mut verts, s.lit, s.committed);
            verts
        };
        let cpu_slices = &scratch.cpu_slices;
        let total: usize = cpu_slices.iter().map(|s| s.len).sum();
        let expanded: Vec<Vec<EffectVertex>> = if total < CPU_EXPAND_PARALLEL_MIN {
            cpu_slices.iter().map(expand_slice).collect()
        } else {
            let pool = bevy::tasks::ComputeTaskPool::get();
            let target = total
                .div_ceil(pool.thread_num().max(1) * 4)
                .max(CPU_EXPAND_CHUNK);
            let expand_slice = &expand_slice;
            pool.scope(|scope| {
                for batch in batches_by_len(cpu_slices, target, |s| s.len) {
                    scope.spawn(async move { batch.iter().map(expand_slice).collect::<Vec<_>>() });
                }
            })
            .into_iter()
            .flatten()
            .collect()
        };
        let mut had_empty = false;
        for draw in &scratch.cpu_draws {
            let start = quads.begin();
            for verts in &expanded[draw.slices.clone()] {
                quads.verts.extend_from_slice(verts);
            }
            if let Some((fidx, world)) = draw.dump_at {
                if let Ok((_, em, ..)) = ro.get(draw.entity) {
                    super::depthdump::dump_emitter(
                        fidx,
                        &em.def,
                        &em.particles[..drawn_count(&em.def, em.particles.len())],
                        &draw.frame,
                        &draw.placement,
                        world,
                        &draw.cam,
                        cam_tf,
                        camera,
                        projection,
                        draw.textured,
                        &quads.verts[start as usize..],
                    );
                }
            }
            let end = quads.verts.len() as u32;
            quads.draws[draw.draw_idx].range = start..end;
            if end == start {
                had_empty = true;
            }
        }
        if had_empty {
            quads.draws.retain(|d| !d.range.is_empty());
        }
    }
}

/// The parallel walk's per-thread outputs, kept across frames for their allocations.
#[derive(Default)]
pub(super) struct WalkScratch {
    /// Model instances of a pool that froze this frame, hidden after the walk.
    hides: bevy::utils::Parallel<Vec<Entity>>,
    /// Emitters, and their instances, freed or drained empty this frame.
    despawns: bevy::utils::Parallel<Vec<Entity>>,
    /// Host models that completed an animate at full alpha this frame (`0x828f7b`).
    armed: bevy::utils::Parallel<Vec<Entity>>,
    /// The drawn pools, with their draws.
    walked: bevy::utils::Parallel<Vec<(ExpandJob, CommitJob)>>,
    /// Reusable entity-sorted `(entity, thread_idx, item_idx)` keys indexing [`Self::walked`].
    order: Vec<(Entity, u32, u32)>,
    /// Per-range GPU particle pack tasks, split so large emitters fan out across threads.
    gpu_slices: Vec<GpuPackSlice>,
    /// CPU-expanded draws waiting on Pass 3.
    cpu_draws: Vec<CpuDraw>,
    /// Per-range CPU quad expansion tasks.
    cpu_slices: Vec<CpuExpandSlice>,
}

/// Below this many GPU particles the direct pack runs inline (faster than waking the compute pool).
const GPU_PACK_PARALLEL_MIN: usize = 6144;
/// Maximum particles in one GPU pack slice (and target batch floor): splits giant emitters.
const GPU_PACK_CHUNK: usize = 512;
/// Below this many CPU-expanded particles the expansion runs inline.
const CPU_EXPAND_PARALLEL_MIN: usize = 512;
/// Maximum particles in one CPU quad expansion slice, and the least a task takes: splits giant
/// emitters and groups small ones, as a task per emitter costs more than its few particles.
const CPU_EXPAND_CHUNK: usize = 128;

/// Consecutive runs of `items`, each closed once it holds `target` by `len`; order is kept.
fn batches_by_len<T>(
    items: &[T],
    target: usize,
    len: impl Fn(&T) -> usize,
) -> impl Iterator<Item = &[T]> {
    let mut rest = items;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut held = 0;
        let end = rest
            .iter()
            .position(|item| {
                held += len(item);
                held >= target
            })
            .map_or(rest.len(), |i| i + 1);
        let (batch, tail) = rest.split_at(end);
        rest = tail;
        Some(batch)
    })
}

struct GpuPackSlice {
    entity: Entity,
    child_idx: Option<usize>,
    pool_idx: u32,
    src_start: usize,
    dst_offset: usize,
    len: usize,
}

struct CpuDraw {
    draw_idx: usize,
    entity: Entity,
    frame: DrawFrame,
    placement: Transform,
    cam: CamBasis,
    dump_at: Option<(u32, Vec3)>,
    textured: bool,
    slices: std::ops::Range<usize>,
}

struct CpuExpandSlice {
    entity: Entity,
    child_idx: Option<usize>,
    frame: DrawFrame,
    placement: Transform,
    cam: CamBasis,
    lit: bool,
    committed: Option<[f32; 3]>,
    src_start: usize,
    len: usize,
}

fn push_gpu_slices(
    out: &mut Vec<GpuPackSlice>,
    entity: Entity,
    child_idx: Option<usize>,
    pool_idx: u32,
    dst_base: usize,
    total_len: usize,
) {
    let mut src_start = 0;
    while src_start < total_len {
        let len = (total_len - src_start).min(GPU_PACK_CHUNK);
        out.push(GpuPackSlice {
            entity,
            child_idx,
            pool_idx,
            src_start,
            dst_offset: dst_base + src_start,
            len,
        });
        src_start += len;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_cpu_slices(
    out: &mut Vec<CpuExpandSlice>,
    entity: Entity,
    child_idx: Option<usize>,
    frame: DrawFrame,
    placement: Transform,
    cam: CamBasis,
    lit: bool,
    committed: Option<[f32; 3]>,
    total_len: usize,
) {
    let mut src_start = 0;
    while src_start < total_len {
        let len = (total_len - src_start).min(CPU_EXPAND_CHUNK);
        out.push(CpuExpandSlice {
            entity,
            child_idx,
            frame,
            placement,
            cam,
            lit,
            committed,
            src_start,
            len,
        });
        src_start += len;
    }
}

fn effect_lighting(lit: bool, committed: Option<[f32; 3]>) -> EffectLighting {
    match (lit, committed) {
        (false, _) => EffectLighting::None,
        (true, None) => EffectLighting::Scene,
        (true, Some(_)) => EffectLighting::Committed,
    }
}

/// What the expansion pass needs of one walked emitter: its frame, placement and camera basis.
struct ExpandJob {
    entity: Entity,
    frame: DrawFrame,
    placement: Transform,
    cam: CamBasis,
    /// The parent pool draws quads: textured, not a geometry emitter, not empty.
    quads: bool,
    committed: Option<[f32; 3]>,
    /// The child pools that draw, by index.
    kids: Vec<usize>,
    /// The parent pool's GPU expansion record, `None` for the CPU writer; per child likewise.
    gpu: Option<super::buffer::GpuPool>,
    kid_gpu: Vec<Option<super::buffer::GpuPool>>,
    /// Total GPU-packed particles owned by this emitter and its children.
    gpu_count: usize,
}

/// `$WOW_FX_CPU=1`: every pool takes the CPU writer, the GPU expansion's A/B and reference.
fn fx_cpu() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_FX_CPU").is_some())
}

/// The draws one walked emitter commits after the expansion, parent first.
struct CommitJob {
    spec: Option<EffectDrawSpec>,
    kid_specs: Vec<EffectDrawSpec>,
    /// The depth dump's frame and the emitter's world point, when this pool is dumped.
    dump_at: Option<(u32, Vec3)>,
    textured: bool,
}

/// The two per-model multipliers a cloud takes from its owner: render alpha and committed light.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct OwnerMultipliers<'w, 's> {
    /// The per-model render alpha, composed along the attached-model chain.
    alphas: crate::model_fade::ModelAlphas<'w, 's>,
    /// A lit emitter's light node, where its light is not the scene's own.
    lights: Query<'w, 's, &'static crate::interior::ParticleLight>,
}

impl OwnerMultipliers<'_, '_> {
    /// The committed light of the node this emitter registered under, if it has one.
    fn committed_light(&self, lit_by: Option<&crate::interior::EmitterLitBy>) -> Option<[f32; 3]> {
        self.lights.get(lit_by?.0).ok().map(|l| l.0)
    }
}

/// Fold a lit emitter's committed light into the RGB it just pushed and return its lighting: one
/// RGB per draw, multiplied in the shader's own gamma space. Without one the shader lights it.
fn fold_committed_light(
    verts: &mut [EffectVertex],
    lit: bool,
    committed: Option<[f32; 3]>,
) -> EffectLighting {
    match (lit, committed) {
        (false, _) => EffectLighting::None,
        (true, None) => EffectLighting::Scene,
        (true, Some(mul)) => {
            for v in verts {
                for (c, m) in v.color.iter_mut().zip(mul) {
                    // Clamp the product, not the light, which the reference leaves unclamped: GL
                    // clamps the lit vertex colour.
                    *c = (*c * m).clamp(0.0, 1.0);
                }
            }
            EffectLighting::Committed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        batches_by_len, birth_age, booth_frozen, fold_committed_light, follow_fraction,
        inherit_trigger, integrate_particle, is_above, particle_steps, scene_frozen, ChildEmitter,
        EffectLighting, EffectVertex, ModelTumble, Particle, ParticleSteps, StepEnv, Vec3,
    };
    use bevy::prelude::{Quat, Transform};

    /// The burst loop passes `w = 0`: the whole puff ages as one.
    #[test]
    fn a_burst_births_every_particle_at_age_zero() {
        let mut rng = 0x1234_5678;
        for _ in 0..64 {
            assert_eq!(birth_age(true, 0.016, &mut rng), 0.0);
        }
        // Not a function of dt: a hitch does not age a burst either.
        assert_eq!(birth_age(true, 5.0, &mut rng), 0.0);
    }

    #[test]
    fn a_poured_particle_is_born_aged_within_its_own_frame() {
        let mut rng = 0x9e37_79b9;
        let dt = 0.016;
        let mut saw_nonzero = false;
        for _ in 0..256 {
            let age = birth_age(false, dt, &mut rng);
            assert!((0.0..dt).contains(&age), "age {age} outside [0, {dt})");
            saw_nonzero |= age > 0.0;
        }
        assert!(saw_nonzero, "the seed is a real draw, not a constant 0");
    }

    /// `birth_age`'s clamp stands in for the reference's 0.1 s substep.
    #[test]
    fn a_hitch_frame_cannot_birth_a_particle_older_than_the_substep_cap() {
        let mut rng = 0xdead_beef;
        for _ in 0..256 {
            let age = birth_age(false, 5.0, &mut rng);
            assert!((0.0..0.1).contains(&age), "age {age} outside [0, 0.1)");
        }
    }

    fn one_quad() -> Vec<EffectVertex> {
        vec![
            EffectVertex {
                pos: [0.0; 3],
                uv: [0.0; 2],
                color: [0.8, 0.4, 0.2, 0.5],
            };
            4
        ]
    }

    /// Alpha is never lit: it is the blend weight, and the additive `rgb·α` would square the light.
    #[test]
    fn a_committed_light_folds_into_the_rgb_and_leaves_the_blend_weight_alone() {
        let mut verts = one_quad();
        assert_eq!(
            fold_committed_light(&mut verts, false, Some([0.5, 0.5, 0.5])),
            EffectLighting::None,
            "an UNLIT emitter takes no light at all, committed or not"
        );
        assert_eq!(verts[0].color, [0.8, 0.4, 0.2, 0.5]);

        assert_eq!(
            fold_committed_light(&mut verts, true, None),
            EffectLighting::Scene,
            "lit with no node of its own is the exterior lane — the shader's, per view"
        );
        assert_eq!(verts[0].color, [0.8, 0.4, 0.2, 0.5], "and it folds nothing");

        assert_eq!(
            fold_committed_light(&mut verts, true, Some([0.5, 0.25, 0.0])),
            EffectLighting::Committed,
            "lit under a light node folds that node's constant in"
        );
        for v in &verts {
            assert_eq!(v.color, [0.4, 0.1, 0.0, 0.5]);
        }
    }

    /// A tie at `d == −r` is above, NaN below; r = 0 is the sign test, 0 above.
    #[test]
    fn membership_is_d_at_least_minus_r() {
        // A model bobbing within its radius of the plane stays above.
        assert!(is_above(-0.5, 2.0));
        assert!(is_above(-2.0, 2.0), "tie at d == -r lands above");
        assert!(!is_above(-2.1, 2.0));
        // r = 0 (the mesh lane): the sign test, 0 above.
        assert!(is_above(0.0, 0.0));
        assert!(!is_above(-0.1, 0.0));
        // NaN is below, the reference's unordered-compare branch.
        assert!(!is_above(f32::NAN, 2.0));
    }

    /// A sleeping booth camera freezes its emitters, as the reference ticks one only in a draw.
    #[test]
    fn a_sleeping_booth_camera_freezes_its_emitters() {
        // Asleep: the pane closed, the reference's cull.
        assert!(booth_frozen(false, false));
        // Drawn.
        assert!(!booth_frozen(true, false));
        // A draining pool runs out on any camera.
        assert!(!booth_frozen(false, true));
    }

    /// The tile atlas's one camera stays active while any cell is packed, so only the owner can
    /// freeze a pane that left the paint list.
    #[test]
    fn an_owner_freezes_a_cloud_whose_camera_still_says_drawn() {
        // The tile atlas's own shape: the camera is up, and the pane is not.
        assert!(!scene_frozen(Some(true), false, false), "drawing");
        assert!(
            scene_frozen(Some(true), true, false),
            "the owner parked the pane — the camera cannot see that"
        );
        // A booth camera still freezes its own scene.
        assert!(scene_frozen(Some(false), false, false));
        // A world-lane emitter has no booth camera; the owner still reaches it.
        assert!(!scene_frozen(None, false, false));
        assert!(scene_frozen(None, true, false));
        // Draining overrides both.
        assert!(!scene_frozen(Some(false), true, true));
        assert!(!scene_frozen(None, true, true));
    }

    fn particle(pos: Vec3, vel: Vec3) -> Particle {
        Particle {
            pos,
            vel,
            age: 0.0,
            life: 10.0,
            life_seed: 0.0,
            size_mul: [1.0; 2],
            base_spin: 0.0,
            spin: 0.0,
            cell: 0,
            phase: 0,
            fresh: false,
        }
    }

    fn env(kill_origin: Option<Vec3>, follow: Vec3) -> StepEnv {
        StepEnv::new(0.1, 0.0, 0.0, true, kill_origin, follow, 10.0, 0.0)
    }

    /// Splitting `ModelTumble` out keeps every quad particle inside a single 64-byte cache line.
    #[test]
    fn particle_fits_in_one_cache_line() {
        assert!(
            std::mem::size_of::<Particle>() <= 64,
            "Particle grew to {} bytes",
            std::mem::size_of::<Particle>()
        );
    }

    /// The pre-drag step velocity against the updated position.
    #[test]
    fn kill_outbound_dies_at_the_centre_crossing() {
        let origin = Vec3::new(1.0, 2.0, 3.0);
        // Inward at 2 yd/s, 0.5 yd out: crosses at t = 0.25 s.
        let mut p = particle(origin + Vec3::X * 0.5, -Vec3::X * 2.0);
        let kill = env(Some(origin), Vec3::ZERO);
        assert!(integrate_particle(&mut p, &kill), "0.3 yd out, inbound");
        assert!(integrate_particle(&mut p, &kill), "0.1 yd out, inbound");
        assert!(
            !integrate_particle(&mut p, &kill),
            "crossed to −0.1 yd: motion now points away — dead"
        );
        // Same trajectory, no kill origin: sails straight through.
        let free_env = env(None, Vec3::ZERO);
        let mut free = particle(origin + Vec3::X * 0.5, -Vec3::X * 2.0);
        for _ in 0..5 {
            assert!(integrate_particle(&mut free, &free_env));
        }
        // An outbound particle dies on its first step; no authored emitter does this.
        let mut out = particle(origin + Vec3::X * 0.5, Vec3::X);
        assert!(!integrate_particle(&mut out, &kill));
    }

    /// Batches keep every slice once and in order, and group small ones up to the target.
    #[test]
    fn batches_group_small_slices_in_order() {
        let lens = [3usize, 4, 200, 1, 1, 128, 5];
        let batches: Vec<&[usize]> = batches_by_len(&lens, 128, |l| *l).collect();
        assert_eq!(batches, [&lens[..3], &lens[3..6], &lens[6..]]);
        assert_eq!(batches_by_len(&[0usize; 0], 128, |l| *l).count(), 0);
    }

    /// Particles 0 to 5, of which 1, 4 and 5 die: the last moves up, is judged in its new place, and
    /// a geometry emitter's tumbles move with them.
    #[test]
    fn a_dead_particles_place_goes_to_the_last() {
        let pool = || -> Vec<Particle> {
            (0..6)
                .map(|i| {
                    let mut p = particle(Vec3::X * i as f32, Vec3::ZERO);
                    p.phase = i;
                    p.age = if [1, 4, 5].contains(&i) { 10.0 } else { 0.0 };
                    p
                })
                .collect()
        };
        let step = StepEnv::new(0.05, 0.0, 0.0, true, None, Vec3::ZERO, 1.0, 0.0);
        let phases = |p: &[Particle]| p.iter().map(|p| p.phase).collect::<Vec<_>>();
        let mut quads = pool();
        super::integrate_pool(&mut quads, &step);
        assert_eq!(phases(&quads), [0, 3, 2]);
        assert!(quads.iter().all(|p| p.age == 0.05), "each stepped once");

        let mut models = pool();
        let mut tumble: Vec<ModelTumble> = (0..6)
            .map(|i| ModelTumble {
                quat: Quat::IDENTITY,
                angvel: Vec3::X * i as f32,
            })
            .collect();
        super::integrate_pool_with_tumble(&mut models, &mut tumble, &step);
        assert_eq!(phases(&models), [0, 3, 2]);
        let spins: Vec<f32> = tumble.iter().map(|t| t.angvel.x).collect();
        assert_eq!(spins, [0.0, 3.0, 2.0]);
    }

    /// Splitting a giant emitter's particle range produces contiguous slices bounded by the chunk.
    #[test]
    fn gpu_and_cpu_slices_cover_large_pool_contiguously() {
        use super::{
            push_cpu_slices, push_gpu_slices, CamBasis, DrawFrame, CPU_EXPAND_CHUNK, GPU_PACK_CHUNK,
        };
        let entity = bevy::prelude::Entity::PLACEHOLDER;
        let mut gpu = Vec::new();
        push_gpu_slices(&mut gpu, entity, None, 3, 100, 1000);
        assert!(gpu.len() > 1);
        let mut cursor = 0usize;
        for s in &gpu {
            assert!(s.len > 0 && s.len <= GPU_PACK_CHUNK);
            assert_eq!(s.src_start, cursor);
            assert_eq!(s.dst_offset, 100 + cursor);
            assert_eq!(s.pool_idx, 3);
            cursor += s.len;
        }
        assert_eq!(cursor, 1000);

        let mut cpu = Vec::new();
        let frame = DrawFrame {
            anchored: true,
            ride: crate::ride_frame::StoredFrame::default(),
            alpha: 1.0,
            size_scale: 1.0,
        };
        let cam = CamBasis {
            right: Vec3::X,
            up: Vec3::Y,
        };
        push_cpu_slices(
            &mut cpu,
            entity,
            Some(1),
            frame,
            Transform::IDENTITY,
            cam,
            false,
            None,
            500,
        );
        assert!(cpu.len() > 1);
        let mut cursor = 0usize;
        for s in &cpu {
            assert!(s.len > 0 && s.len <= CPU_EXPAND_CHUNK);
            assert_eq!(s.src_start, cursor);
            assert_eq!(s.child_idx, Some(1));
            cursor += s.len;
        }
        assert_eq!(cursor, 500);
    }

    /// Flag `0x10` sets the ride-vs-trail baseline; `0x4000` adds the response.
    #[test]
    fn follow_fraction_is_the_authored_response_and_nothing_else() {
        let plain = crate::particles::tests::plain_def(); // no flags
        assert_eq!(
            follow_fraction(&plain, 30.0),
            0.0,
            "no 0x4000: no per-frame term at any speed — ride-vs-trail is the storage space, not \
             a correction"
        );
        let riding = benilla_formats::ParticleEmitterDef {
            flags: 0x0011, // the carried torch, Club_1H_Torch_A_01.m2
            ..crate::particles::tests::plain_def()
        };
        assert_eq!(
            follow_fraction(&riding, 30.0),
            0.0,
            "file 0x10 alone adds NO term: model mode's draw already re-applies the live emitter \
             matrix, which is the whole 100% ride"
        );
        // ArcaneShot's authored pair: 0.1 at 2.5 yd/s, 0.9 at 16.667.
        let following = benilla_formats::ParticleEmitterDef {
            flags: 0x4000,
            follow_speed1: 2.5,
            follow_scale1: 0.1,
            follow_speed2: 16.667,
            follow_scale2: 0.9,
            ..crate::particles::tests::plain_def()
        };
        assert!((follow_fraction(&following, 2.5) - 0.1).abs() < 1e-3);
        assert_eq!(
            follow_fraction(&following, 40.0),
            1.0,
            "clamped: on a fast missile the head glow rides its emitter exactly"
        );
        // Equal authored speeds: the reference zeroes both, so nothing is added.
        let degenerate = benilla_formats::ParticleEmitterDef {
            flags: 0x4000,
            follow_speed1: 4.0,
            follow_speed2: 4.0,
            ..crate::particles::tests::plain_def()
        };
        assert_eq!(follow_fraction(&degenerate, 30.0), 0.0);
    }

    /// The world-mode draw never folds `rt+0x1fc` back.
    #[test]
    fn a_world_mode_particle_ignores_everything_its_host_does_after_birth() {
        use crate::particles::quads::{particle_center, DrawFrame};
        let born_at = Vec3::new(12.0, 3.0, -40.0);
        let p = particle(born_at, Vec3::ZERO);
        let frame = DrawFrame {
            anchored: true, // 0x10 clear: the world store
            alpha: 1.0,
            ride: crate::ride_frame::StoredFrame::default(), // on the ground: no fold
            size_scale: 1.0,
        };
        // Every host pose we can think of, including ones no bone reaches.
        for placement in [
            Transform::IDENTITY,
            Transform::from_translation(Vec3::new(500.0, -20.0, 900.0)),
            Transform::from_rotation(Quat::from_rotation_y(std::f32::consts::PI)),
            Transform::from_rotation(Quat::from_euler(bevy::math::EulerRot::YXZ, 1.2, -0.7, 2.9))
                .with_translation(Vec3::new(-7.0, 44.0, 3.0))
                .with_scale(Vec3::splat(3.5)),
        ] {
            assert_eq!(
                particle_center(&frame, &placement, &p),
                born_at,
                "a world-mode particle moved when its host did"
            );
        }
    }

    /// The store is the deck's frame, drawn through the deck's live pose (`A · T · S`).
    #[test]
    fn a_world_mode_particle_rides_the_transport_under_it() {
        use crate::particles::quads::{particle_center, DrawFrame};
        use bevy::math::Affine3A;
        let mut ride = crate::ride_frame::StoredFrame::default();
        let deck = bevy::prelude::Entity::from_raw_u32(7).expect("a valid test entity id");
        let lift_low = Affine3A::from_translation(Vec3::new(-1280.0, 60.0, 185.0));
        // Board at the bottom of the shaft, then ride 30 yd up.
        let fold = ride
            .retarget(Some((deck, lift_low)))
            .expect("boarding folds");
        let born_at = Vec3::new(-1279.0, 61.5, 186.0);
        let p = particle(fold.transform_point3(born_at), Vec3::ZERO);
        let placement = Transform::IDENTITY; // model mode's input; world mode must ignore it
        let mut frame = DrawFrame {
            anchored: true,
            alpha: 1.0,
            ride,
            size_scale: 1.0,
        };
        assert_eq!(
            particle_center(&frame, &placement, &p),
            born_at,
            "boarding moved a particle that was standing still"
        );
        let lift_high = Affine3A::from_translation(Vec3::new(-1280.0, 90.0, 185.0));
        assert!(
            ride.retarget(Some((deck, lift_high))).is_none(),
            "the deck MOVING must not re-express the store — only boarding and leaving do"
        );
        frame.ride = ride;
        assert_eq!(
            particle_center(&frame, &placement, &p),
            born_at + Vec3::new(0.0, 30.0, 0.0),
            "the particle did not ride the lift up"
        );
    }

    #[test]
    fn a_model_mode_particle_rides_its_host_rigidly() {
        use crate::particles::quads::{particle_center, DrawFrame};
        let p = particle(Vec3::new(1.0, 0.0, 0.0), Vec3::ZERO); // WoW axes, 1 yd out on +X
        let frame = DrawFrame {
            anchored: false, // 0x10 set: the emitter-local store
            alpha: 1.0,
            ride: crate::ride_frame::StoredFrame::default(),
            size_scale: 1.0,
        };
        let moved = Transform::from_translation(Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(
            particle_center(&frame, &moved, &p) - particle_center(&frame, &Transform::IDENTITY, &p),
            Vec3::new(10.0, 0.0, 0.0),
            "model mode follows its host's translation in full"
        );
        let turned = Transform::from_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        assert!(
            particle_center(&frame, &turned, &p).distance(particle_center(
                &frame,
                &Transform::IDENTITY,
                &p
            )) > 1.0,
            "model mode follows its host's ROTATION too — the one thing world mode must not do"
        );
    }

    /// The fresh bit (particle+0xd) skips the first integrate's add.
    #[test]
    fn follow_delta_skips_only_the_first_integrate() {
        let following = env(None, Vec3::X * 0.5);
        let mut p = particle(Vec3::ZERO, Vec3::ZERO);
        p.fresh = true;
        assert!(integrate_particle(&mut p, &following));
        assert_eq!(
            p.pos,
            Vec3::ZERO,
            "first integrate: fresh bit eaten, no add"
        );
        assert!(integrate_particle(&mut p, &following));
        assert_eq!(
            p.pos,
            Vec3::X * 0.5,
            "second integrate: the shared delta applies"
        );
    }

    /// Held `oneFrameΔ·((1/30)/accum)·scale` past 1/30 s, zero with nothing live.
    #[test]
    fn inherit_trigger_fires_at_thirty_hertz_with_the_exact_factor() {
        let (mut accum, mut held) = (0.0, Vec3::ZERO);
        let delta = Vec3::X * 0.1; // one frame's emitter motion
        inherit_trigger(&mut accum, &mut held, 0.02, delta, true, 6.0);
        assert_eq!(
            held,
            Vec3::ZERO,
            "0.02 s accumulated: below the 1/30 window"
        );
        inherit_trigger(&mut accum, &mut held, 0.02, delta, true, 6.0);
        // accum 0.04 > 1/30: held = 0.1·((1/30)/0.04)·6 = 0.5 on x.
        assert!((held.x - 0.5).abs() < 1e-4, "the (1/30)/accum·scale factor");
        assert_eq!(accum, 0.0, "trigger resets the accumulator");
        // Between triggers the held value stands even as the emitter stops moving.
        inherit_trigger(&mut accum, &mut held, 0.02, Vec3::ZERO, true, 6.0);
        assert!((held.x - 0.5).abs() < 1e-4, "held between triggers");
        // A trigger with nothing live zeroes it (the rt+0x64 gate).
        inherit_trigger(&mut accum, &mut held, 0.04, delta, false, 6.0);
        assert_eq!(held, Vec3::ZERO);
    }

    /// One `rate·dt` per live parent particle, born at it with its velocity (0x40).
    #[test]
    fn child_drive_scales_with_the_parent_pool() {
        let mut child = ChildEmitter::bare(benilla_formats::ParticleEmitterDef {
            flags: 0x40, // inherit the parent particle's velocity
            ..crate::particles::tests::plain_def()
        });
        child.def.timing = benilla_formats::EmitTiming::constant(100.0);
        // Point emitter, zero speed: births land on the parent with only the inherited velocity.
        let c_now = benilla_formats::ParamsNow {
            emission_speed: 0.0,
            area_length: 0.0,
            area_width: 0.0,
            ..crate::particles::emit::tests::now()
        };
        // Two live parents, far apart, distinct velocities.
        let parents = [
            particle(Vec3::X * 10.0, Vec3::Y * 3.0),
            particle(Vec3::X * -10.0, Vec3::Y * -3.0),
        ];
        // 100/s × 0.1 s × 2 calls = 20 births per frame.
        super::drive_child(
            &mut child,
            &c_now,
            &parents,
            100.0,
            true,
            1.0,
            0.1,
            true,
            &Transform::IDENTITY,
        );
        assert_eq!(child.particles.len(), 20, "one rate·dt per live parent");
        for p in &child.particles {
            let at_a = (p.pos - Vec3::X * 10.0).length() < 1e-3;
            let at_b = (p.pos + Vec3::X * 10.0).length() < 1e-3;
            assert!(at_a || at_b, "born at a parent particle");
            let v = if at_a { Vec3::Y * 3.0 } else { Vec3::Y * -3.0 };
            // speed 0 ⇒ the whole birth velocity is the inherited (1+S11·0)·parentVel.
            assert!(
                (p.vel - v).length() < 1e-3,
                "inherits its parent's velocity"
            );
        }
        // An empty parent pool drives nothing.
        let n = child.particles.len();
        super::drive_child(
            &mut child,
            &c_now,
            &[],
            100.0,
            true,
            1.0,
            0.1,
            true,
            &Transform::IDENTITY,
        );
        assert_eq!(child.particles.len(), n, "no parents, no births");
    }
    /// The particle step's split of one animate's dt (`0x97acb0`): one step up to 0.1 s; past it
    /// `n = min(floor(dt·10), floor(lifespan·10))`, `fistp(n − 0.5)` steps of 0.1 s (half to even,
    /// `0x97ad5f`-`0x97ad68`), then the rest of the uncapped count, the move shared by the steps
    /// plus one.
    #[test]
    fn a_long_animate_steps_its_particles_in_tenths_up_to_their_lifespan() {
        let near = |got: ParticleSteps, subs: u32, rest: f32| {
            assert_eq!(got.subs, subs, "{got:?}");
            assert!((got.rest - rest).abs() < 1e-4, "{got:?} rest {rest}");
            assert!(got.share == 1.0 / f64::from(subs + 1), "{got:?}");
        };
        // A frame's dt, and 0.1 s itself: one step of all of it.
        assert_eq!(
            particle_steps(1.0 / 60.0, 1.0),
            ParticleSteps {
                subs: 0,
                rest: 1.0 / 60.0,
                share: 1.0
            }
        );
        assert_eq!(particle_steps(0.1, 1.0).subs, 0);
        // 0.25 s: n = 2, two tenths and the 0.05 left.
        near(particle_steps(0.25, 1.0), 2, 0.05);
        // 0.45 s: n = 4, four tenths and 0.05.
        near(particle_steps(0.45, 1.0), 4, 0.05);
        // 0.35 s: n = 3 stores as 2 (2.5 to even): two tenths and 0.05, 0.1 s never stepped.
        near(particle_steps(0.35, 1.0), 2, 0.05);
        // 0.15 s: n = 1 stores as 0, the rest alone.
        near(particle_steps(0.15, 1.0), 0, 0.05);
        // Ten seconds away on a one-second cloud: capped at n = 10, its rest the uncapped count's.
        near(particle_steps(10.03, 1.0), 10, 0.03);
        // A lifespan under a tenth caps at none.
        near(particle_steps(2.07, 0.05), 0, 0.07);
        // At 12340's 53-bit precision (`0x406d86`) the products by 10 are exact: 1.4f is just under
        // 1.4, so its cap is 13 (not 14) and a long catch-up takes 12 steps (13 - 0.5 to even).
        near(particle_steps(3.0, 1.4), 12, 0.0);
        // 0.7f is just under 0.7: n0 = 6, so six tenths (6 - 0.5 to even) and almost 0.1 left.
        near(particle_steps(0.7, 1.0), 6, 0.1);
        // 0.9f: n0 = 8, eight tenths and the 0.1 left.
        near(particle_steps(0.9, 1.0), 8, 0.1);
    }

    /// The emitter's move over a long step's parts (`0x97ad83`-`0x97adb5`): its share, one over
    /// the count plus one, stays at 53 bits and each part of the move is rounded once to a float,
    /// so a third of 5, 7 and 10 lands a float lower than a float's third times them.
    #[test]
    fn a_long_steps_move_is_shared_at_53_bits() {
        let steps = particle_steps(0.25, 1.0);
        assert_eq!(steps.subs, 2);
        let got = steps.share_of(Vec3::new(5.0, 7.0, 10.0));
        assert_eq!(
            [got.x.to_bits(), got.y.to_bits(), got.z.to_bits()],
            [0x3fd5_5555, 0x4015_5555, 0x4055_5555],
            "{got:?}"
        );
        // One step only: the move whole.
        let one = particle_steps(1.0 / 60.0, 1.0).share_of(Vec3::new(5.0, 7.0, 10.0));
        assert_eq!(one, Vec3::new(5.0, 7.0, 10.0));
    }
}
