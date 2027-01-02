//! Weather's visual state, driven by `SMSG_WEATHER`: the channels of the reference's ramp, each a
//! clamped lerp. Two run over `(|Δ|·span + 0.001)·10` seconds:
//!
//! - Channel A, the effect intensity (span 1), swings fully in about 10 s. The effect density is
//!   `max((A − 0.25)·4/3, 0)`, so nothing falls below 0.25.
//! - Channel B, the sky density (span 4), has its endpoints clamped to [0, 0.25] by the weather
//!   setter, so it also swings in about 10 s. Lighting turns it into the storm blend: the overcast
//!   leads the rain up and starts clearing at once on the way down. What it reads is channel B
//!   times the scale below.
//! - The scale, the `Weather.dbc` row's, ramps over `(|Δ|·4 + 0.001)·5` seconds.
//!
//! The wire's last byte is 0 for smooth, nonzero for instant: the net handler inverts it for the
//! weather setter, whose flag is 1 for smooth; vmangos always sends 0. The channels run on real
//! time, like the reference's ms tick, so a ramp continues through loading.

use bevy::prelude::*;

use crate::dev_state::DebugState;

mod precip;

/// Rain's forced-fog window, read by the effect lane's `EffectFog::Rain` row.
pub(crate) use precip::{RAIN_FOG_END, RAIN_FOG_START};

/// `Weather.dbc`'s effect types, which the weather setter (`0x7846a0`) takes below 4.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WeatherKind {
    #[default]
    Fine,
    Rain,
    Snow,
    Sand,
}

impl WeatherKind {
    pub(crate) fn from_wire(v: u32) -> Self {
        match v {
            1 => WeatherKind::Rain,
            2 => WeatherKind::Snow,
            3 => WeatherKind::Sand,
            _ => WeatherKind::Fine,
        }
    }
}

/// One ramped channel of the reference's ramp.
#[derive(Clone, Copy, Debug)]
struct Channel {
    from: f32,
    to: f32,
    /// Ramp epoch, seconds (real time).
    start: f64,
    span_scale: f32,
    /// Seconds per unit of scaled change.
    unit_secs: f32,
}

impl Channel {
    fn new(span_scale: f32) -> Self {
        Self {
            from: 0.0,
            to: 0.0,
            start: 0.0,
            span_scale,
            unit_secs: 10.0,
        }
    }

    /// The row scale's channel, at rest at 1 (`0x78d130`), on half the base time (`0x7849d1`).
    fn scale() -> Self {
        Self {
            from: 1.0,
            to: 1.0,
            unit_secs: 5.0,
            ..Self::new(4.0)
        }
    }

    fn value(&self, now: f64) -> f32 {
        // The `+ 0.001` sits inside the abs, as in the reference.
        let den = ((self.to - self.from) * self.span_scale + 0.001).abs() * self.unit_secs;
        let t = (((now - self.start) as f32) / den).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * t
    }

    /// Ramps toward `target` from the old target, not the current value, as the weather setter
    /// does: a mid-swing retarget jumps back to the previous endpoint.
    fn retarget(&mut self, target: f32, now: f64) {
        self.from = self.to;
        self.to = target;
        self.start = now;
    }

    /// The wire's `instant` flag: jump straight to `target`.
    fn snap(&mut self, target: f32) {
        self.from = target;
        self.to = target;
    }
}

/// The zone weather, the reference's map weather manager.
#[derive(Resource)]
pub struct WeatherState {
    /// The latest wire type (`Fine` included).
    pub(crate) kind: WeatherKind,
    /// The type whose effect spawns; it follows every type change at once.
    pub effect_kind: WeatherKind,
    intensity: Channel,
    sky: Channel,
    scale: Channel,
    /// The drop texture of the current rain or snow, empty for none (the manager's `+0x38`).
    pub(crate) texture: String,
    /// The latest update asked for no ramp (the manager's `+0x25`).
    pub(crate) instant: bool,
    /// Channel A this frame, for instruments. Consumers take `effect_density`, which also feeds
    /// the mist rate, so mist starts past A = 0.625.
    pub(crate) intensity_a: f32,
    /// The density the active effect spawns at, resolved per frame.
    pub effect_density: f32,
    /// Channel B this frame, the sky density in [0, 0.25].
    pub sky_density: f32,
    /// The sky density times the row's scale, what lighting reads (`0x7849f9`).
    pub storm_density: f32,
    /// The `weatherDensity` CVar, 0 to 3, which scales only the rain, snow and mist spawn rates.
    /// Deviation: it defaults to 3 where the reference registers 2, because the precipitation
    /// rates were graded against a reference install running 3.
    pub weather_density: u8,
    /// Bumped on every wire type change, the cut: emission stops at once, the open packet retires
    /// and every unreplayed packet is discarded. A same-type grade change does not cut; the rain
    /// thins on the ramp.
    pub(crate) cut_seq: u32,
}

/// The `weatherDensity` quality table: the spawn-rate gain `K` in `rate = K·P·grade`.
const DENSITY_GAIN: [f32; 4] = [0.1, 0.33, 0.66, 1.0];

impl Default for WeatherState {
    fn default() -> Self {
        Self {
            kind: WeatherKind::Fine,
            effect_kind: WeatherKind::Fine,
            intensity: Channel::new(1.0),
            sky: Channel::new(4.0),
            scale: Channel::scale(),
            texture: String::new(),
            instant: false,
            intensity_a: 0.0,
            effect_density: 0.0,
            sky_density: 0.0,
            storm_density: 0.0,
            weather_density: 3,
            cut_seq: 0,
        }
    }
}

/// The texture the weather setter gives a rain or snow row that names none (`0x783b90`).
fn default_texture(kind: WeatherKind) -> Option<&'static str> {
    match kind {
        WeatherKind::Rain => Some(precip::RAIN_TEXTURE),
        WeatherKind::Snow => Some(precip::SNOW_TEXTURE),
        WeatherKind::Fine | WeatherKind::Sand => None,
    }
}

impl WeatherState {
    /// One update, the whole weather setter (`0x7846a0`). `running` is whether any effect exists,
    /// an old one still draining too.
    fn receive(&mut self, update: &WeatherMessage, running: bool, now: f64) {
        let kind = WeatherKind::from_wire(update.weather_type);
        self.apply_row(
            kind,
            update.texture.as_deref(),
            update.scale,
            update.instant,
            running,
            now,
        );
        self.apply(kind, update.grade, update.instant, now);
    }

    /// The row's half of the setter, run before [`Self::apply`] moves the type.
    fn apply_row(
        &mut self,
        kind: WeatherKind,
        texture: Option<&str>,
        scale: f32,
        instant: bool,
        running: bool,
        now: f64,
    ) {
        // A type change forgets the texture (`0x7846d4`); a row naming none keeps what is left
        // (`0x784753`), so plain rain straight after red rain stays red.
        if kind != self.effect_kind {
            self.texture.clear();
        }
        if let Some(texture) = texture {
            texture.clone_into(&mut self.texture);
        }
        if self.texture.is_empty() {
            self.texture.push_str(default_texture(kind).unwrap_or(""));
        }
        self.instant = instant;
        // Fine weather over a running effect holds the old scale (`0x7847bb`).
        let target = if running && kind == WeatherKind::Fine {
            self.scale.to
        } else {
            scale
        };
        // With no effect the scale is set at once (`0x7847b3`).
        if instant || !running {
            self.scale.snap(target);
        } else {
            self.scale.retarget(target, now);
        }
    }

    /// Applies one wire update as the weather setter does. Every type, `Fine` included, ramps both
    /// channels to its clamped grade, channel B to at most 0.25 (`0x7846a0`, `0x784814`): a graded
    /// fine weather drops nothing (the effects check the type) but still blends the storm light in.
    fn apply(&mut self, kind: WeatherKind, grade: f32, instant: bool, now: f64) {
        let target = grade.clamp(0.0, 1.0);
        // A type change cuts: `effect_kind` flips at once, so a rain-to-snow swap starts snow while
        // the old drops fall out.
        if kind != self.kind {
            self.cut_seq = self.cut_seq.wrapping_add(1);
            self.effect_kind = kind;
        }
        self.kind = kind;
        // The weather setter clamps both sky endpoints to 0.25; the full grade here would hold the
        // fog at 100% for most of every downswing.
        let sky_target = target.min(0.25);
        if instant {
            self.intensity.snap(target);
            self.sky.snap(sky_target);
        } else {
            self.intensity.retarget(target, now);
            self.sky.retarget(sky_target, now);
        }
    }

    /// `0x78d130`: nothing is left in the air, where a smooth type change lets the drops finish.
    pub fn reset_in_world(world: &mut World) {
        // An armed override keeps its weather, as `0x78d130` does for its own (`0xcd8528`).
        if world
            .get_resource::<DebugState>()
            .is_some_and(|d| d.weather.force)
        {
            return;
        }
        // A command sent ahead of the reset goes too: its handler had applied it by then.
        if let Some(mut pending) = world.get_resource_mut::<Messages<WeatherMessage>>() {
            pending.clear();
        }
        if let Some(mut state) = world.get_resource_mut::<Self>() {
            *state = Self {
                weather_density: state.weather_density,
                cut_seq: state.cut_seq,
                ..Self::default()
            };
        }
        precip::clear(world);
    }

    /// Resolves the frame's published values, as the reference's update driver does.
    fn resolve(&mut self, now: f64) {
        let a = self.intensity.value(now);
        self.intensity_a = a;
        self.effect_density = ((a - 0.25) * (4.0 / 3.0)).max(0.0);
        self.sky_density = self.sky.value(now);
        self.storm_density = self.sky_density * self.scale.value(now);
    }

    /// The spawn-rate gain `K` for the current `weather_density`.
    pub(crate) fn density_gain(&self) -> f32 {
        DENSITY_GAIN[usize::from(self.weather_density.min(3))]
    }

    /// The spawn density for one type: the active type's, else 0, so its pool drains by lifetime.
    pub(crate) fn density_for(&self, kind: WeatherKind) -> f32 {
        if self.effect_kind == kind {
            self.effect_density
        } else {
            0.0
        }
    }
}

/// The storm light-blend weight, from the scaled sky density with no sun term; lighting lerps the
/// storm `LightParams` over the clear one by it.
pub fn storm_blend(storm_density: f32) -> f32 {
    (storm_density * 4.0).min(1.0)
}

/// The weather tick's set; lighting's resolve runs after it to see this frame's densities.
#[derive(SystemSet, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct WeatherTick;

/// One step of the `WOW_WEATHER` script: (kind, grade, instant) applied at `at` seconds.
struct EnvStep {
    at: f64,
    kind: u32,
    grade: f32,
    instant: bool,
}

/// Parses `WOW_WEATHER`: `;`-separated steps of `<type>,<grade>[,smooth][@<secs>]`, so
/// `1,0.9999,smooth;0,0,smooth@20` rains at boot and clears at 20 s.
fn parse_env_script(v: &str) -> Vec<EnvStep> {
    v.split(';')
        .filter_map(|seg| {
            let (seg, at) = match seg.rsplit_once('@') {
                Some((s, at)) => (s, at.trim().parse::<f64>().ok()?),
                None => (seg, 0.0),
            };
            let mut parts = seg.split(',');
            Some(EnvStep {
                at,
                kind: parts.next()?.trim().parse().ok()?,
                grade: parts.next()?.trim().parse().ok()?,
                instant: parts.next().map(str::trim) != Some("smooth"),
            })
        })
        .collect()
}

fn weather_tick(
    time: Res<Time<Real>>,
    mut msgs: MessageReader<WeatherMessage>,
    precip: Option<Res<precip::Precip>>,
    mut state: ResMut<WeatherState>,
    mut debug: ResMut<DebugState>,
    mut env_script: Local<Option<Vec<EnvStep>>>,
    mut dump: Local<Option<bool>>,
    mut next_dump: Local<f64>,
) {
    let now = time.elapsed_secs_f64();
    // The `WOW_WEATHER` script drives the panel override, so captures and headless runs can
    // force weather without a GM `.wchange`.
    let script = env_script.get_or_insert_with(|| {
        std::env::var("WOW_WEATHER")
            .map(|v| parse_env_script(&v))
            .unwrap_or_default()
    });
    while script.first().is_some_and(|s| s.at <= now) {
        let step = script.remove(0);
        debug.weather.force = true;
        debug.weather.dirty = true;
        debug.weather.kind = step.kind;
        debug.weather.grade = step.grade;
        debug.weather.instant = step.instant;
    }
    let drops_left = precip.is_some_and(|p| p.holds_drops());
    let running = |state: &WeatherState| state.effect_kind != WeatherKind::Fine || drops_left;
    // An armed panel override wins and consumes the wire messages, so a zone re-send cannot
    // fight it.
    if debug.weather.force {
        if debug.weather.dirty {
            debug.weather.dirty = false;
            // No row, as 12340's own forced weather (`0x787903`).
            let update = WeatherMessage {
                weather_type: debug.weather.kind,
                grade: debug.weather.grade,
                instant: debug.weather.instant,
                scale: 1.0,
                texture: None,
            };
            let running = running(&state);
            state.receive(&update, running, now);
        }
        msgs.clear();
    } else {
        for m in msgs.read() {
            let running = running(&state);
            state.receive(m, running, now);
        }
    }
    state.resolve(now);

    // `WOW_WEATHER_DUMP=1` prints the live ramp at 1 Hz while a transition is in flight.
    if dump.is_none() {
        *dump = Some(std::env::var("WOW_WEATHER_DUMP").is_ok());
    }
    if *dump == Some(true)
        && now >= *next_dump
        && ((state.intensity_a - state.intensity.to).abs() > 1e-4
            || (state.sky_density - state.sky.to).abs() > 1e-4
            || (state.storm_density - state.sky_density * state.scale.to).abs() > 1e-4
            || state.effect_density > 0.0)
    {
        *next_dump = now + 1.0;
        println!(
            "[weather] t={now:7.2}s  A={:.3}  density={:.3}  B={:.3}  bcc={:.3}",
            state.intensity_a,
            state.effect_density,
            state.sky_density,
            storm_blend(state.storm_density),
        );
    }
}

/// Weather visuals: the state machine and the precipitation pools. The storm light blend is
/// lighting's, read after [`WeatherTick`].
pub(crate) struct WeatherPlugin;

/// The zone's weather command, owned here so the world runs without a network stack.
#[derive(Message, Clone)]
pub struct WeatherMessage {
    pub weather_type: u32,
    pub grade: f32,
    pub instant: bool,
    /// The row's scale on the storm light, 1 with no row.
    pub scale: f32,
    /// The row's drop texture.
    pub texture: Option<String>,
}

impl Plugin for WeatherPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WeatherState>()
            // Registered where the command is owned.
            .add_message::<WeatherMessage>()
            .add_systems(Update, weather_tick.in_set(WeatherTick));
        precip::register(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reset (`0x78d130`) clears queued commands and falling drops, but not an armed override.
    #[test]
    fn a_new_world_load_resets_the_weather() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Time<Real>>();
        world.init_resource::<DebugState>();
        world.init_resource::<Messages<WeatherMessage>>();
        let mut state = WeatherState {
            weather_density: 1,
            ..Default::default()
        };
        state.apply(WeatherKind::Rain, 1.0, true, 0.0);
        world.insert_resource(state);
        world.insert_resource(precip::Precip::falling_for_test());
        world.insert_resource(precip::HeightCache::one_cell_for_test());
        world.write_message(WeatherMessage {
            weather_type: 2,
            grade: 0.8,
            instant: true,
            scale: 1.0,
            texture: None,
        });
        world.resource_mut::<DebugState>().weather.force = true;
        WeatherState::reset_in_world(&mut world);
        assert!(world.resource::<WeatherState>().effect_kind == WeatherKind::Rain);
        assert_eq!(world.resource::<precip::Precip>().in_the_air(), [4, 4, 1]);
        assert_eq!(world.resource::<precip::HeightCache>().len_for_test(), 1);

        world.resource_mut::<DebugState>().weather.force = false;
        WeatherState::reset_in_world(&mut world);
        world.run_system_once(weather_tick).unwrap();
        let state = world.resource::<WeatherState>();
        assert!(state.effect_kind == WeatherKind::Fine);
        assert_eq!((state.intensity_a, state.sky_density), (0.0, 0.0));
        assert_eq!(state.weather_density, 1);
        assert_eq!(world.resource::<precip::Precip>().in_the_air(), [0, 0, 0]);
        assert_eq!(world.resource::<precip::HeightCache>().len_for_test(), 0);
    }

    #[test]
    fn env_script_parses_steps() {
        let s = parse_env_script("1,0.9999,smooth;0,0,smooth@20");
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].kind, s[0].instant, s[0].at), (1, false, 0.0));
        assert!((s[0].grade - 0.9999).abs() < 1e-6);
        assert_eq!((s[1].kind, s[1].instant), (0, false));
        assert!((s[1].at - 20.0).abs() < 1e-9);
        // A bare step is instant at t = 0.
        let s = parse_env_script("2,0.5");
        assert_eq!(s.len(), 1);
        assert!(s[0].instant && s[0].at == 0.0);
    }

    #[test]
    fn channel_a_full_swing_is_ten_seconds() {
        let mut c = Channel::new(1.0);
        c.retarget(1.0, 0.0);
        assert_eq!(c.value(0.0), 0.0);
        let mid = c.value(5.0);
        assert!((mid - 0.5).abs() < 0.01, "midpoint {mid}");
        assert!(c.value(10.02) > 0.999);
        assert_eq!(c.value(20.0), 1.0); // clamped
    }

    /// A full sky swing, 0 to 0.25, also takes about 10 s: the ×4 cancels the quarter span.
    #[test]
    fn sky_swing_is_ten_seconds_and_clears_immediately() {
        let mut s = WeatherState::default();
        s.apply(WeatherKind::Rain, 1.0, true, 0.0);
        s.resolve(0.0);
        assert!((s.sky_density - 0.25).abs() < 1e-6, "knee-clamped target");
        assert!((storm_blend(s.sky_density) - 1.0).abs() < 1e-6);
        s.apply(WeatherKind::Fine, 0.0, false, 100.0);
        s.resolve(105.0);
        assert!(
            (storm_blend(s.sky_density) - 0.5).abs() < 0.02,
            "half-clear at 5 s, got {}",
            storm_blend(s.sky_density)
        );
        s.resolve(110.1);
        assert!(storm_blend(s.sky_density) < 0.01, "clear by ~10 s");
    }

    /// Fine weather keeps its grade for the storm blend, as 12340's does: grade 0.9 ramps it to 1
    /// over 10 s, 0.2 settles at 0.8, and grade 0 clears it. Nothing falls whatever the grade.
    #[test]
    fn graded_fine_weather_blends_the_storm_light() {
        let mut s = WeatherState::default();
        s.apply(WeatherKind::Fine, 0.9, false, 0.0);
        s.resolve(5.0);
        assert!(
            (storm_blend(s.sky_density) - 0.5).abs() < 0.02,
            "half way at 5 s"
        );
        s.resolve(10.1);
        assert!((storm_blend(s.sky_density) - 1.0).abs() < 1e-3);
        assert_eq!(s.density_for(WeatherKind::Rain), 0.0);
        assert_eq!(s.density_for(WeatherKind::Snow), 0.0);
        s.apply(WeatherKind::Fine, 0.2, false, 20.0);
        s.resolve(40.0);
        assert!((storm_blend(s.sky_density) - 0.8).abs() < 1e-3);
        s.apply(WeatherKind::Fine, 0.0, false, 50.0);
        s.resolve(70.0);
        assert!(storm_blend(s.sky_density) < 1e-3);
    }

    #[test]
    fn retarget_restarts_from_old_target() {
        let mut c = Channel::new(1.0);
        c.retarget(1.0, 0.0);
        c.retarget(0.0, 5.0); // half-way up, turn around
        let v = c.value(5.0);
        assert!(
            (v - 1.0).abs() < 0.01,
            "restarts at the OLD target, got {v}"
        );
        // A downswing of about 1 takes about 10 s from the retarget.
        assert!(c.value(15.2) < 0.01);
    }

    #[test]
    fn effect_density_knee() {
        let mut s = WeatherState::default();
        s.apply(WeatherKind::Rain, 1.0, true, 0.0);
        s.resolve(0.0);
        assert!((s.effect_density - 1.0).abs() < 1e-5);
        s.apply(WeatherKind::Rain, 0.25, true, 0.0);
        s.resolve(0.0);
        assert_eq!(s.effect_density, 0.0);
        s.apply(WeatherKind::Rain, 0.625, true, 0.0);
        s.resolve(0.0);
        assert!((s.effect_density - 0.5).abs() < 1e-5);
    }

    #[test]
    fn weather_density_gain_table() {
        let mut s = WeatherState::default();
        assert_eq!(s.weather_density, 3);
        assert!((s.density_gain() - 1.0).abs() < 1e-6);
        for (wd, k) in [(0u8, 0.1f32), (1, 0.33), (2, 0.66), (3, 1.0)] {
            s.weather_density = wd;
            assert!((s.density_gain() - k).abs() < 1e-6);
        }
        s.weather_density = 200; // out-of-range setting clamps to the top entry
        assert!((s.density_gain() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn type_change_cuts_same_type_drains() {
        let mut s = WeatherState::default();
        s.apply(WeatherKind::Rain, 1.0, true, 0.0);
        let seq = s.cut_seq;
        // Same type, grade to 0: no cut; the effect drains on the ramp.
        s.apply(WeatherKind::Rain, 0.0, false, 100.0);
        assert_eq!(s.cut_seq, seq);
        assert_eq!(s.effect_kind, WeatherKind::Rain);
        s.resolve(102.0);
        assert!(s.effect_density > 0.5, "mid-drain, still raining");
        // A type change to Fine cuts, and the effect kind flips at once.
        s.apply(WeatherKind::Fine, 0.0, false, 105.0);
        assert_eq!(s.cut_seq, seq + 1);
        assert_eq!(s.effect_kind, WeatherKind::Fine);
        assert_eq!(s.density_for(WeatherKind::Rain), 0.0);
    }

    fn row(kind: u32, scale: f32, texture: Option<&str>) -> WeatherMessage {
        WeatherMessage {
            weather_type: kind,
            grade: 1.0,
            instant: false,
            scale,
            texture: texture.map(String::from),
        }
    }

    /// The texture follows the row and falls back to the type's default (`0x78470d`-`0x784766`).
    #[test]
    fn the_drop_texture_follows_the_row_or_the_types_default() {
        let red = r"textures\Weather\RainDropRed01.blp";
        let mut s = WeatherState::default();
        s.receive(&row(1, 1.0, None), false, 0.0);
        assert_eq!(s.texture, precip::RAIN_TEXTURE);
        s.receive(&row(1, 1.0, Some(red)), true, 1.0);
        assert_eq!(s.texture, red);
        // A row naming none keeps it while the type stays.
        s.receive(&row(1, 1.0, None), true, 2.0);
        assert_eq!(s.texture, red);
        // A type change forgets it.
        s.receive(&row(2, 1.0, None), true, 3.0);
        assert_eq!(s.texture, precip::SNOW_TEXTURE);
        s.receive(&row(1, 1.0, None), true, 4.0);
        assert_eq!(s.texture, precip::RAIN_TEXTURE);
        s.receive(&row(1, 1.0, Some(red)), true, 5.0);
        s.receive(&row(0, 1.0, None), true, 6.0);
        assert_eq!(s.texture, "");
        s.receive(&row(1, 1.0, None), true, 7.0);
        assert_eq!(s.texture, precip::RAIN_TEXTURE);
    }

    /// The light takes density times scale, and the scale ramps over 20 s for a whole unit
    /// (`0x7849c9`-`0x784a01`).
    #[test]
    fn the_storm_light_follows_the_density_times_the_scale() {
        let mut s = WeatherState::default();
        // With no effect running the scale is set at once: a sandstorm row leaves the light alone.
        s.receive(&row(3, 0.0, None), false, 0.0);
        s.resolve(20.0);
        assert_eq!((s.sky_density, s.storm_density), (0.25, 0.0));
        // Over a running effect it ramps, here with the density already full.
        s.receive(&row(1, 1.0, None), true, 100.0);
        s.resolve(110.0);
        assert!((storm_blend(s.storm_density) - 0.5).abs() < 0.01);
        s.resolve(120.1);
        assert_eq!(storm_blend(s.storm_density), 1.0);
        // Fine weather over it holds the scale, so the light clears with the density.
        s.receive(&row(3, 0.0, None), true, 200.0);
        s.resolve(230.0);
        let clear = WeatherMessage {
            grade: 0.5,
            ..row(0, 1.0, None)
        };
        s.receive(&clear, true, 230.0);
        s.resolve(300.0);
        assert_eq!((s.sky_density, s.storm_density), (0.25, 0.0));
        // An instant update jumps.
        let instant = WeatherMessage {
            instant: true,
            ..row(1, 1.0, None)
        };
        s.receive(&instant, true, 301.0);
        s.resolve(301.0);
        assert_eq!(storm_blend(s.storm_density), 1.0);
    }

    #[test]
    fn storm_blend_clamp() {
        assert_eq!(storm_blend(0.0), 0.0);
        assert!((storm_blend(0.125) - 0.5).abs() < 1e-6);
        assert_eq!(storm_blend(0.25), 1.0);
        assert_eq!(storm_blend(1.0), 1.0);
    }
}
