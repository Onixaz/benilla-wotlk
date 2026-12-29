//! The world-doodad distance fade, as the scene adds a doodad's model (`0x791cb0`): a doodad's fade
//! level is the first of the default fade sizes (`0xadf350`: 1, 4, 15, 100 yd) its world box's
//! largest side does not exceed (the placement's bounds update, `0x7bdb10`), else 4, and it fades
//! out over the level's fade range (`0xadf38c`) up to its fade distance, measured from the camera
//! to the box centre in three dimensions. `environmentDetail` scales levels 1 to 3 of the default
//! fade distances (`0xadf364`: 30, 100, 200, 750, 1250 yd) through the scene's fade scale
//! (`0x78f570`). An alpha over 0.99 draws opaque and one at 0.01 or
//! below is culled. The alpha reaches the fragment's `diffuse.a`, where the alpha test erodes a
//! cutout edge-first; a fading doodad draws blended.

use benilla_assets::materials::WowModelMaterial;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

/// A doodad submesh's distance-fade inputs. `apply_model_visibility` writes the fade into its
/// `MeshTag` and draws `blend` while `0 < fade < 1`, `cutout` otherwise.
#[derive(Component, Clone)]
pub struct DoodadFade {
    /// The largest side of the placed world box (yd), which picks the fade level ([`fade_level`]).
    pub(crate) size: f32,
    /// The model-local bounding-box centre the fade measures to, not the origin.
    pub(crate) local_center: Vec3,
    /// The placement's world bounding sphere `(centre, radius)`, which the exterior window tests
    /// once for all its parts (the sphere cull, `0x791120`); `None` on a part that moves, which
    /// takes its own box.
    pub(crate) sphere: Option<(Vec3, f32)>,
    /// Def flag `0x800` (`0x791d65`/`0x791d6a`) skips the feather at alpha 1.0 (`0x791d5a`): the
    /// class of the cull that visits it cuts it (`0x7999bc`), through its [`DoodadAnimHost`].
    ///
    /// [`DoodadAnimHost`]: crate::doodad_anim::DoodadAnimHost
    pub(crate) no_fade: bool,
    /// The steady material, in the submesh's authored blend mode.
    pub(crate) cutout: Handle<WowModelMaterial>,
    /// Its `AlphaMode::Blend` twin, drawn only while feathering.
    pub(crate) blend: Handle<WowModelMaterial>,
    /// The base material blends above AlphaKey (`0x821f32`-`0x821f4c`), so the batch is
    /// transparent on `0x821a20` at every alpha.
    pub(crate) always_transparent: bool,
}

/// The default fade sizes' four bounds (`0xadf350`); a larger doodad is level 4.
const FADE_SIZE: [f32; 4] = [1.0, 4.0, 15.0, 100.0];

/// The default fade distances (`0xadf364`), the far end of each level's fade.
const FADE_DIST: [f32; 5] = [30.0, 100.0, 200.0, 750.0, 1250.0];

/// The default fade ranges (`0xadf38c`), each level's fade width.
const FADE_RANGE: [f32; 5] = [5.0, 10.0, 15.0, 20.0, 50.0];

/// `environmentDetail`'s clamp in its change callback (`0x78dc60`).
pub const ENVIRONMENT_DETAIL_RANGE: std::ops::RangeInclusive<f32> = 0.5..=1.5;

/// The live `environmentDetail` as f32 bits, a process global like the texture policy because the
/// law runs in the entity path, the retained pass and the particle gate alike.
static FADE_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

/// Bumped on each [`set_fade_scale`] that moves the scale, so a cached band can tell it is stale.
static FADE_GENERATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The scene's fade scale: take an `environmentDetail` write, clamped as the callback does.
pub fn set_fade_scale(scale: f32) {
    use std::sync::atomic::Ordering;
    let scale = scale.clamp(
        *ENVIRONMENT_DETAIL_RANGE.start(),
        *ENVIRONMENT_DETAIL_RANGE.end(),
    );
    if FADE_SCALE.swap(scale.to_bits(), Ordering::Relaxed) != scale.to_bits() {
        FADE_GENERATION.fetch_add(1, Ordering::Relaxed);
    }
}

/// The live fade-distance scale, 1.0 until `environmentDetail` moves it.
pub fn fade_scale() -> f32 {
    f32::from_bits(FADE_SCALE.load(std::sync::atomic::Ordering::Relaxed))
}

/// How many times the scale has moved; a band cached at another generation is stale.
pub fn fade_generation() -> u32 {
    FADE_GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

/// The fade level of a doodad whose world box's largest side is `size` yd (`0x7bdb10`).
pub fn fade_level(size: f32) -> usize {
    FADE_SIZE
        .iter()
        .position(|&bound| size <= bound)
        .unwrap_or(FADE_SIZE.len())
}

/// The class a cull at `distance` yd gives its doodads (`0x78fb60`): how many of the first four fade
/// distances it has reached. The cull passes over a doodad whose [`fade_level`] is below it.
pub fn cull_level(distance: f32) -> usize {
    if distance < 0.0 {
        return 0;
    }
    let squared = distance * distance;
    (0..FADE_SIZE.len())
        .find(|&level| {
            let far = level_distance(level, fade_scale());
            far * far > squared
        })
        .unwrap_or(FADE_SIZE.len())
}

/// The far end of `level`'s fade at `scale`, which moves levels 1 to 3 (`0x78f570`).
fn level_distance(level: usize, scale: f32) -> f32 {
    if (1..=3).contains(&level) {
        FADE_DIST[level] * scale
    } else {
        FADE_DIST[level]
    }
}

/// The `(near, far)` distances between which a doodad of `size` feathers at `scale`, or `None`
/// for a placement with no fade (WMO group geometry, an infinite size).
pub fn fade_band_at(size: f32, scale: f32) -> Option<(f32, f32)> {
    if !size.is_finite() {
        return None;
    }
    let level = fade_level(size);
    let far = level_distance(level, scale);
    Some((far - FADE_RANGE[level], far))
}

/// [`fade_band_at`] at the live scale.
pub fn fade_band(size: f32) -> Option<(f32, f32)> {
    fade_band_at(size, fade_scale())
}

/// The distance-fade alpha of a doodad of `size` whose box centre is `dist` yd from the camera, at
/// `scale`. `0.0` means cull.
pub fn doodad_fade_alpha_at(size: f32, dist: f32, scale: f32) -> f32 {
    let Some((near, far)) = fade_band_at(size, scale) else {
        return 1.0;
    };
    if dist > far {
        return 0.0; // `0x791daf` -> `0x791e8b`, past the fade level's far edge
    }
    if dist <= near {
        return 1.0; // `0x791dc0` -> `0x791e09`, inside the fade level's near edge
    }
    // `0x791de9`-`0x791df7`; the SSE flag `0xcf08f8` picks sqrtss (`0x791dc9` -> `0x791dcb`) or fsqrt (`0x791de7`).
    let alpha = 1.0 - (dist - near) / (far - near);
    if alpha > 0.99 {
        1.0 // `0x791e07` not taken -> `0x791e09`, the opaque clamp
    } else if alpha <= 0.01 {
        0.0 // `0x791e1f` -> `0x791e98` and `0x791e28` -> `0x791e9c`, the culled floor
    } else {
        alpha
    }
}

/// [`doodad_fade_alpha_at`] at the live scale.
pub fn doodad_fade_alpha(size: f32, dist: f32) -> f32 {
    doodad_fade_alpha_at(size, dist, fade_scale())
}

/// The largest side of a model box `(min, max)` placed by `transform`: the rotated box's world
/// extents, as the doodad placement's box is the placed model box.
pub fn placed_box_size(min: Vec3, max: Vec3, transform: &Transform) -> f32 {
    let half = (max - min) * 0.5 * transform.scale;
    let rot = Mat3::from_quat(transform.rotation);
    let world_half = Vec3::new(
        rot.row(0).abs().dot(half),
        rot.row(1).abs().dot(half),
        rot.row(2).abs().dot(half),
    );
    (world_half * 2.0).max_element()
}

/// A render-alpha ramp on one part's `MeshTag`, drawn on the blend twin while `α < 1`
/// ([`apply_render_fade`]). The appear ramp is 12340's object alpha fade (`0x744a50`, `0x743e10`),
/// linear over 1000 ms (`0x3e8`); the teardown is the model fadeout pump on the model an object
/// left behind ([`DespawnFade`]), smoothstep over 2000 ms (`0x7d0`). The interior classifier keeps
/// the light law through either.
#[derive(Component, Clone)]
pub struct RenderFade {
    /// `Time::elapsed_secs` the ramp runs from: its arming, or an appear ramp's arrival.
    pub started: f32,
    /// Seconds: [`APPEAR_FADE_SECS`] (1.0 s) for appear (`0x744a6b`), [`TEARDOWN_FADE_SECS`]
    /// (2.0 s) for the fadeout pump.
    pub duration: f32,
    /// Appear `0 → 1`; teardown `live α → 0`, `from` being the pump's `startAlpha`.
    pub from: f32,
    pub to: f32,
    /// Which of the reference's two ramps this is.
    pub curve: FadeCurve,
}

/// The reference's two render-alpha ramps, two functions and not one curve: the object's linear
/// alpha ramp (`0x743e10`) and the fadeout scheduler's teardown (`smoothstep(1 − t)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FadeCurve {
    #[default]
    Linear,
    Smoothstep,
}

impl RenderFade {
    /// This fade's alpha at `now`, the ramp the writers compose into the part's render alpha.
    pub fn alpha_now(&self, now: f32) -> f32 {
        let t = if self.duration > 0.0 {
            (now - self.started) / self.duration
        } else {
            1.0
        };
        self.alpha_at(t)
    }

    /// This fade's alpha at fractional age `t`, by its own curve.
    pub fn alpha_at(&self, t: f32) -> f32 {
        match self.curve {
            FadeCurve::Linear => fade_alpha(self.from, self.to, t),
            FadeCurve::Smoothstep => teardown_fade_alpha(self.from, t),
        }
    }
}

/// The appear fade's length (`0x744a67`-`0x744a6b`, `and eax, 0x3e8`), 1000 ms on the object's
/// linear alpha ramp (`0x743e10`).
pub const APPEAR_FADE_SECS: f32 = 1.0;

/// The fadeout pump's teardown length (2000 ms, `age > 0x7d0`), kept apart from
/// [`APPEAR_FADE_SECS`].
pub const TEARDOWN_FADE_SECS: f32 = 2.0;

impl RenderFade {
    /// A spawn appear-fade armed at `now`: linear `0 → 1` over [`APPEAR_FADE_SECS`] (`0x744a50`).
    pub fn appear(now: f32) -> Self {
        Self {
            started: now,
            duration: APPEAR_FADE_SECS,
            from: 0.0,
            to: 1.0,
            curve: FadeCurve::Linear,
        }
    }
}

/// The object alpha ramp (`0x743e10`), `lerp(from, to, clamp(t, 0, 1))` at fractional age `t`.
pub fn fade_alpha(from: f32, to: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    from + (to - from) * t
}

/// The teardown ramp, the model fadeout pump: `α = (3 − 2t) · t²` with
/// `t = clamp((1 − t_frac) · startAlpha, 0, 1)`, `t_frac` being `age_ms · 0.0005`. `start_alpha`,
/// the live alpha at the hand-off (`obj+0xf4`), scales the ramp, not the output.
pub fn teardown_fade_alpha(start_alpha: f32, t_frac: f32) -> f32 {
    let t = ((1.0 - t_frac) * start_alpha).clamp(0.0, 1.0);
    (3.0 - 2.0 * t) * t * t
}

/// The scheduler's skip gate: a model handed over below this alpha is unlinked at once, not faded.
pub const TEARDOWN_MIN_ALPHA: f32 = 0.01;

/// A model instance's render alpha, the reference's model `+0x19c` (`argAlpha · +0x180`, where
/// `+0x180` is `obj+0x100 · obj+0xf4` for a game object and the distance fade for a doodad), for
/// the consumers that cannot read a `MeshTag`: particles and ribbons. Missing reads `1.0`.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(storage = "SparseSet")]
pub struct ModelAlpha(pub f32);

/// Set on a model once it has completed an animate pass at full opacity: `0x828f6d` compares its
/// alpha `+0x198` with 1.0, and `0x828f7b` then stores 1 at `model+0x90`. The emitter animate's
/// `0x82d3ec` reads that byte to hold every track sample while the enable byte is zero
/// (`0x82d3e3`-`0x82d3f3`).
#[derive(Component, Clone, Copy, Debug, Default)]
#[component(storage = "SparseSet")]
pub struct ModelAnimatedFullAlpha;

/// A fade the game declares on an instance root (an aura's ramp, stealth, a ghost form); the engine
/// folds it into the composed alpha and owns the write. Absent reads `1.0`.
#[derive(Component, Clone, Copy, Debug)]
pub struct ModelFade(pub f32);

/// The model this one is attached to, the reference's `[model+0x1cc]` (set by the child attach). A
/// spawn site names only its immediate parent. Every insert, a reattach included, stamps the
/// model's [`AttachSeq`].
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[require(AttachSeq)]
#[component(on_insert = stamp_attach)]
pub struct ParentModel(pub Entity);

/// When a model was last attached, counted over the process: higher is later. 12340 head-links the
/// child into its parent's list at each attach (`0x8316d9`-`0x8316ea`), so the list holds the last
/// attached first, and the model update walks it in that order (`0x828f30`-`0x828f68`).
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[component(storage = "SparseSet")]
pub struct AttachSeq(pub u64);

static ATTACHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Stamps an attach with the next [`AttachSeq`] (the required one is in place by the hook).
fn stamp_attach(
    mut world: bevy::ecs::world::DeferredWorld,
    bevy::ecs::lifecycle::HookContext { entity, .. }: bevy::ecs::lifecycle::HookContext,
) {
    let seq = ATTACHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(mut stamp) = world.get_mut::<AttachSeq>(entity) {
        stamp.0 = seq;
    }
}

/// A model whose particles and ribbons keep its own alpha and take none of its parent's: its
/// [`ParentModel`] walk stops here (model flag `0x100000`, read at `0x82e2a9`).
#[derive(Component, Clone, Copy, Debug, Default)]
#[component(storage = "SparseSet")]
pub struct OwnAlpha;

/// On the root of an attached model with the global flag `0x4`, which draws with its own alpha, tint
/// and highlight and takes none of its parent's (read at `0x82e1d0` and `0x82f183`). The
/// highlight's walk and the glue ghost's tint stop here; the alpha's [`ParentModel`] walk does not
/// yet.
#[derive(Component, Clone, Copy, Debug, Default)]
#[component(storage = "SparseSet")]
pub struct OwnLook;

/// The bound on a [`ParentModel`] walk, a cycle backstop: real chains are 1 to 3 links.
pub const MAX_MODEL_CHAIN: usize = 8;

/// A model instance's composed render alpha, the reference's recursion:
/// `child+0x19c = parent+0x19c × child+0x180` up the [`ParentModel`] chain, so an effect passes its
/// own instance root. A link with no published [`ModelAlpha`] (a booth bake) reads its
/// [`ModelFade`]; the published one wins.
#[derive(bevy::ecs::system::SystemParam)]
#[allow(clippy::type_complexity)] // one query, the four facets of a chain link
pub struct ModelAlphas<'w, 's> {
    chain: Query<
        'w,
        's,
        (
            Option<&'static ModelAlpha>,
            Option<&'static ModelFade>,
            Option<&'static ParentModel>,
            Has<OwnAlpha>,
        ),
    >,
}

impl ModelAlphas<'_, '_> {
    /// `instance`'s own factor and the parent it is composed onto, or `None` once it is despawned.
    fn link(&self, instance: Entity) -> Option<(f32, Option<Entity>)> {
        let (published, declared, parent, own) = self.chain.get(instance).ok()?;
        let factor = published.map(|a| a.0).or(declared.map(|d| d.0));
        Some((
            factor.unwrap_or(1.0),
            parent.filter(|_| !own).map(|parent| parent.0),
        ))
    }

    /// `instance`'s composed alpha; a despawned link (its effects freed with it) ends the walk.
    pub fn get(&self, instance: Entity) -> f32 {
        let mut alpha = 1.0;
        let mut at = instance;
        for _ in 0..MAX_MODEL_CHAIN {
            let Ok((published, declared, parent, own)) = self.chain.get(at) else {
                break;
            };
            // Published wins: it already folds the declared fade in.
            if let Some(a) = published.map(|a| a.0).or(declared.map(|d| d.0)) {
                alpha *= a;
            }
            match parent.filter(|_| !own) {
                Some(p) => at = p.0,
                None => break,
            }
        }
        alpha
    }
}

/// The composed alpha an emitter takes from its model, which outlives the model. An ended effect
/// (`0x6f87c0`) keeps its model and its parent link until its last particle is gone
/// (`0x6fa54e`), so its particles go on with the parent's alpha of the moment times the model's own
/// (`0x82f25c`-`0x82f279`). Here the model despawns as the effect ends, so its last factor and its
/// parent are kept. With the parent gone too, keeping the last alpha is Benilla's own choice.
#[derive(Clone, Copy)]
pub(crate) struct KeptAlpha {
    own: f32,
    parent: Option<Entity>,
    last: f32,
}

impl Default for KeptAlpha {
    fn default() -> Self {
        Self {
            own: 1.0,
            parent: None,
            last: 1.0,
        }
    }
}

impl KeptAlpha {
    /// This frame's alpha of `model`, alive or not.
    pub(crate) fn read(&mut self, alphas: &ModelAlphas, model: Entity) -> f32 {
        let alive = alphas.link(model);
        if let Some((own, parent)) = alive {
            (self.own, self.parent) = (own, parent);
        }
        match self.parent {
            Some(parent) if alphas.chain.contains(parent) => {
                self.last = self.own * alphas.get(parent);
            }
            _ if alive.is_some() => self.last = self.own,
            _ => {}
        }
        self.last
    }
}

/// One streamed model's render alpha: the product of the appear ramp (0 while pending, hiding its
/// effects too), the teardown, the self zoom feather and the declared fade, as the reference
/// multiplies the transition alpha into `+0x180`; its aura recompute drives the appear fade's own
/// start (`obj+0xf4` → `+0x180` → `+0x19c`), and the emitter alpha reads model `+0x198`, clamped
/// into `emitter+0x130` (`0x830c05`, `0x830c29`).
pub fn model_render_alpha(
    now: f32,
    appear: Option<UnitAppearFade>,
    despawn_started: Option<f32>,
    self_fade: f32,
    declared: f32,
) -> f32 {
    let appear = match appear {
        None => 1.0,
        Some(UnitAppearFade::Pending { .. }) => 0.0,
        Some(UnitAppearFade::Live { started }) => {
            fade_alpha(0.0, 1.0, (now - started) / APPEAR_FADE_SECS)
        }
    };
    // The mesh channel's teardown smoothstep, so effects thin out with their geometry.
    let despawn = despawn_started.map_or(1.0, |started| {
        teardown_fade_alpha(1.0, (now - started) / TEARDOWN_FADE_SECS)
    });
    (appear * despawn * self_fade * declared).clamp(0.0, 1.0)
}

/// A streamed unit's render alpha computed from its root, for a consumer that runs before
/// [`publish_model_alpha`] (in `Update`, or on a unit's first frame). Ask the root: a pending
/// unit's parts carry no [`RenderFade`], so a walk over them reads it as opaque.
#[derive(bevy::ecs::system::SystemParam)]
#[allow(clippy::type_complexity)] // one query, the four facets of a unit's presentation
pub struct UnitRenderAlpha<'w, 's> {
    time: Res<'w, Time>,
    viewer: Res<'w, crate::view::Viewer>,
    units: Query<
        'w,
        's,
        (
            Option<&'static UnitAppearFade>,
            Option<&'static DespawnFade>,
            Option<&'static ModelFade>,
            Has<crate::world_unit::ViewerUnit>,
        ),
    >,
}

impl UnitRenderAlpha<'_, '_> {
    /// `unit`'s render alpha, zoom feather included; `1.0` for an entity it cannot read.
    pub fn get(&self, unit: Entity) -> f32 {
        let Ok((appear, despawn, declared, is_self)) = self.units.get(unit) else {
            return 1.0;
        };
        model_render_alpha(
            self.time.elapsed_secs(),
            appear.copied(),
            despawn.and_then(DespawnFade::armed),
            if is_self { self.viewer.self_fade } else { 1.0 },
            declared.map_or(1.0, |d| d.0),
        )
    }
}

#[cfg(test)]
mod unit_render_alpha_tests {
    use super::*;
    use bevy::ecs::system::SystemState;

    fn unit_at(now: f32, build: impl FnOnce(&mut bevy::ecs::world::EntityWorldMut)) -> f32 {
        let mut world = World::new();
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs_f32(now));
        world.insert_resource(time);
        world.insert_resource(crate::view::Viewer::default());
        let mut unit = world.spawn_empty();
        build(&mut unit);
        let unit = unit.id();
        let mut state = SystemState::<UnitRenderAlpha>::new(&mut world);
        let alpha = state.get(&world).get(unit);
        alpha
    }

    #[test]
    fn a_pending_unit_is_zero_and_a_settled_one_is_opaque() {
        assert_eq!(
            unit_at(10.0, |u| {
                u.insert(UnitAppearFade::Pending {
                    since: 9.0,
                    arrived: 9.0,
                });
            }),
            0.0,
            "pending: not shown yet, so nothing that rides this number may show either"
        );
        assert_eq!(
            unit_at(10.5, |u| {
                u.insert(UnitAppearFade::Live { started: 10.0 });
            }),
            fade_alpha(0.0, 1.0, 0.5),
            "live: the same linear ramp the body's parts run (0.5 at 500 ms)"
        );
        assert_eq!(
            unit_at(10.0, |_| {}),
            1.0,
            "nothing in flight: opaque, and no arithmetic paid for it"
        );
    }

    #[test]
    fn an_unarmed_despawn_stamp_is_not_a_fade() {
        assert_eq!(DespawnFade::default().armed(), None);
        assert_eq!(DespawnFade { started: 4.0 }.armed(), Some(4.0));
        assert_eq!(
            unit_at(10.0, |u| {
                u.insert(DespawnFade::default());
            }),
            1.0,
            "marked but not armed: still fully there"
        );
        assert_eq!(
            unit_at(11.0, |u| {
                u.insert(DespawnFade { started: 10.0 });
            }),
            teardown_fade_alpha(1.0, 0.5),
            "armed: the ramp down — the fadeout pump's smoothstep, not the appear cubic reversed"
        );
    }

    #[test]
    fn the_teardown_curve_is_not_the_appear_curve_reversed() {
        assert_eq!(teardown_fade_alpha(1.0, 0.0), 1.0, "opaque at the hand-off");
        assert_eq!(teardown_fade_alpha(1.0, 1.0), 0.0, "gone at the window end");
        // Mid-window: smoothstep(0.5) = 0.5, while the linear ramp also crosses 0.5 at t = 0.5
        // but differs at quarter-window (smoothstep(0.75) = 0.84375 vs linear 0.75).
        assert!((teardown_fade_alpha(1.0, 0.5) - 0.5).abs() < 1e-6);
        assert!((teardown_fade_alpha(1.0, 0.25) - 0.84375).abs() < 1e-6);
        assert!((fade_alpha(1.0, 0.0, 0.25) - 0.75).abs() < 1e-6);
        let mut prev = f32::INFINITY;
        for i in 0..=20 {
            let a = teardown_fade_alpha(1.0, i as f32 / 20.0);
            assert!(a <= prev + 1e-6, "monotone at t={i}");
            prev = a;
        }
        assert_eq!(
            teardown_fade_alpha(1.0, 2.0),
            0.0,
            "clamped past the window"
        );

        assert!(
            teardown_fade_alpha(0.25, 0.0) < 0.25,
            "smoothstep(0.25) < 0.25"
        );
        assert_eq!(
            teardown_fade_alpha(0.0, 0.0),
            0.0,
            "handed nothing, shows nothing"
        );
    }

    #[test]
    fn an_unreadable_owner_is_opaque() {
        let mut world = World::new();
        world.insert_resource(Time::<()>::default());
        world.insert_resource(crate::view::Viewer::default());
        let gone = world.spawn_empty().id();
        world.despawn(gone);
        let mut state = SystemState::<UnitRenderAlpha>::new(&mut world);
        assert_eq!(state.get(&world).get(gone), 1.0);
    }
}

/// Publish [`ModelAlpha`] on every streamed object in the sorted models' update: after the world
/// update's fade writers and the self feather, before the effect sims that read it
/// ([`crate::particles`], [`crate::ribbons`]). An object that never faded gets none.
#[allow(clippy::type_complexity)] // one query, five optional facets of the same entity
pub(crate) fn publish_model_alpha(
    time: Res<Time>,
    viewer: Res<crate::view::Viewer>,
    mut commands: Commands,
    mut units: Query<
        (
            Entity,
            Option<&UnitAppearFade>,
            Option<&DespawnFade>,
            Has<crate::world_unit::ViewerUnit>,
            Option<Ref<ModelFade>>,
            Option<&mut ModelAlpha>,
        ),
        With<crate::world_unit::WorldUnit>,
    >,
    // A declaration that went away is a change the `Ref` cannot see: those units are due.
    mut undeclared: RemovedComponents<ModelFade>,
    // So is the appear ramp's removal: the alpha must land on its final value.
    mut ramp_done: RemovedComponents<UnitAppearFade>,
) {
    let now = time.elapsed_secs();
    let mut undeclared: bevy::platform::collections::HashSet<Entity> = undeclared.read().collect();
    undeclared.extend(ramp_done.read());
    for (entity, appear, despawn, is_self, declared, current) in &mut units {
        // No ramp and not the self body: only a changed declaration can move the alpha.
        if appear.is_none()
            && despawn.is_none()
            && !is_self
            && current.is_some()
            && !declared.as_ref().is_some_and(|d| d.is_changed())
            && !undeclared.contains(&entity)
        {
            continue;
        }
        let declared = declared.as_deref();
        let alpha = model_render_alpha(
            now,
            appear.copied(),
            despawn.and_then(DespawnFade::armed),
            if is_self { viewer.self_fade } else { 1.0 },
            // Ticked in the world update (`tick_body_procs`), so fresh here. `self_fade` is the
            // bare zoom feather, so the self body does not take the aura twice.
            declared.map_or(1.0, |d| d.0),
        );
        // One `mal` line per change of a unit's published alpha: the frame clock beside the value.
        if benilla_assets::trace::enabled_for("mal")
            && current.as_ref().map_or(1.0, |c| c.0) != alpha
        {
            benilla_assets::trace::line("mal", &format!("{entity:?} {now:.3} {alpha:.4}"));
        }
        match current {
            Some(mut c) => {
                if c.0 != alpha {
                    c.0 = alpha;
                }
            }
            None if alpha >= 1.0 => {}
            None => {
                commands.entity(entity).insert(ModelAlpha(alpha));
            }
        }
    }
}

/// The camera-to-target span (yd) over which the player's own body fades.
pub const SELF_FADE_WINDOW: f32 = 1.8315;
/// The distance above the near clip at or below which the body hides: first person.
pub const SELF_FADE_HIDE: f32 = 0.00278;

/// Deviation: below this alpha the player's own body (and a vehicle fading with it) hides instead
/// of drawing. 12340 draws it down to its fade byte's last step (`0x606f90`, hidden only at byte 0,
/// `0x6e0840`), but every faded part is a full-screen blended layer: a camera wedged in a gunship
/// hull at α≈0.03 cost 33–35 ms a frame against 15 ms hidden, on an M1 at 4K with 4× MSAA. At 5%
/// the ghost is barely visible, so hiding it is a cheap trade, and it reaches only the last ~0.26 yd
/// of the fade window.
pub const SELF_FADE_FLOOR: f32 = 0.05;

/// [`SELF_FADE_FLOOR`] applied to a self or vehicle fade alpha.
pub fn floor_self_fade(alpha: f32) -> f32 {
    if alpha < SELF_FADE_FLOOR {
        0.0
    } else {
        alpha
    }
}

/// The player's own body alpha by camera distance: `(1 − cos(π·D/window)) / 2` for
/// `D = dist − near`, 0 at or below [`SELF_FADE_HIDE`]: the fade is measured from the near plane
/// ([`crate::view::NEAR_CLIP`]).
pub fn self_model_fade_alpha(dist: f32, near: f32, window: f32) -> f32 {
    let d = dist - near;
    if d <= SELF_FADE_HIDE {
        return 0.0;
    }
    if d >= window {
        return 1.0;
    }
    0.5 * (1.0 - (std::f32::consts::PI * d / window).cos())
}

/// Drive every live [`RenderFade`]: write its alpha into the `MeshTag`, draw the blend twin of the
/// part's live light law ([`crate::interior::InteriorLit`]) while `α < 1`, resolved every frame so
/// a part that classifies mid-ramp follows its room, and remove an appear fade once opaque.
#[allow(clippy::type_complexity)]
pub fn apply_render_fade(
    time: Res<Time>,
    mut commands: Commands,
    // The water-plane axis, composed into this writer's pick (`far_resolved`) so the ramp and the
    // classifier derive the same handle instead of re-swapping.
    far_twins: Res<crate::model_render::FarSideTwins>,
    mut q: Query<(
        Entity,
        &RenderFade,
        &mut MeshTag,
        &mut MeshMaterial3d<WowModelMaterial>,
        Option<&crate::doodad_anim::MatAnim>,
        Option<&FadeMaterials>,
        Option<&crate::interior::InteriorLit>,
        Has<crate::model_render::FarSideOfWater>,
    )>,
) {
    let now = time.elapsed_secs();
    for (entity, fade, mut tag, mut mat, anim, fm, lit, far_side) in &mut q {
        let t = if fade.duration > 0.0 {
            (now - fade.started) / fade.duration
        } else {
            1.0
        };
        // The batch's animated factor multiplies in (`A = instanceAlpha × colourAlpha × weight`),
        // or death-only geometry shows through the ramp.
        let ramp = fade.alpha_at(t);
        let alpha = ramp * anim.map_or(1.0, |a| a.current);
        // `with_alpha` keeps the ground shade and never writes the untagged, opaque `0`.
        let bits = crate::mesh_tag::with_alpha(tag.0, ramp * anim.map_or(1.0, |a| a.factor));
        if tag.0 != bits {
            tag.0 = bits;
        }
        // The cutout ignores `α`; a part without `FadeMaterials` still ramps, never hanging hidden.
        if let Some(fm) = fm {
            let want = crate::model_render::far_resolved(
                fm.material_for(lit, crate::model_render::is_partial_alpha(alpha)),
                far_side,
                &far_twins,
            );
            if mat.0 != *want {
                mat.0 = want.clone();
            }
        }
        // An opaque appear fade hands the material back to the interior classifier.
        if t >= 1.0 && fade.to >= 1.0 {
            commands.entity(entity).try_remove::<RenderFade>();
        }
    }
}

/// An appear fade waiting to arm, the entity hidden meanwhile. The reference arms it as the
/// object's create block is processed, so the ramp runs from the arrival; here it is held while a
/// loading cover is up, so it never plays behind one.
#[derive(Component, Clone)]
pub struct PendingAppearFade {
    /// `Time::elapsed_secs` when the part began waiting, the backstop timeout's origin.
    pub since: f32,
    /// `Time::elapsed_secs` at the object's arrival, the ramp's origin once the world is shown.
    pub arrived: f32,
}

/// Arm a pending fade after this long anyway, so a stuck load cannot leave an entity invisible.
const PENDING_TIMEOUT_SECS: f32 = 8.0;

/// The appear fade's clock on a streamed unit's root. The reference fades a unit and its attached
/// models as one, so a part that resolves later (a held item) joins this ramp; it is dropped when
/// the ramp ends, after which a new part spawns steady. Sparse: inserted and dropped once per
/// unit, it otherwise mints a twin of every unit's table that stands empty once the ramp ends.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(storage = "SparseSet")]
pub enum UnitAppearFade {
    /// Waiting for the world to be shown: since `since`, the backstop's origin, with the ramp
    /// running from `arrived`.
    Pending { since: f32, arrived: f32 },
    /// A joiner copies `started`, which reproduces the same curve.
    Live { started: f32 },
}

/// What a part spawning onto a unit does about the unit's appear fade.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JoinedFade {
    /// No unit fade in flight: spawn steady.
    Steady,
    /// Arm with the unit once the world is shown.
    Pending { since: f32, arrived: f32 },
    /// Join the running ramp at its current position.
    Live { started: f32 },
}

/// The join decision for a part spawning onto a unit whose root carries `unit`.
pub fn join_unit_appear_fade(unit: Option<UnitAppearFade>) -> JoinedFade {
    match unit {
        None => JoinedFade::Steady,
        Some(UnitAppearFade::Pending { since, arrived }) => JoinedFade::Pending { since, arrived },
        Some(UnitAppearFade::Live { started }) => JoinedFade::Live { started },
    }
}

/// Arm each [`PendingAppearFade`] once the loading screen stops covering the world, or after
/// [`PENDING_TIMEOUT_SECS`], and advance each root's [`UnitAppearFade`] on the same instant.
pub fn arm_appear_fade(
    time: Res<Time>,
    viewer: Res<crate::view::Viewer>,
    mut commands: Commands,
    q: Query<(
        Entity,
        &PendingAppearFade,
        Has<crate::billboard::BillboardCard>,
    )>,
    mut units: Query<&mut UnitAppearFade>,
    // When the cover last lifted; `None` while it is up.
    mut shown_at: Local<Option<f32>>,
) {
    let now = time.elapsed_secs();
    let shown = !viewer.world_covered;
    if shown {
        shown_at.get_or_insert(now);
    } else {
        *shown_at = None;
    }
    // The ramp runs from the unit's arrival, whatever its model and composite waited on: the create
    // block's appear handler stamps `obj+0xc0` (`0x744a50` -> `0x744030`) and `0x743e10` advances
    // it linearly over 1000 ms (`obj+0xc4`). Never from behind a cover: an arrival under the
    // loading screen starts when it lifts, and a backstop arm, which counts from the attach, starts
    // now.
    let origin = |arrived: f32| shown_at.map_or(now, |lifted| arrived.max(lifted));
    let mut armed = 0usize;
    // Counted apart: a world-root billboard card arms only through its own spawn.
    let mut armed_cards = 0usize;
    for (entity, pending, is_card) in &q {
        if shown || now - pending.since > PENDING_TIMEOUT_SECS {
            armed += 1;
            armed_cards += usize::from(is_card);
            // `try_*`, like every fade command here: the entities are wire-owned, and a net destroy
            // can land between this query and its commands.
            commands
                .entity(entity)
                .try_insert(RenderFade::appear(origin(pending.arrived)))
                .try_remove::<PendingAppearFade>();
        }
    }
    for mut unit_fade in &mut units {
        if let UnitAppearFade::Pending { since, arrived } = *unit_fade {
            if shown || now - since > PENDING_TIMEOUT_SECS {
                *unit_fade = UnitAppearFade::Live {
                    started: origin(arrived),
                };
            }
        }
    }
    // `WOW_INTERIOR_LOG=1`: the arming instant the `[interior]` lines are read against.
    static INTERIOR_LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if armed > 0 && *INTERIOR_LOG.get_or_init(|| std::env::var_os("WOW_INTERIOR_LOG").is_some()) {
        eprintln!(
            "[fade-arm] t {now:.2} armed {armed} parts ({armed_cards} billboard cards) \
             (world shown: {shown})"
        );
    }
}

/// Drop a [`UnitAppearFade::Live`] once its ramp has run, so a later part spawns steady.
pub(crate) fn retire_unit_appear_fade(
    time: Res<Time>,
    mut commands: Commands,
    q: Query<(Entity, &UnitAppearFade)>,
) {
    let now = time.elapsed_secs();
    for (entity, fade) in &q {
        if let UnitAppearFade::Live { started } = fade {
            if now - started >= APPEAR_FADE_SECS {
                // `try_remove`: the entity is wire-owned (`arm_appear_fade`).
                commands.entity(entity).try_remove::<UnitAppearFade>();
            }
        }
    }
}

/// A fadeable part's materials, which every fade resolves per frame ([`Self::material_for`]):
/// `cutout` steady, `blend` its `AlphaMode::Blend` twin.
#[derive(Component, Clone)]
pub struct FadeMaterials {
    pub cutout: Handle<WowModelMaterial>,
    pub blend: Handle<WowModelMaterial>,
    /// The interior bake variant's blend twin, keeping a bake-lit part's room light as it feathers.
    pub bake_blend: Option<Handle<WowModelMaterial>>,
    /// The depth-prime twin, the reference's `M2UseZFill` clone: while the alpha is in `(0, 1)` a
    /// z-writing, colour-masked child draws first, so the model blends as one layer. `None` where
    /// the material disables z-write or z-test, the reference's own gate.
    pub zfill: Option<Handle<WowModelMaterial>>,
    /// The batch's base material blends above AlphaKey (`0x821f32`-`0x821f4c`), so it draws the
    /// blend twin at every alpha.
    pub always_transparent: bool,
    /// The part's composed instance alpha this frame (the unit's aura ramp, the self feather or
    /// the vehicle fade the writers last set), which the visibility authority multiplies with the
    /// distance fade and the batch's colour alpha for the reference's product
    /// `A = model alpha × colourAlpha × weight` (`0x821ea3`-`0x821efd`). `1.0` when nothing faded.
    pub instance_alpha: f32,
}

/// The materials of a batch no fade writes, whose own alpha can be partial: a spell effect's or a
/// lit interior prop's, drawn through its blend twin while that alpha is under 0.99999
/// (`0x821f52`-`0x821f68`). The visibility authority picks; a part with [`FadeMaterials`] or
/// [`DoodadFade`] picks from those instead.
#[derive(Component, Clone)]
// Sparse: a handful of batches carry it, and a column would split their tables.
#[component(storage = "SparseSet")]
pub struct AlphaTwin {
    pub steady: Handle<WowModelMaterial>,
    pub blend: Handle<WowModelMaterial>,
    /// The depth-prime twin, as [`FadeMaterials::zfill`].
    pub zfill: Option<Handle<WowModelMaterial>>,
    /// As [`FadeMaterials::always_transparent`].
    pub always_transparent: bool,
}

impl FadeMaterials {
    /// The law's blend twin while `feathering`, its steady material otherwise; the one place the
    /// two compose, so every fade writer agrees whichever runs last.
    pub fn material_for<'a>(
        &'a self,
        lit: Option<&'a crate::interior::InteriorLit>,
        feathering: bool,
    ) -> &'a Handle<WowModelMaterial> {
        let feathering = feathering || self.always_transparent;
        match (feathering, lit) {
            (true, Some(l)) if l.is_bake() => self.bake_blend.as_ref().unwrap_or(&self.blend),
            (true, _) => &self.blend,
            (false, Some(l)) => l.steady_material(),
            (false, None) => &self.cutout,
        }
    }

    /// Writes the material a part draws through by `feathering` into `material`: the blend twin
    /// while translucent, the steady material at 1. The swap for a part whose alpha is its model
    /// instance's or model frame's (`0x95fb8a` -> model `+0x178`, folded into `+0x19c` at
    /// `0x82f288`), not a [`RenderFade`] ramp.
    pub fn apply(&self, material: &mut MeshMaterial3d<WowModelMaterial>, feathering: bool) {
        let want = self.material_for(None, feathering);
        if material.0 != *want {
            material.0 = want.clone();
        }
    }
}

/// The materials a spawning batch fades through. `blend: None` means it cannot feather (a
/// WMO-display batch), the one reason to spawn opaque during the unit's ramp. A multiply batch
/// (Mod, Mod2x) passes its steady self: neither its blend nor its program reads the alpha.
pub struct FadeSet<'a> {
    pub steady: &'a Handle<WowModelMaterial>,
    pub blend: Option<&'a Handle<WowModelMaterial>>,
    pub bake_blend: Option<&'a Handle<WowModelMaterial>>,
    pub zfill: Option<&'a Handle<WowModelMaterial>>,
    /// The batch's base material blends above AlphaKey (`0x821f32`-`0x821f4c`).
    pub always_transparent: bool,
}

/// One batch's appear-fade membership, which every batch spawn (billboard cards included) resolves
/// and dresses through: the reference draws every batch of a model through one instance alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PartFade {
    /// No ramp to join, or the batch cannot feather: open opaque.
    Steady,
    Pending {
        since: f32,
        arrived: f32,
    },
    Live(f32),
}

impl PartFade {
    /// Fold the unit's join decision with the batch's own fade-capability.
    pub fn resolve(joined: JoinedFade, set: &FadeSet<'_>) -> Self {
        match (joined, set.blend) {
            (_, None) | (JoinedFade::Steady, _) => Self::Steady,
            (JoinedFade::Pending { since, arrived }, _) => Self::Pending { since, arrived },
            (JoinedFade::Live { started }, _) => Self::Live(started),
        }
    }

    /// The material and `MeshTag` alpha the spawn opens on, so no part flashes before its first
    /// [`apply_render_fade`].
    pub fn seed(self, set: &FadeSet<'_>, now: f32) -> (Handle<WowModelMaterial>, f32) {
        match self {
            Self::Steady => (
                match set.blend {
                    Some(blend) if set.always_transparent => blend.clone(),
                    _ => set.steady.clone(),
                },
                1.0,
            ),
            Self::Pending { .. } => (set.blend.cloned().unwrap_or_default(), 0.0),
            Self::Live(started) => (
                set.blend.cloned().unwrap_or_default(),
                fade_alpha(0.0, 1.0, (now - started) / APPEAR_FADE_SECS),
            ),
        }
    }

    /// Insert [`FadeMaterials`] on any batch that can feather, whether or not it joins a ramp (the
    /// teardown and zoom feather use it too), and arm the join; returns whether it armed.
    pub fn dress(self, child: &mut bevy::ecs::system::EntityCommands, set: &FadeSet<'_>) -> bool {
        if let Some(blend) = set.blend {
            child.insert(FadeMaterials {
                cutout: set.steady.clone(),
                blend: blend.clone(),
                bake_blend: set.bake_blend.cloned(),
                zfill: set.zfill.cloned(),
                always_transparent: set.always_transparent,
                instance_alpha: 1.0,
            });
        }
        match self {
            Self::Steady => false,
            Self::Pending { since, arrived } => {
                child.insert(PendingAppearFade { since, arrived });
                true
            }
            Self::Live(started) => {
                child.insert(RenderFade {
                    started,
                    duration: APPEAR_FADE_SECS,
                    from: 0.0,
                    to: 1.0,
                    curve: FadeCurve::Linear,
                });
                true
            }
        }
    }
}

/// A streamed object gone away (out of range, destroyed, or released from its despawn pin), which
/// [`apply_despawn_fade`] fades out and then despawns; `started < 0` is not yet armed. In the
/// reference `SMSG_DESTROY_OBJECT` and `SMSG_UPDATE_OBJECT`'s out-of-range destroy (run off the
/// leading-block check, the type-4/5 block arm only discards its guids) reach the object destroy,
/// whose vtable slot 1 hands the model to the model fadeout scheduler: the object is freed at
/// once and its orphaned model fades out.
#[derive(Component)]
pub struct DespawnFade {
    pub(crate) started: f32,
}

impl Default for DespawnFade {
    fn default() -> Self {
        Self { started: -1.0 }
    }
}

impl DespawnFade {
    /// The instant this fade-out armed, or `None` while `started` is still the negative sentinel.
    pub fn armed(&self) -> Option<f32> {
        (self.started >= 0.0).then_some(self.started)
    }
}

/// Arm a teardown [`RenderFade`] on every fadeable part in the tree (held items hang under joints,
/// [`crate::entities::BoneAttach`]) and on the billboard cards following it, then despawn after
/// [`TEARDOWN_FADE_SECS`]; with nothing fadeable, despawn at once.
pub(crate) fn apply_despawn_fade(
    time: Res<Time>,
    mut commands: Commands,
    mut q: Query<(Entity, &mut DespawnFade)>,
    children_of: Query<&Children>,
    // The tag holds the alpha the teardown starts from. `Option`: an untagged part is opaque, not
    // unfadeable.
    fm: Query<Option<&MeshTag>, With<FadeMaterials>>,
    cards: Query<(Entity, &crate::billboard::BillboardCard, Option<&MeshTag>), With<FadeMaterials>>,
) {
    let now = time.elapsed_secs();
    for (parent, mut df) in &mut q {
        if df.started < 0.0 {
            let mut any = false;
            let mut walked = bevy::ecs::entity::EntityHashSet::default();
            arm_despawn_descendants(
                parent,
                now,
                &mut commands,
                &children_of,
                &fm,
                &mut any,
                &mut walked,
            );
            for (card, follow, tag) in &cards {
                if follow.follows().is_some_and(|a| walked.contains(&a)) {
                    let start = start_alpha(tag);
                    if start >= TEARDOWN_MIN_ALPHA {
                        any = true;
                        arm_fade_out(card, now, start, &mut commands);
                    }
                }
            }
            if any {
                df.started = now;
                trace_fade(parent, "arm", now);
            } else {
                commands.entity(parent).try_despawn();
            }
        } else if now - df.started >= TEARDOWN_FADE_SECS {
            trace_fade(parent, "end", now - df.started);
            commands.entity(parent).try_despawn();
        }
    }
}

/// One `fade` trace line, the frame clock's seconds beside the trace's wall stamp.
fn trace_fade(unit: Entity, what: &str, secs: f32) {
    if benilla_assets::trace::enabled_for("fade") {
        benilla_assets::trace::line("fade", &format!("{unit:?} {what} {secs:.3}"));
    }
}

/// Arm one part's teardown from the alpha it shows, as the scheduler takes the live `obj+0xf4`: a
/// model torn down mid-appear ramps down from where it stood.
fn arm_fade_out(entity: Entity, now: f32, start_alpha: f32, commands: &mut Commands) {
    commands
        .entity(entity)
        .try_insert(RenderFade {
            started: now,
            duration: TEARDOWN_FADE_SECS,
            from: start_alpha,
            to: 0.0,
            curve: FadeCurve::Smoothstep,
        })
        .try_remove::<PendingAppearFade>();
}

/// The alpha a part shows, the teardown's `startAlpha`; no tag is opaque, as in the shader.
fn start_alpha(tag: Option<&MeshTag>) -> f32 {
    tag.map_or(1.0, |t| crate::mesh_tag::alpha_of(t.0))
}

/// Arm every [`FadeMaterials`] part at or under `entity`, recording each visited entity in
/// `walked` for the caller's billboard-card match.
fn arm_despawn_descendants(
    entity: Entity,
    now: f32,
    commands: &mut Commands,
    children_of: &Query<&Children>,
    fm: &Query<Option<&MeshTag>, With<FadeMaterials>>,
    any: &mut bool,
    walked: &mut bevy::ecs::entity::EntityHashSet,
) {
    walked.insert(entity);
    // The scheduler's skip gate: a part below it gets no ramp, and an object with no part above it
    // is unlinked at once.
    if let Ok(tag) = fm.get(entity) {
        let start = start_alpha(tag);
        if start >= TEARDOWN_MIN_ALPHA {
            *any = true;
            arm_fade_out(entity, now, start, commands);
        }
    }
    if let Ok(children) = children_of.get(entity) {
        for &child in children {
            arm_despawn_descendants(child, now, commands, children_of, fm, any, walked);
        }
    }
}

/// The M2 render-alpha systems, registered apart from the entity streamer so a world with no game
/// in it (the world viewer) runs them too.
pub fn plugin(app: &mut App) {
    // No ordering against the interior classifier or the doodad fade: a live fade owns the channel.
    app.add_systems(
        Update,
        (arm_appear_fade, apply_despawn_fade, retire_unit_appear_fade)
            .chain()
            // The objects' display (`0x4d4b30` at `0x4faa74`).
            .in_set(crate::schedule::WorldWork::Update),
    )
    // The scene render's animate (`0x821a20` at `0x79ac13`): the ramp's alpha times the batch's
    // sampled colour alpha, after the advance and the key handlers.
    .add_systems(
        PostUpdate,
        apply_render_fade.in_set(crate::schedule::ModelAlphaComposeSet),
    )
    // Each object's pre-animate in the sorted models' update (`0x744030` at `0x73dc4e`): the
    // model alpha the emitters read this frame, ahead of the advance's key walk.
    .add_systems(
        PostUpdate,
        publish_model_alpha.in_set(crate::schedule::SceneModels),
    );
}

/// The composition walk over a tree with no published alpha, such as a booth bake.
#[cfg(test)]
mod chain_tests {
    use super::*;

    fn composed(app: &mut App, at: Entity) -> f32 {
        let mut sys = bevy::ecs::system::SystemState::<ModelAlphas>::new(app.world_mut());
        let alphas = sys.get(app.world());
        alphas.get(at)
    }

    #[test]
    fn an_uncomposed_tree_reads_its_declared_fade_and_children_compose_onto_it() {
        let mut app = App::new();
        let parent = app.world_mut().spawn(ModelFade(0.5)).id();
        let child = app
            .world_mut()
            .spawn((ModelFade(0.5), ParentModel(parent)))
            .id();
        let plain = app.world_mut().spawn(ParentModel(parent)).id();
        assert_eq!(composed(&mut app, parent), 0.5);
        assert_eq!(composed(&mut app, child), 0.25, "0.5 × 0.5, the recursion");
        assert_eq!(
            composed(&mut app, plain),
            0.5,
            "a child declaring nothing is its parent's"
        );
    }

    #[test]
    fn an_own_alpha_link_takes_none_of_its_parents_fade() {
        let mut app = App::new();
        let parent = app.world_mut().spawn(ModelFade(0.5)).id();
        let own = app.world_mut().spawn((OwnAlpha, ParentModel(parent))).id();
        let below = app.world_mut().spawn(ParentModel(own)).id();
        assert_eq!(composed(&mut app, own), 1.0);
        assert_eq!(
            composed(&mut app, below),
            1.0,
            "the walk stops at the own-alpha link"
        );
    }

    /// Reading both would apply the declared fade twice.
    #[test]
    fn a_published_alpha_beats_the_declaration_it_was_computed_from() {
        let mut app = App::new();
        let unit = app
            .world_mut()
            .spawn((ModelFade(0.5), ModelAlpha(0.2)))
            .id();
        assert_eq!(composed(&mut app, unit), 0.2);
    }

    #[test]
    fn an_entity_with_neither_is_opaque() {
        let mut app = App::new();
        let bare = app.world_mut().spawn_empty().id();
        assert_eq!(composed(&mut app, bare), 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The class counts the first four fade distances the cull has reached, each its own far edge
    /// (`0x78fb60`).
    #[test]
    fn a_culls_class_counts_the_fade_distances_it_reached() {
        let edge = |level: usize| level_distance(level, fade_scale());
        assert_eq!(cull_level(-1.0), 0);
        assert_eq!(cull_level(0.0), 0);
        for level in 0..4 {
            assert_eq!(cull_level(edge(level) - 0.5), level);
            assert_eq!(cull_level(edge(level) + 0.5), level + 1);
        }
        assert_eq!(cull_level(5000.0), 4, "no doodad is above the last class");
    }

    /// A weapon glow is two links from its wearer: glow, item, wearer.
    #[test]
    fn an_attached_models_alpha_composes_through_the_whole_chain() {
        use bevy::ecs::system::SystemState;

        let mut world = World::new();
        let wearer = world.spawn(ModelAlpha(0.25)).id();
        let item = world.spawn(ParentModel(wearer)).id();
        let glow = world.spawn(ParentModel(item)).id();
        let dimmed = world.spawn((ModelAlpha(0.5), ParentModel(wearer))).id();
        let loose = world.spawn_empty().id();
        let gone = world.spawn(ParentModel(wearer)).id();
        world.despawn(gone);

        let mut state: SystemState<ModelAlphas> = SystemState::new(&mut world);
        let alphas = state.get(&world);
        assert_eq!(alphas.get(wearer), 0.25, "the unit's own");
        assert_eq!(alphas.get(item), 0.25, "an item takes its wearer's");
        assert_eq!(alphas.get(glow), 0.25, "…and its glow takes the item's");
        assert_eq!(alphas.get(dimmed), 0.125, "own × parent's — a product");
        assert_eq!(alphas.get(loose), 1.0, "chained to nothing ⇒ opaque");
        assert_eq!(
            alphas.get(gone),
            1.0,
            "a despawned instance never gates a draw"
        );
    }

    #[test]
    fn a_looping_chain_terminates() {
        use bevy::ecs::system::SystemState;

        let mut world = World::new();
        let a = world.spawn_empty().id();
        let b = world.spawn(ParentModel(a)).id();
        world.entity_mut(a).insert(ParentModel(b));

        let mut state: SystemState<ModelAlphas> = SystemState::new(&mut world);
        assert_eq!(state.get(&world).get(a), 1.0);
    }

    /// The ramp runs from the unit's arrival once the world is shown, so a body that waited on its
    /// model or composite shows it already advanced, and never from behind the loading cover: an
    /// arrival under it starts when the cover lifts, even one that arrived long before, as the
    /// backstop counts from when the fade began waiting.
    #[test]
    fn an_appear_ramp_runs_from_arrival_never_from_behind_the_cover() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::view::Viewer>()
            .add_systems(Update, arm_appear_fade);
        let frame = |app: &mut App, secs: f32, covered: bool| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_to(std::time::Duration::from_secs_f32(secs));
            app.world_mut()
                .resource_mut::<crate::view::Viewer>()
                .world_covered = covered;
            app.update();
        };
        let unit = |app: &App, e: Entity| *app.world().get::<UnitAppearFade>(e).unwrap();
        let pending = |since, arrived| UnitAppearFade::Pending { since, arrived };

        // Arrived at 1 s under the loading cover and built at 1.5 s; the cover lifts at 5 s.
        let early = app.world_mut().spawn(pending(1.5, 1.0)).id();
        frame(&mut app, 2.0, true);
        assert_eq!(unit(&app, early), pending(1.5, 1.0));
        frame(&mut app, 5.0, false);
        assert_eq!(unit(&app, early), UnitAppearFade::Live { started: 5.0 });

        // A second cover from 6 s to 16 s: a unit that arrived at 6 s, 10 s before it lifts, and
        // was built at 15 s.
        frame(&mut app, 6.0, true);
        let long_before = app.world_mut().spawn(pending(15.0, 6.0)).id();
        frame(&mut app, 15.5, true);
        assert_eq!(
            unit(&app, long_before),
            pending(15.0, 6.0),
            "the backstop counts from the attach, so it still waits under the cover"
        );
        frame(&mut app, 16.0, false);
        assert_eq!(
            unit(&app, long_before),
            UnitAppearFade::Live { started: 16.0 },
            "it fades in after the cover lifts"
        );

        // Arrived at 17 s in view and built at 17.5 s: its ramp is half a second in.
        let late = app.world_mut().spawn(pending(17.5, 17.0)).id();
        let part = app
            .world_mut()
            .spawn(PendingAppearFade {
                since: 17.5,
                arrived: 17.0,
            })
            .id();
        frame(&mut app, 17.5, false);
        assert_eq!(unit(&app, late), UnitAppearFade::Live { started: 17.0 });
        let fade = app.world().get::<RenderFade>(part).expect("the part armed");
        assert_eq!(fade.started, 17.0, "the part rides the same ramp");

        // A cover that never lifts: the backstop arms 8 s after the attach, starting then.
        let stuck = app.world_mut().spawn(pending(20.0, 19.0)).id();
        frame(&mut app, 21.0, true);
        frame(&mut app, 28.5, true);
        assert_eq!(unit(&app, stuck), UnitAppearFade::Live { started: 28.5 });
    }

    /// `SystemState::apply` after a manual despawn recreates a wire destroy landing between the
    /// system's query and its commands.
    #[test]
    #[allow(clippy::type_complexity)] // the SystemState tuple is the system's own signature
    fn arm_appear_fade_tolerates_a_same_frame_wire_despawn() {
        use bevy::ecs::system::SystemState;

        let mut world = World::new();
        world.init_resource::<Time>();
        // The default viewer covers nothing, so every pending fade arms this frame.
        world.init_resource::<crate::view::Viewer>();
        let doomed = world
            .spawn(PendingAppearFade {
                since: 0.0,
                arrived: 0.0,
            })
            .id();

        let mut state: SystemState<(
            Res<Time>,
            Res<crate::view::Viewer>,
            Commands,
            Query<(
                Entity,
                &PendingAppearFade,
                Has<crate::billboard::BillboardCard>,
            )>,
            Query<&mut UnitAppearFade>,
            Local<Option<f32>>,
        )> = SystemState::new(&mut world);
        let (time, viewer, commands, q, units, shown_at) = state.get_mut(&mut world);
        arm_appear_fade(time, viewer, commands, q, units, shown_at);

        world.despawn(doomed);
        state.apply(&mut world); // would panic without the `try_*` contract
        assert!(world.get_entity(doomed).is_err(), "stays despawned");
    }

    #[test]
    fn the_material_rule_follows_the_law_not_the_arm_instant() {
        use crate::interior::{InteriorKind, InteriorLit};

        let cutout: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("c0000000-0000-4000-8000-000000000001");
        let blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("b1000000-0000-4000-8000-000000000002");
        let bake: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("ba000000-0000-4000-8000-000000000003");
        let bake_blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("bb000000-0000-4000-8000-000000000004");
        let fm = FadeMaterials {
            cutout: cutout.clone(),
            blend: blend.clone(),
            bake_blend: Some(bake_blend.clone()),
            zfill: None,
            always_transparent: false,
            instance_alpha: 1.0,
        };

        // Unclassified (a WMO-display part): the exterior pair.
        assert_eq!(*fm.material_for(None, true), blend);
        assert_eq!(*fm.material_for(None, false), cutout);

        // Bake-capable but not yet resolved indoors, as a part spawns: the exterior pair.
        let kind = InteriorKind::Bake {
            material: bake.clone(),
        };
        let unresolved = InteriorLit::new(kind.clone(), cutout.clone());
        assert_eq!(*fm.material_for(Some(&unresolved), true), blend);
        assert_eq!(*fm.material_for(Some(&unresolved), false), cutout);

        // The law flips to the room's bake mid-ramp: feathered and settled on the bake variant.
        let lit = InteriorLit::applied_bake_for_test(kind, cutout.clone());
        assert_eq!(*fm.material_for(Some(&lit), true), bake_blend);
        assert_eq!(*fm.material_for(Some(&lit), false), bake);

        // No bake blend twin: the exterior blend, rather than no feather.
        let no_twin = FadeMaterials {
            bake_blend: None,
            zfill: None,
            ..fm.clone()
        };
        assert_eq!(*no_twin.material_for(Some(&lit), true), blend);
    }

    /// A batch whose base material blends above AlphaKey draws the blend twin at every alpha
    /// (`0x821f32`-`0x821f4c`-`0x821f68`), spawn included.
    #[test]
    fn a_base_transparent_part_keeps_its_blend_twin_at_full_alpha() {
        let cutout: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("c0000000-0000-4000-8000-000000000011");
        let blend: Handle<WowModelMaterial> =
            bevy::asset::uuid_handle!("b1000000-0000-4000-8000-000000000012");
        let fm = FadeMaterials {
            cutout: cutout.clone(),
            blend: blend.clone(),
            bake_blend: None,
            zfill: None,
            always_transparent: true,
            instance_alpha: 1.0,
        };
        assert_eq!(*fm.material_for(None, false), blend);
        let set = FadeSet {
            steady: &cutout,
            blend: Some(&blend),
            bake_blend: None,
            zfill: None,
            always_transparent: true,
        };
        assert_eq!(PartFade::Steady.seed(&set, 0.0).0, blend);
        let steady = FadeMaterials {
            always_transparent: false,
            ..fm
        };
        assert_eq!(*steady.material_for(None, false), cutout);
        let set = FadeSet {
            always_transparent: false,
            ..set
        };
        assert_eq!(PartFade::Steady.seed(&set, 0.0).0, cutout);
    }

    /// The default fade sizes' bounds pick the level, inclusive above.
    #[test]
    fn the_fade_level_is_the_first_bound_the_box_fits() {
        assert_eq!(fade_level(0.5), 0);
        assert_eq!(fade_level(1.0), 0);
        assert_eq!(fade_level(1.01), 1);
        assert_eq!(fade_level(4.0), 1);
        assert_eq!(fade_level(15.0), 2);
        assert_eq!(fade_level(100.0), 3);
        assert_eq!(fade_level(100.5), 4);
    }

    /// Each level's band at `environmentDetail` 1, levels 1 to 3 scaled and 0 and 4 not.
    #[test]
    fn each_level_fades_over_its_range_to_its_distance() {
        for (size, near, far) in [
            (0.5, 25.0, 30.0),
            (2.0, 90.0, 100.0),
            (10.0, 185.0, 200.0),
            (50.0, 730.0, 750.0),
            (500.0, 1200.0, 1250.0),
        ] {
            assert_eq!(fade_band_at(size, 1.0), Some((near, far)), "size {size}");
        }
        assert_eq!(fade_band_at(2.0, 1.5), Some((140.0, 150.0)));
        assert_eq!(
            fade_band_at(0.5, 1.5),
            Some((25.0, 30.0)),
            "level 0 is not scaled"
        );
        assert_eq!(
            fade_band_at(500.0, 0.5),
            Some((1200.0, 1250.0)),
            "nor is level 4"
        );
        assert_eq!(
            fade_band_at(f32::INFINITY, 1.0),
            None,
            "WMO group geometry never fades"
        );
    }

    /// Opaque over 0.99, culled at 0.01, linear between.
    #[test]
    fn the_alpha_snaps_at_its_ends() {
        let a = |d| doodad_fade_alpha_at(2.0, d, 1.0);
        assert_eq!(a(90.0), 1.0);
        assert!((a(95.0) - 0.5).abs() < 1e-6);
        assert_eq!(a(90.05), 1.0, "0.995 is over 0.99");
        assert_eq!(a(99.95), 0.0, "0.005 is at or below 0.01");
        assert_eq!(a(100.0), 0.0);
        assert_eq!(a(150.0), 0.0);
    }

    /// A yard past each edge (the retained pass's hysteresis) the alpha is exactly 1 or 0.
    #[test]
    fn fade_band_edges_agree_with_the_alpha_they_summarize() {
        for size in [0.3, 1.0, 3.0, 12.0, 60.0, 300.0] {
            let (near, far) = fade_band_at(size, 1.0).expect("a finite size has a band");
            assert_eq!(doodad_fade_alpha_at(size, near - 1.0, 1.0), 1.0, "s={size}");
            assert_eq!(doodad_fade_alpha_at(size, far + 1.0, 1.0), 0.0, "s={size}");
            let mid = doodad_fade_alpha_at(size, (near + far) / 2.0, 1.0);
            assert!(mid > 0.0 && mid < 1.0, "s={size} mid={mid}");
        }
    }

    #[test]
    fn monotonic_bigger_fades_farther() {
        // At 120 yd level 0 (to 30) is long past and level 2 (185 to 200) not reached.
        assert_eq!(doodad_fade_alpha_at(0.6, 120.0, 1.0), 0.0);
        assert_eq!(doodad_fade_alpha_at(10.0, 120.0, 1.0), 1.0);
    }

    /// The largest side of the placed box: a rotated box widens, scale multiplies.
    #[test]
    fn the_placed_box_size_is_its_largest_world_side() {
        let (lo, hi) = (Vec3::new(-1.0, 0.0, -0.5), Vec3::new(1.0, 4.0, 0.5));
        assert_eq!(placed_box_size(lo, hi, &Transform::IDENTITY), 4.0);
        let scaled = Transform::from_scale(Vec3::splat(2.0));
        assert_eq!(placed_box_size(lo, hi, &scaled), 8.0);
        let turned = Transform::from_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_4));
        let diag = placed_box_size(lo, hi.with_y(0.1), &turned);
        assert!(
            (diag - 2.0 * std::f32::consts::SQRT_2 * 0.75).abs() < 1e-4,
            "{diag}"
        );
    }

    #[test]
    fn appear_fade_is_linear_0_to_1() {
        assert_eq!(fade_alpha(0.0, 1.0, 0.0), 0.0);
        assert!((fade_alpha(0.0, 1.0, 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(fade_alpha(0.0, 1.0, 1.0), 1.0);
        assert_eq!(fade_alpha(0.0, 1.0, -1.0), 0.0);
        assert_eq!(fade_alpha(0.0, 1.0, 2.0), 1.0);
    }

    #[test]
    fn object_fade_ramps_linearly_down_to_0() {
        // Linear ramp downward (`0x743e10`); the despawn pump itself runs `teardown_fade_alpha`.
        assert_eq!(fade_alpha(1.0, 0.0, 0.0), 1.0);
        assert!((fade_alpha(1.0, 0.0, 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(fade_alpha(1.0, 0.0, 1.0), 0.0);
    }

    #[test]
    fn self_fade_hidden_at_first_person() {
        let nc = 1.0;
        assert_eq!(self_model_fade_alpha(nc, nc, SELF_FADE_WINDOW), 0.0);
        assert_eq!(self_model_fade_alpha(0.0, nc, SELF_FADE_WINDOW), 0.0);
        assert_eq!(
            self_model_fade_alpha(nc + SELF_FADE_HIDE, nc, SELF_FADE_WINDOW),
            0.0
        );
    }

    #[test]
    fn self_fade_floor_hides_the_last_ghost() {
        assert_eq!(floor_self_fade(0.03), 0.0);
        assert_eq!(floor_self_fade(0.049), 0.0);
        assert_eq!(floor_self_fade(SELF_FADE_FLOOR), SELF_FADE_FLOOR);
        assert_eq!(floor_self_fade(0.5), 0.5);
        assert_eq!(floor_self_fade(1.0), 1.0);
    }

    #[test]
    fn self_fade_opaque_when_zoomed_out() {
        let nc = 1.0;
        assert_eq!(
            self_model_fade_alpha(nc + SELF_FADE_WINDOW, nc, SELF_FADE_WINDOW),
            1.0
        );
        assert_eq!(self_model_fade_alpha(100.0, nc, SELF_FADE_WINDOW), 1.0);
    }

    #[test]
    fn no_unit_marker_joins_steady() {
        assert_eq!(join_unit_appear_fade(None), JoinedFade::Steady);
    }

    #[test]
    fn pending_unit_joins_at_the_same_since() {
        let (since, arrived) = (3.25, 2.5);
        assert_eq!(
            join_unit_appear_fade(Some(UnitAppearFade::Pending { since, arrived })),
            JoinedFade::Pending { since, arrived }
        );
    }

    #[test]
    fn live_unit_joins_at_the_same_started() {
        let started = 12.5;
        assert_eq!(
            join_unit_appear_fade(Some(UnitAppearFade::Live { started })),
            JoinedFade::Live { started }
        );
    }

    #[test]
    fn joining_mid_ramp_reproduces_the_original_curve() {
        let started = 1.4;
        let joined = join_unit_appear_fade(Some(UnitAppearFade::Live { started }));
        assert_eq!(joined, JoinedFade::Live { started });
        for now in [1.4f32, 1.7, 2.0, 2.9, 3.4] {
            let body_alpha = fade_alpha(0.0, 1.0, (now - started) / APPEAR_FADE_SECS);
            let JoinedFade::Live {
                started: joined_started,
            } = joined
            else {
                unreachable!()
            };
            let item_alpha = fade_alpha(0.0, 1.0, (now - joined_started) / APPEAR_FADE_SECS);
            assert_eq!(body_alpha, item_alpha);
        }
    }

    #[test]
    fn a_units_render_alpha_is_zero_until_it_is_shown_then_rides_the_same_linear_ramp() {
        assert_eq!(
            model_render_alpha(
                10.0,
                Some(UnitAppearFade::Pending {
                    since: 9.0,
                    arrived: 9.0,
                }),
                None,
                1.0,
                1.0
            ),
            0.0,
            "pending: the unit is not on screen, and neither are its effects"
        );
        let live = |now| {
            model_render_alpha(
                now,
                Some(UnitAppearFade::Live { started: 10.0 }),
                None,
                1.0,
                1.0,
            )
        };
        assert_eq!(live(10.0), 0.0, "the ramp starts at nothing");
        assert!(
            (live(10.5) - 0.5).abs() < 1e-6,
            "mid-ramp (500 ms) is 0.5 on the linear ramp"
        );
        assert_eq!(live(11.0), 1.0, "…and latches opaque at 1000 ms");
        assert_eq!(
            model_render_alpha(10.0, None, None, 1.0, 1.0),
            1.0,
            "no fade: opaque"
        );
    }

    #[test]
    fn the_render_alpha_multiplies_its_writers() {
        // First person: opaque by the appear ramp, but the feather is 0.
        assert_eq!(model_render_alpha(20.0, None, None, 0.0, 1.0), 0.0);
        assert!((model_render_alpha(20.0, None, None, 0.5, 1.0) - 0.5).abs() < 1e-6);
        // Streaming out: the teardown takes the same channel to 0.
        assert_eq!(model_render_alpha(10.0, None, Some(10.0), 1.0, 1.0), 1.0);
        assert_eq!(model_render_alpha(12.0, None, Some(10.0), 1.0, 1.0), 0.0);
        let both = model_render_alpha(
            10.5,
            Some(UnitAppearFade::Live { started: 10.0 }),
            Some(10.0),
            0.5,
            1.0,
        );
        assert!((0.0..=1.0).contains(&both) && both > 0.0);
    }

    /// Stealth's aura alpha, 0.3.
    #[test]
    fn the_aura_alpha_is_a_factor_of_the_effect_render_alpha() {
        assert!((model_render_alpha(20.0, None, None, 1.0, 0.3) - 0.3).abs() < 1e-6);
        assert!((model_render_alpha(20.0, None, None, 0.5, 0.3) - 0.15).abs() < 1e-6);
        assert_eq!(model_render_alpha(20.0, None, Some(20.0), 1.0, 0.3), 0.3);
    }

    #[test]
    fn unit_fade_retires_after_the_appear_duration() {
        // `retire_unit_appear_fade`'s condition, a pure time check.
        let started = 5.0;
        let almost_done = started + APPEAR_FADE_SECS - 0.001;
        let done = started + APPEAR_FADE_SECS;
        assert!(almost_done - started < APPEAR_FADE_SECS);
        assert!(done - started >= APPEAR_FADE_SECS);
    }

    #[test]
    fn self_fade_cosine_ramp_midpoint() {
        // Mid-window the cosine smoothstep is 0.5 (cos(π/2) = 0).
        let nc = 1.0;
        let mid = nc + SELF_FADE_WINDOW / 2.0;
        assert!((self_model_fade_alpha(mid, nc, SELF_FADE_WINDOW) - 0.5).abs() < 1e-6);
        let near = self_model_fade_alpha(nc + 0.4, nc, SELF_FADE_WINDOW);
        let far = self_model_fade_alpha(nc + 1.4, nc, SELF_FADE_WINDOW);
        assert!(near < far);
        assert!((0.0..=1.0).contains(&near) && (0.0..=1.0).contains(&far));
    }

    /// A billboard card is a world root matched by its follow-anchor; a stranger's is left alone.
    #[test]
    fn a_despawn_fade_reaches_the_models_billboard_cards() {
        let fm = || FadeMaterials {
            cutout: Handle::default(),
            blend: Handle::default(),
            bake_blend: None,
            zfill: None,
            always_transparent: false,
            instance_alpha: 1.0,
        };
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let unit = app.world_mut().spawn((Transform::default(), fm())).id();
        // The held-item shape: a joint, an attach root under it, a card following that root.
        let joint = app.world_mut().spawn(Transform::default()).id();
        let root = app.world_mut().spawn(Transform::default()).id();
        app.world_mut().entity_mut(unit).add_child(joint);
        app.world_mut().entity_mut(joint).add_child(root);
        let info = benilla_assets::BillboardInfo {
            pivot: Vec3::ZERO,
            bone: 1,
            kind: benilla_formats::BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: Vec::new(),
        };
        let mine = app
            .world_mut()
            .spawn((
                crate::billboard::BillboardCard::following(&info, root),
                fm(),
            ))
            .id();
        let stranger = app.world_mut().spawn(Transform::default()).id();
        let theirs = app
            .world_mut()
            .spawn((
                crate::billboard::BillboardCard::following(&info, stranger),
                fm(),
            ))
            .id();
        app.world_mut()
            .entity_mut(unit)
            .insert(DespawnFade::default());
        app.add_systems(Update, apply_despawn_fade);
        app.update();

        let out = |e: Entity| {
            app.world()
                .entity(e)
                .get::<RenderFade>()
                .map(|f| (f.from, f.to))
        };
        assert_eq!(
            out(unit),
            Some((1.0, 0.0)),
            "the body arms, as it always did"
        );
        assert_eq!(out(mine), Some((1.0, 0.0)), "…and so does its own card");
        assert_eq!(out(theirs), None, "a stranger's card is left alone");
    }
}

#[cfg(test)]
mod inversion_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn a_declared_fade_and_the_self_feather_both_reach_the_composed_alpha() {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.insert_resource(crate::view::Viewer {
            self_fade: 0.5,
            ..default()
        });

        let plain = app
            .world_mut()
            .spawn((world_unit_for_test(), ModelFade(0.25)))
            .id();
        let me = app
            .world_mut()
            .spawn((world_unit_for_test(), crate::world_unit::ViewerUnit))
            .id();
        let both = app
            .world_mut()
            .spawn((
                world_unit_for_test(),
                crate::world_unit::ViewerUnit,
                ModelFade(0.5),
            ))
            .id();

        app.world_mut()
            .run_system_once(publish_model_alpha)
            .expect("publisher runs");

        let w = app.world();
        let got = |e| w.get::<ModelAlpha>(e).expect("published").0;
        assert!(
            (got(plain) - 0.25).abs() < 1e-6,
            "a declared fade reaches the alpha on any body"
        );
        assert!(
            (got(me) - 0.5).abs() < 1e-6,
            "the self feather applies to the viewer's body and nothing else"
        );
        assert!(
            (got(both) - 0.25).abs() < 1e-6,
            "…and the two multiply (0.5 feather x 0.5 declared) rather than one winning"
        );
    }

    fn world_unit_for_test() -> crate::world_unit::WorldUnit {
        crate::world_unit::WorldUnit {
            wades: true,
            character_light: true,
            scale: 1.0,
            height: 2.0,
            bound: None,
            link: None,
            head_links: false,
        }
    }
}
