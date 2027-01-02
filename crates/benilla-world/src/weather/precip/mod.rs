//! Precipitation: the pooled rain and snow simulation, its ground layers and the mist companion,
//! drawn on the shared effect stream. The laws (constants, rates, gates, blend states) are the
//! reference's, in f32 and Bevy space. Drops pass through a packet delay line, so an upswing's
//! first rain shows at ~5 s or 8.5–14 s, after the fog and mist, and outlasts a same-type
//! clear-down.

use bevy::prelude::*;

use crate::collision::WorldTrace;
use crate::lighting::WowLighting;
use crate::particles::buffer::{EffectBlend, EffectDrawSpec, EffectFog, EffectQuads, StreakShape};
use crate::view::WorldCamera;
use crate::wmo_portal::{CameraInteriorClaim, WmoPvsSet};

use super::{WeatherKind, WeatherState, WeatherTick};

mod census;
mod mist;
mod pool;
mod render;
mod wind;
use census::{census, profile};
use mist::{push_mist, run_mist, Mist};
pub(super) use pool::HeightCache;
use pool::{run_kind, Pool};
use render::{push_flakes, push_patters, streaks, FlakeView};
pub(crate) use wind::{wow_azimuth_to_bevy, WeatherWind};

// ===== The reference's constants =====

/// The weather leg: the reference runs the shader leg unless `useWeatherShaders` (default 1) is 0
/// or its ARB programs fail to validate; this always runs it.
const SHADER_LEG: bool = true;
/// Per-packet record capacity, 6144 (which the open stamp divides by the rate). Not a population
/// cap: packets form a growing list, so demand bounds the population.
const PACKET_CAP: usize = 0x1800;
/// The anchor cull, retirement condition 3 of the active-list walk: a packet whose open-time anchor
/// is farther than this from the eye, in 3-D, is discarded outright. Only a teleport can trip it.
const RETIRE_DIST: f32 = 200.0;
/// Slack on [`RETIRE_DIST`] for active drops, which keep no packet here and go by their own
/// distance. The reference draws no flake past `200 + box corner + 1.75·W` (≤ ~324 yd), so this
/// cull is strictly weaker than its own and never retires a flake it would still draw.
const RETIRE_DROP_SLACK: f32 = 50.0;
/// Deviation: a spawn ceiling on live plus pending drops, which the reference lacks, because each
/// flake here costs a 4-vertex quad. Demand is `rate · fall_time` plus a packet, and the fall
/// depends on the ground under the spawn plane, so this sits above the worst case measured at
/// the ungained rate; nothing is preallocated. It bites when the state log's pipe count falls
/// below [`PACKET_CAP`].
const fn pool_bound(kind: WeatherKind) -> usize {
    match kind {
        WeatherKind::Snow => {
            if SHADER_LEG {
                0x20000
            } else {
                0x4000
            }
        }
        _ => {
            if SHADER_LEG {
                0xC000
            } else {
                0x4000
            }
        }
    }
}
/// The largest pool bound, the `take(…)` guard on a push.
const POOL: usize = pool_bound(WeatherKind::Snow);
// The density gain `K` in `rate = K·P·grade` is `WeatherState::density_gain()`, the
// `weatherDensity` table (0.33, 0.66, 1.0 for settings 0 to 3).
/// Rain population `P`: fixed-function 6500, shader 35000.
const RAIN_P: f32 = if SHADER_LEG { 35000.0 } else { 6500.0 };
/// Snow population `P`: fixed-function 1300, shader 14000.
const SNOW_P: f32 = if SHADER_LEG { 14000.0 } else { 1300.0 };
/// Deviation: the drop rate is scaled to a 30 fps client, the frame rate the reference's look was
/// matched at, because the reference budgets `min(dt, 1/60)·rate` and drops the remainder, so it
/// emits half its nominal rate at 30 fps. 60 is byte-faithful.
const REF_MAXFPS: f32 = 30.0;
/// [`REF_MAXFPS`] as a gain on the drop rate. Never on the mist: its accumulator carries its
/// remainder, so it is already frame-rate independent in the reference.
const REF_FPS_GAIN: f32 = if REF_MAXFPS < 60.0 {
    REF_MAXFPS / 60.0
} else {
    1.0
};
/// A patter lives 0.25 s (`lifetime = now + 0.25`).
const PATTER_LIFE: f32 = 0.25;
/// Per-frame spawn budget uses `min(dt, 1/60)`.
const DT_CAP: f32 = 1.0 / 60.0;
/// The spawn box leads the camera by `1.75·wind`.
const WIND_LEAD: f32 = 1.75;
/// The drift heading's centre, −1.57 rad: a fixed world azimuth in the WoW frame for rain and snow,
/// never the wind's heading.
const DRIFT_AZ_CENTER: f32 = -1.57;
/// Rain fall speed `vz = −28 − 4w − 2w·r`.
const RAIN_VZ_BASE: f32 = 28.0;
const RAIN_VZ_W: f32 = 4.0;
const RAIN_VZ_RNG: f32 = 2.0;
/// Rain drift speed `((2r − 1) + 9.49)·w + 0.01`, heading spread `0.209·w + 0.052` rad.
const RAIN_DRIFT_BASE: f32 = 9.49;
const RAIN_DRIFT_EPS: f32 = 0.01;
const RAIN_SPREAD_W: f32 = f32::from_bits(0x3e56_7750); // ≈ 0.20944 (12°)
const RAIN_SPREAD_BIAS: f32 = f32::from_bits(0x3d56_7750); // ≈ 0.05236 (3°)
/// The streak triangle: base `head ∓ 0.05·right`, apex `head + tilt·(2·antiVel̂)`, fixed world
/// sizes, not scaled by speed; no vertex colour.
const STREAK_HALF_W: f32 = 0.05;
const STREAK_TAIL: f32 = 2.0;
/// Rain's forced fog window (render states 0x0a/0x0b): under Mod2x its grey-0.5 colour is
/// neutral, so this is the streak distance fade. `EffectFog::Rain`'s row is written from these.
pub(crate) const RAIN_FOG_START: f32 = 70.0;
pub(crate) const RAIN_FOG_END: f32 = 75.0;
/// Patter triangle half-edges: `view_right/12` and `view_up/6`.
const PATTER_RIGHT: f32 = 1.0 / 12.0;
const PATTER_UP: f32 = 1.0 / 6.0;
/// Spawn-box horizontal half-extents, from the ctor args: rain 130×130 (`0x43020000`), snow 90×90
/// (`0x42b40000`).
const RAIN_HALF_XY: f32 = 65.0;
const SNOW_HALF_XY: f32 = 45.0;
/// The slab's lift in slab-local space, half the ctor's vertical extent (rain 75, snow 60): the
/// box's vertical random is dead but this lift is not (`T = −37.5/Vz`). Not a world height: the
/// tilt fans spawn heights to `z_off·cos α ∓ half_xy·sin α`.
const RAIN_Z_OFF: f32 = 37.5;
const SNOW_Z_OFF: f32 = 30.0;
/// Snow fall speed `vz = −2 − 3.5m − m·r`, 2 to 6.5 yd/s.
const SNOW_VZ_BASE: f32 = 2.0;
const SNOW_VZ_W: f32 = 3.5;
/// Snow horizontal drift `((r − 0.5) + 5.985)·m + 0.015`.
const SNOW_DRIFT_OFF: f32 = 5.985;
const SNOW_DRIFT_EPS: f32 = 0.015;
/// Snow heading spread `2π − 5.934·m`: any direction calm, ±10° in a blizzard.
const SNOW_SPREAD_W: f32 = f32::from_bits(0x40bd_e44f); // ≈ 5.9341197
/// Snow flake size in pixels, `snowpoint.bls`'s `max(1, 14·clamp01(1 − 0.02·d))`, `d` in yards: not
/// a world size, not `1/d`. The point-sprite pass runs; the reference's 1/12 triangle is the
/// fallback, taken only when `snowpoint.bls` fails, `GL_ARB_point_sprite` is missing or
/// `useWeatherShaders` is 0.
const SNOW_PX_AT_EYE: f32 = 14.0;
/// Deviation: flake pixels are pixels of an 800-px-tall screen, the height the look was matched
/// at, converted to an angle, because the reference's literal framebuffer pixels shrink with
/// resolution (2.7× smaller at 4K scale 2). At 800 px tall the reference's pixels are exact.
const SNOW_PX_REF_HEIGHT: f32 = 800.0;
/// The falloff slope: `1 − 0.02·d` reaches the 1 px floor at `d = 13/0.28 ≈ 46.4` yd.
const SNOW_PX_FALLOFF: f32 = 0.02;
/// The 1 px floor the ARB program applies last.
const SNOW_PX_MIN: f32 = 1.0;
/// A settled flake fades over 0.25 s (constant: `max(t,0) + 0.25`).
const SNOW_SETTLE_LIFE: f32 = 0.25;
/// A falling flake fades in over its first second, the vertex program's `clamp01(t − f1)`.
const SNOW_FADE_IN: f32 = 1.0;

/// The drop textures of a rain or snow row that names none (`0x783b90`).
pub(super) const RAIN_TEXTURE: &str = r"textures\Weather\RainDrop01.blp";
pub(super) const SNOW_TEXTURE: &str = r"textures\Weather\SnowFlake01.blp";

/// The texture a pool's drops are drawn with.
struct DropTexture {
    path: String,
    image: Handle<Image>,
}

impl DropTexture {
    fn load(kind: WeatherKind, path: &str, asset_server: &AssetServer) -> Self {
        let url = benilla_assets::texture_url(path, (true, true));
        let image = match kind {
            // The flake keeps its 7 mips, drawn 4.5× to 64× minified.
            WeatherKind::Snow => asset_server.load_with_settings(url, |s: &mut Blp| {
                s.variant = benilla_assets::BlpVariant::PointSprite;
            }),
            // Streaks keep their mips.
            _ => asset_server.load(url),
        };
        Self {
            path: path.to_owned(),
            image,
        }
    }
}

/// A new drop texture rebuilds the effect (`0x784727`, `0x78d2e7`): the old drops fall out with
/// the old one first, or go at once on an instant update. Whether the pool may emit.
fn follow_texture(
    pool: &mut Pool,
    drawn: &str,
    wanted: &str,
    instant: bool,
    now: f32,
) -> TextureStep {
    if drawn.eq_ignore_ascii_case(wanted) {
        return TextureStep::Emit;
    }
    if instant {
        *pool = Pool::default();
    } else {
        pool.cut(now);
    }
    if pool.is_empty() {
        TextureStep::Swap
    } else {
        TextureStep::Drain
    }
}

/// What [`follow_texture`] asks of the frame.
#[derive(Debug, PartialEq, Eq)]
enum TextureStep {
    Emit,
    /// No new drops while the old ones fall.
    Drain,
    /// The pool is empty: take the new texture and emit.
    Swap,
}

type Blp = benilla_assets::BlpLoaderSettings;

/// The precipitation state: the per-kind pools, the mist and the shared RNG.
#[derive(Resource)]
pub(super) struct Precip {
    rain: Pool,
    snow: Pool,
    rain_texture: DropTexture,
    snow_texture: DropTexture,
    mist: Mist,
    rng: u32,
}

/// Destroys the effects (`0x78d0b0`) and forgets the old world's cached ground heights.
pub(super) fn clear(world: &mut World) {
    if let Some(mut precip) = world.get_resource_mut::<Precip>() {
        precip.clear();
    }
    if let Some(mut heights) = world.get_resource_mut::<HeightCache>() {
        *heights = HeightCache::default();
    }
}

impl Precip {
    /// Destroys the rain and the snow at once (`0x78d0b0`), their packets, splashes and mist too.
    fn clear(&mut self) {
        self.rain = Pool::default();
        self.snow = Pool::default();
        self.mist = Mist::default();
    }

    /// Whether a rain or snow drop, splash or record is left.
    pub(super) fn holds_drops(&self) -> bool {
        !self.rain.is_empty() || !self.snow.is_empty()
    }

    /// Both pools with every layer live, and one mist node.
    #[cfg(test)]
    pub(super) fn falling_for_test() -> Self {
        Self {
            rain: Pool::falling_for_test(),
            snow: Pool::falling_for_test(),
            rain_texture: DropTexture {
                path: RAIN_TEXTURE.into(),
                image: Handle::default(),
            },
            snow_texture: DropTexture {
                path: SNOW_TEXTURE.into(),
                image: Handle::default(),
            },
            mist: Mist::falling_for_test(),
            rng: 1,
        }
    }

    /// What the rain, the snow and the mist still hold.
    #[cfg(test)]
    pub(super) fn in_the_air(&self) -> [usize; 3] {
        let held = |p: &Pool| p.drops.len() + p.pending_len() + p.patters.len();
        [held(&self.rain), held(&self.snow), self.mist.len_for_test()]
    }
}

/// Is weather hidden by the camera's room: the reference's weather-visible flag inverted, cleared
/// per frame, set with the camera outdoors or an exterior group seen through a portal. The
/// reference's dispatchers update the drops first and gate only the draw and the mist on it.
#[derive(Resource, Default)]
pub(super) struct WeatherIndoors(bool);

/// Resolves [`WeatherIndoors`] from the portal pass's [`CameraInteriorClaim`] this frame.
fn gate_weather_indoors(claim: Res<CameraInteriorClaim>, mut indoors: ResMut<WeatherIndoors>) {
    let want = claim.0.is_some_and(|c| !c.exterior_visible);
    if indoors.0 != want {
        indoors.0 = want;
    }
}

/// Deviation: xorshift32 to [0, 1) instead of the reference's lagged-table generator, because
/// the laws need only a uniform distribution, not its exact stream.
fn rand01(rng: &mut u32) -> f32 {
    let mut x = *rng;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *rng = x;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

/// Ground-layer capacity: the reference's patter packet holds 0x1800 (`Packet<Patter,Rain>`).
const GROUND_CAP: usize = 0x1800;

/// The fixed precip textures; the drops' own follow the weather ([`DropTexture`]). The stream
/// withholds a draw until its texture loads.
#[derive(Resource)]
struct PrecipAssets {
    splash: Handle<Image>,
    mist: Handle<Image>,
}

fn setup_precip(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    existing: Option<Res<Precip>>,
) {
    // Spawned on the first frame with a live camera.
    if existing.is_some() || cam.single().is_err() {
        return;
    }
    // The splash and mist cut-outs load mip 0 only, as their thin arms collapse under the chain.
    let effect = |s: &mut Blp| {
        s.variant = benilla_assets::BlpVariant::Effect;
    };
    commands.insert_resource(PrecipAssets {
        splash: asset_server
            .load_with_settings("mpq://textures/weather/raindropsplash01.blp", effect),
        mist: asset_server.load_with_settings("mpq://textures/weather/snowmist01.blp", effect),
    });
    commands.insert_resource(Precip {
        rain: Pool::default(),
        snow: Pool::default(),
        rain_texture: DropTexture::load(WeatherKind::Rain, RAIN_TEXTURE, &asset_server),
        snow_texture: DropTexture::load(WeatherKind::Snow, SNOW_TEXTURE, &asset_server),
        mist: Mist::default(),
        rng: 0x9E37_79B9,
    });
}

/// Per frame: wind, spawn budgets, integrate, land; [`push_precip`] draws in `PostUpdate`.
fn simulate_precip(
    time: Res<Time>,
    weather: Res<WeatherState>,
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    player: Query<&Transform, (With<crate::world_unit::ViewerUnit>, Without<WorldCamera>)>,
    // The live commanded speed the slab tilt keys on (`mgr+0x7c`), not the averaged wind.
    viewer: Res<crate::view::Viewer>,
    collision: crate::collision::WorldCollision,
    indoors: Res<WeatherIndoors>,
    mut wind: ResMut<WeatherWind>,
    mut heights: ResMut<HeightCache>,
    mut precip: Option<ResMut<Precip>>,
    asset_server: Res<AssetServer>,
    mut last_cut: Local<u32>,
    // Frames since the previous census line.
    mut census_frames: Local<u32>,
) {
    let Some(precip) = precip.as_deref_mut() else {
        return;
    };
    // Indoors this freezes the whole effect, where the reference keeps simulating drops unseen
    // and freezes only the mist.
    if indoors.0 {
        return;
    }
    let Ok(cam_tf) = cam.single() else { return };
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let now = time.elapsed_secs();
    let cam_pos = cam_tf.translation();
    // The wind tracks the player, not the camera; the camera stands in only when there is none.
    let (wind_pos, facing) = player
        .single()
        .map_or((cam_pos, cam_tf.forward().as_vec3()), |t| {
            (t.translation, t.forward().as_vec3())
        });
    wind.update(wind_pos, facing, viewer.planar_speed, dt);

    let world = collision.trace();
    let Precip {
        rain,
        snow,
        rain_texture,
        snow_texture,
        mist,
        rng,
    } = precip;

    // A wire type change (fine included) stops emission and cuts the pipeline.
    if weather.cut_seq != *last_cut {
        *last_cut = weather.cut_seq;
        rain.cut(now);
        snow.cut(now);
        mist.cut();
    }

    for (kind, pool, texture) in [
        (WeatherKind::Rain, &mut *rain, rain_texture),
        (WeatherKind::Snow, &mut *snow, snow_texture),
    ] {
        // Only the current kind's pool has a texture to follow; the other one drains in its own.
        let step = if weather.effect_kind == kind {
            follow_texture(pool, &texture.path, &weather.texture, weather.instant, now)
        } else {
            TextureStep::Emit
        };
        if step == TextureStep::Swap {
            *texture = DropTexture::load(kind, &weather.texture, &asset_server);
        }
        run_kind(
            pool,
            kind,
            step != TextureStep::Drain,
            &weather,
            &wind,
            &mut heights,
            world,
            rng,
            now,
            dt,
            cam_pos,
        );
    }

    // The 1 Hz state log, while there is weather or anything left in the pools.
    *census_frames += 1;
    if (weather.effect_density > 0.0
        || !rain.drops.is_empty()
        || !snow.drops.is_empty()
        || rain.pending_len() > 0
        || snow.pending_len() > 0)
        && time.elapsed_secs().fract() < dt
    {
        debug!(
            "weather pools: rain {} (+{} pipe, +{} ground) snow {} (+{} pipe, +{} ground), density {:.2}",
            rain.drops.len(),
            rain.pending_len(),
            rain.patters.len(),
            snow.drops.len(),
            snow.pending_len(),
            snow.patters.len(),
            weather.effect_density,
        );
        // Where the drops are: split along the motion heading, or the view heading when standing.
        let motion = wind.vel.with_y(0.0);
        let axis = motion
            .try_normalize()
            .or_else(|| cam_tf.forward().as_vec3().with_y(0.0).try_normalize())
            .unwrap_or(Vec3::Z);
        // And where the field stops overhead; rain's streaks carry no vertex alpha, so fade-in 0.
        for (name, pool, fade_in) in [("rain", &*rain, 0.0), ("snow", &*snow, SNOW_FADE_IN)] {
            if let Some(c) = census(&pool.drops, cam_pos, axis, motion.length(), *census_frames) {
                debug!("weather field ({name}): {c}");
            }
            if let Some(p) = profile(&pool.drops, cam_pos, fade_in) {
                debug!("weather column ({name}): {p}");
            }
        }
        *census_frames = 0;
    }

    // ===== the mist companion =====
    {
        let Precip { mist, rng, .. } = precip;
        run_mist(mist, &weather, &wind, &mut heights, world, rng, dt, cam_pos);
    }
}

/// Pushes the frame's precip onto the effect stream after its clear: rain as Mod2x triangles under
/// the forced grey fog (both textures' grounds are exactly RGB 128), snow and mist as alpha quads
/// with fog off. Anchored at the camera, they sort after every world transparent and before the
/// biased glare and nameplate rungs.
fn push_precip(
    precip: Option<Res<Precip>>,
    assets: Option<Res<PrecipAssets>>,
    indoors: Res<WeatherIndoors>,
    lighting: Res<WowLighting>,
    wind: Res<WeatherWind>,
    cam: Query<(Entity, &GlobalTransform, &Camera, &Projection), With<WorldCamera>>,
    mut quads: ResMut<EffectQuads>,
) {
    let (Some(precip), Some(assets)) = (precip, assets) else {
        return;
    };
    if indoors.0 {
        return;
    }
    let Ok((cam_entity, cam_tf, camera, proj)) = cam.single() else {
        return;
    };
    let cam_pos = cam_tf.translation();
    let cam_right = cam_tf.right().as_vec3();
    let cam_up = cam_tf.up().as_vec3();
    // The live viewport only gates whether this camera draws: flakes are sized in era pixels.
    let flake_view = camera
        .physical_viewport_size()
        .filter(|vp| vp.y > 0)
        .map(|_| FlakeView {
            eye: cam_pos,
            forward: cam_tf.forward().as_vec3(),
            right: cam_right,
            up: cam_up,
            world_per_px: match proj {
                Projection::Perspective(p) => (p.fov * 0.5).tan(),
                // The reference has no orthographic mode; this keeps the sprites sane.
                _ => (crate::view::CAM_FOVY * 0.5).tan(),
            } / SNOW_PX_REF_HEIGHT,
        });
    let spec = |texture: &Handle<Image>, blend: EffectBlend, fog: EffectFog| EffectDrawSpec {
        cam: cam_entity,
        texture: texture.id(),
        blend,
        fog,
        // The weather's own render state, not the M2 batch state: unlit.
        lighting: crate::particles::buffer::EffectLighting::None,
        anchor: cam_pos,
        bias: 0.0,
        sort: None,
        raster_bias: 0,
        raster_slope: 0.0,
        // Absolute verts suit centimetre-scale geometry; the flakes override this.
        cam_relative: false,
        no_depth_test: false,
        main_entity: Entity::PLACEHOLDER,
        light: None,
        clip: None,
    };
    quads.streak_shape = StreakShape {
        tilt: wind.tilt,
        half_width: STREAK_HALF_W,
        tail: STREAK_TAIL,
    };
    quads.commit_streaks(
        streaks(&precip.rain.drops),
        spec(
            &precip.rain_texture.image,
            EffectBlend::Mod2x,
            EffectFog::Rain,
        ),
    );
    let start = quads.begin();
    push_patters(&mut quads.verts, &precip.rain.patters, cam_right, cam_up);
    quads.commit_tris(
        start,
        spec(&assets.splash, EffectBlend::Mod2x, EffectFog::Rain),
    );
    if let Some(view) = &flake_view {
        let start = quads.begin();
        push_flakes(
            &mut quads.verts,
            &precip.snow.drops,
            &precip.snow.patters,
            view,
        );
        quads.commit_quads(
            start,
            EffectDrawSpec {
                // `push_flakes` wrote camera-relative offsets: its millimetre quads need them.
                cam_relative: true,
                ..spec(
                    &precip.snow_texture.image,
                    EffectBlend::Alpha,
                    EffectFog::Off,
                )
            },
        );
    }
    let start = quads.begin();
    push_mist(
        &mut quads.verts,
        &precip.mist,
        cam_right,
        cam_up,
        cam_pos,
        lighting.fog_color,
    );
    quads.commit_quads(
        start,
        spec(&assets.mist, EffectBlend::Alpha, EffectFog::Off),
    );
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<WeatherWind>()
        .init_resource::<HeightCache>()
        .init_resource::<WeatherIndoors>()
        .add_systems(
            Update,
            (
                setup_precip.run_if(not(resource_exists::<Precip>)),
                gate_weather_indoors.after(setup_precip).after(WmoPvsSet),
                simulate_precip
                    .after(WeatherTick)
                    .after(gate_weather_indoors),
            )
                // The world at the camera (`0x7831a0` at `0x4faadf`).
                .in_set(crate::schedule::WorldWork::Update),
        )
        // The stream push: PostUpdate after the frame's clear (the sim ran in Update).
        .add_systems(
            PostUpdate,
            push_precip.in_set(crate::schedule::WorldWork::Render),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_drop_texture_waits_for_the_old_drops_to_fall() {
        let red = r"textures\Weather\RainDropRed01.blp";
        let mut pool = Pool::falling_for_test();
        let step = follow_texture(&mut pool, RAIN_TEXTURE, red, false, 0.0);
        assert_eq!(step, TextureStep::Drain);
        assert!(!pool.drops.is_empty(), "the old drops fall out");
        pool.drops.clear();
        pool.patters.clear();
        // The replaying packet still holds a record.
        let step = follow_texture(&mut pool, RAIN_TEXTURE, red, false, 0.0);
        assert_eq!(step, TextureStep::Drain);
        let mut empty = Pool::default();
        let step = follow_texture(&mut empty, RAIN_TEXTURE, red, false, 0.0);
        assert_eq!(step, TextureStep::Swap);
        // An instant update destroys the old drops at once.
        let mut pool = Pool::falling_for_test();
        let step = follow_texture(&mut pool, RAIN_TEXTURE, red, true, 0.0);
        assert_eq!(step, TextureStep::Swap);
        assert!(pool.is_empty());
        // The same file in another case is the same texture.
        let lower = RAIN_TEXTURE.to_ascii_lowercase();
        let step = follow_texture(&mut pool, RAIN_TEXTURE, &lower, false, 0.0);
        assert_eq!(step, TextureStep::Emit);
    }
}
