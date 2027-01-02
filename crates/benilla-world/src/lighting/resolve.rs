//! The per-frame time-of-day resolve: `Light.dbc` sampled at the camera eye for the game clock
//! (the server's, a debug scrub, or the noon fallback) into [`super::WowLighting`], with the scene
//! fog, the camera-in-WMO interior-fog crossfade and the startup seed.

use bevy::prelude::*;

use crate::dev_state::DebugState;
use crate::terrain_stream::SPAWN_XY;
use crate::view::WorldCamera;
use crate::world_map::CurrentMap;
use benilla_assets::coords::bevy_to_wow;
use benilla_assets::{LockRecover, WorldAssets};
use benilla_formats::{Atmosphere, LightCatalog};

use super::{daynight, quantize_glow, ClockSource, GameClock, LightSampler, WowLighting};

/// The scene-fog stage: the pushed pair `end = min(zone end, farclip)` and `start = frac × end`,
/// unclamped. The storm's negative fraction (Elwynn −0.5) floors the near field at
/// `1 − 1/(1−frac)`, about 33% fog at the eye: the constant storm veil.
fn scene_fog(fog_end_raw: f32, fog_start_frac: f32, farclip: f32) -> (f32, f32) {
    let end = fog_end_raw.min(farclip);
    (fog_start_frac * end, end)
}

/// One committed fog: colour, the start/end pair and the curve's rate.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fog {
    color: [f32; 3],
    start: f32,
    end: f32,
    rate: f32,
}

/// A WMO fog record staged as the reference stages it (`0x7ed1b0`): `end = min(farclip, end)`,
/// `start = end × start_scalar`, rate 1 and the end floored at 30 yd; under the rate law the rate
/// comes off that span, the end moves to the far clip and the start is held at 0.
fn wmo_fog_settings(s: &crate::wmo_portal::WmoFogTarget, law: benilla_formats::FogLaw) -> Fog {
    let mut end = s.end.min(law.farclip);
    let mut start = s.start_scalar * end;
    let mut rate = 1.0;
    if end < 30.0 {
        end = 30.0;
    }
    if law.rate_law {
        rate = benilla_formats::fog_rate(start, end, law.farclip);
        end = law.farclip;
        if start < 0.0 {
            start = 0.0;
        }
    }
    Fog {
        color: s.color,
        start,
        end,
        rate,
    }
}

/// The camera-in-WMO fog crossfade rate, 0.25/s: 4 s in and 4 s out.
const WMO_FOG_RAMP_PER_SEC: f32 = 0.25;

/// The camera-in-WMO interior crossfade, the reference's interior fog blend, with its fog target
/// staged: in a WMO interior the scene fog, storm veil included, fades toward the building's MFOG
/// fog over 4 s, and the same `t` is the WMO skybox's slot alpha (`crate::skybox` reads
/// [`Self::t`]). The staged fog latches while the camera leaves, so the fade-out starts from the
/// room's fog. A fog-record switch inside a building snaps the staged target; the reference re-arms
/// a lerp there whose semantics are untraced.
#[derive(Resource, Default)]
pub struct WmoCrossfade {
    t: f32,
    staged: Option<crate::wmo_portal::WmoFogTarget>,
}

impl WmoCrossfade {
    /// The crossfade weight this frame, `[0, 1]`.
    pub fn t(&self) -> f32 {
        self.t
    }
    /// Advances the ramp by `dt` toward `target` and returns the committed `scene` fog crossfaded
    /// toward the staged record's ([`wmo_fog_settings`]).
    fn blend(
        &mut self,
        target: Option<crate::wmo_portal::WmoFogTarget>,
        scene: Fog,
        law: benilla_formats::FogLaw,
        dt: f32,
    ) -> Fog {
        if target.is_some() {
            self.staged = target;
        }
        let dir = if target.is_some() { 1.0 } else { -1.0 };
        self.t = (self.t + dir * WMO_FOG_RAMP_PER_SEC * dt).clamp(0.0, 1.0);
        let Some(s) = self.staged else {
            return scene;
        };
        if self.t <= 0.0 {
            self.staged = None;
            return scene;
        }
        let room = wmo_fog_settings(&s, law);
        let k = self.t;
        let mut color = scene.color;
        for (c, w) in color.iter_mut().zip(room.color) {
            *c += (w - *c) * k;
        }
        let mix = |a: f32, b: f32| a + (b - a) * k;
        Fog {
            color,
            start: mix(scene.start, room.start),
            end: mix(scene.end, room.end),
            rate: mix(scene.rate, room.rate),
        }
    }
}

/// Loads `Light.dbc` into the [`LightSampler`] and seeds [`WowLighting`] with spawn-zone noon for
/// frame 0; without client data it stays default.
pub(super) fn setup_lighting(
    mut commands: Commands,
    world_assets: Option<ResMut<WorldAssets>>,
    view: Res<crate::view::ViewDistance>,
) {
    let Some(world_assets) = world_assets else {
        return;
    };
    let mut chain = world_assets.chain.lock_recover();
    let catalog = match LightCatalog::load(&mut chain) {
        Ok(cat) => Some(cat),
        Err(e) => {
            warn!("Light.dbc unavailable, using neutral daytime lighting: {e:#}");
            None
        }
    };
    // Noon (half-minute 1440), clear and dry, on the area-light blend, not the single-sphere
    // `pick_light` of `sample_noon`.
    let atmo = catalog
        .as_ref()
        .map(|c| {
            c.sample_blended(
                0,
                [SPAWN_XY.0, SPAWN_XY.1, 83.5],
                1440,
                false,
                benilla_formats::Submersion::Dry,
                None,
                view.farclip,
            )
        })
        .unwrap_or(Atmosphere::DEFAULT);
    if let Some(cat) = catalog {
        commands.insert_resource(LightSampler(cat));
    }
    info!(
        "Elwynn noon lighting from Light.dbc: sun diffuse {:?}, ambient {:?}",
        atmo.sun_diffuse, atmo.ambient
    );
    let (fog_start, fog_end) = scene_fog(atmo.fog_end, atmo.fog_start_frac, view.farclip);
    commands.insert_resource(WowLighting {
        ambient: atmo.ambient,
        diffuse: atmo.sun_diffuse,
        spec: atmo.sun_color,
        sun_dir: daynight::sun_direction(720.0),
        celestial_dir: daynight::celestial_sun_direction(720.0),
        fog_color: atmo.fog_color,
        fog_start,
        fog_end,
        fog_rate: atmo.fog_rate,
        // The camera starts outdoors, so the interior fog equals the scene's.
        wmo_fog_color: atmo.fog_color,
        wmo_fog_start: fog_start,
        wmo_fog_end: fog_end,
        wmo_fog_rate: atmo.fog_rate,
        sky: atmo.sky,
        water_river: atmo.water_river,
        water_ocean: atmo.water_ocean,
        water_river_alpha: atmo.water_river_alpha,
        water_ocean_alpha: atmo.water_ocean_alpha,
        glow: quantize_glow(atmo.glow),
        sky_warp: daynight::sky_warp(720.0, atmo.highlight_sky),
        sun_disc_scale: daynight::sun_disc_scale(720.0),
        sun_flare_dn: daynight::sun_flare_dn(720.0),
        moon_dir_white: daynight::moon_direction(720.0),
        moon_disc_scale: daynight::moon_disc_scale(720.0),
        moon_flare_dn: daynight::moon_flare_dn(720.0),
        moon_dir_02: daynight::moon02_state(0.5).0, // day 0, noon
        moon02_disc_scale: daynight::moon02_state(0.5).1,
        star_alpha: daynight::star_alpha(720.0),
        sidn_night: daynight::sidn_night_fraction(720.0),
        celestial_tint: atmo.sun_color,
        cloud_density: atmo.cloud_density,
        cloud_colors: atmo.cloud_colors,
        storm_bcc: 0.0,
        cloud_glow_dir: daynight::celestial_sun_direction(720.0), // noon: the sun
        cloud_glow_track: daynight::cloud_glow_track(720.0),
    });
}

pub(super) fn update_time_lighting(
    world_time: Res<super::WorldTime>,
    sampler: Option<Res<LightSampler>>,
    debug: Res<DebugState>,
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    current_map: Option<Res<CurrentMap>>,
    eye_liquid: crate::liquid::EyeLiquid,
    viewer: Res<crate::view::Viewer>,
    weather: Option<Res<crate::weather::WeatherState>>,
    view: Res<crate::view::ViewDistance>,
    time: Res<Time>,
    wmo_fog: Res<crate::wmo_portal::CameraWmoFog>,
    mut wmo_ramp: ResMut<WmoCrossfade>,
    mut clock: ResMut<GameClock>,
    mut lighting: ResMut<WowLighting>,
    mut overrides: ResMut<super::LightOverrides>,
    // The last minute each debug dump printed: the atmosphere, then the fog.
    mut last_dumps: Local<(Option<u32>, Option<u32>)>,
) {
    let (last_dump, last_fog_dump) = &mut *last_dumps;
    // `minute` drives the `Light.dbc` sample, the clock and the log; the fractional `minute_f`
    // drives the celestial positions and curves, which would otherwise step once per game minute.
    let (minute, minute_f, source) = if debug.lighting.follow_server_time {
        if world_time.live {
            (world_time.minute, world_time.minute_f, ClockSource::Server)
        } else {
            (
                world_time.minute,
                world_time.minute_f,
                ClockSource::Fallback,
            )
        }
    } else {
        let m = debug.lighting.manual_minute.min(1439);
        (m, m as f32, ClockSource::Manual)
    };
    // moon02's phase clock: the continuous day count, or under the manual scrub the day fraction.
    let day_f: f64 = match debug.lighting.follow_server_time {
        true => world_time.day,
        false => debug.lighting.manual_minute.min(1439) as f64 / 1440.0,
    };
    clock.minute = minute;
    clock.source = source;

    // The area-light blend samples the camera eye, not the character, every frame, as the reference
    // does (the blend reads `DNState+0x18`, stamped from the camera eye). No temporal
    // smoothing, only the blend's spatial falloff; the spawn point stands in until the camera
    // exists.
    let wow_pos = match cam.single() {
        Ok(t) => bevy_to_wow(t.translation()),
        Err(_) => [SPAWN_XY.0, SPAWN_XY.1, 83.5],
    };
    // The map must be the current continent: `Light.dbc` spheres are filtered by continent, and
    // the wrong map falls back to the other continent's global light.
    let map = current_map.as_ref().map_or(0, |m| m.0);
    // Submerged, the liquid's `LightID` row or the underwater `LightParams` slot replaces the
    // atmosphere for every consumer; the reference draws no overlay.
    let submerged = eye_liquid.submersion();
    // The storm blend: `bcc = min(1, density·4)` lerps the storm `LightParams` over the clear one,
    // every band at once; a zone without one falls back to its clear param.
    let storm = weather
        .as_ref()
        .map_or(0.0, |w| crate::weather::storm_blend(w.storm_density));
    // The server's overrides, each fade advanced as the blend pass advances it (`0x7f1360`).
    if overrides.needs_tick(map) {
        overrides.tick(map, time.delta_secs() * 1000.0);
    }
    let live = overrides.current();
    let atmo = sampler
        .as_ref()
        .map(|s| {
            let blend = |stormy| {
                s.0.sample_blended_with(
                    map,
                    wow_pos,
                    minute * 2,
                    stormy,
                    submerged,
                    viewer.light_slot,
                    view.farclip,
                    &live,
                    eye_liquid.light(),
                )
            };
            let clear = blend(false);
            if storm > 0.0 {
                let stormy = blend(true);
                clear.lerp(&stormy, storm)
            } else {
                clear
            }
        })
        .unwrap_or(Atmosphere::DEFAULT);
    let sun_dir = daynight::sun_direction(minute_f);
    let celestial_dir = daynight::celestial_sun_direction(minute_f);

    // Elwynn commits 125/500 clear and −139/278 at full storm: the negative start is the near veil,
    // and the short storm end whites out the middle distance.
    let (fog_start, fog_end) = scene_fog(atmo.fog_end, atmo.fog_start_frac, view.farclip);
    let law = benilla_formats::FogLaw::for_map(map, view.farclip);
    let scene = Fog {
        color: atmo.fog_color,
        start: fog_start,
        end: fog_end,
        rate: atmo.fog_rate,
    };
    // The interior crossfade is its own triple; the scene fog stays untouched. Submerged, the
    // underwater param owns the fog and the ramp is bypassed, as the reference snaps it for magma
    // and slime inside an MFOG interior; the reference's MFOG underwater block (`+0x24`, flags
    // 0x100/0x10) is not applied. 12340's camera fog query (`0x77fb90`) returns "not inside" while
    // `PLAYER_FLAGS` has 0x10 (ghost), so a ghost never enters the interior MFOG.
    let wmo_target = if viewer.ghost { None } else { wmo_fog.0 };
    let mut room = if submerged.any() {
        scene
    } else {
        wmo_ramp.blend(wmo_target, scene, law, time.delta_secs())
    };
    // With the camera in liquid the rate law doubles both rates (`0x7f16f0`).
    let mut fog_rate = scene.rate;
    if law.rate_law && submerged.any() {
        fog_rate *= 2.0;
        room.rate *= 2.0;
    }
    let moon02 = daynight::moon02_state(day_f);
    let resolved = WowLighting {
        ambient: atmo.ambient,
        diffuse: atmo.sun_diffuse,
        spec: atmo.sun_color, // row 9, the specular colour
        sun_dir,
        celestial_dir,
        fog_color: atmo.fog_color,
        fog_start,
        fog_end,
        fog_rate,
        wmo_fog_color: room.color,
        wmo_fog_start: room.start,
        wmo_fog_end: room.end,
        wmo_fog_rate: room.rate,
        sky: atmo.sky,
        // Area-blended like every band (merges all 18 colour rows): a single-sphere pick snaps the
        // tint where a sphere's weight reaches zero.
        water_river: atmo.water_river,
        water_ocean: atmo.water_ocean,
        water_river_alpha: atmo.water_river_alpha,
        water_ocean_alpha: atmo.water_ocean_alpha,
        glow: quantize_glow(atmo.glow),
        sky_warp: daynight::sky_warp(minute_f, atmo.highlight_sky),
        sun_disc_scale: daynight::sun_disc_scale(minute_f),
        sun_flare_dn: daynight::sun_flare_dn(minute_f),
        moon_dir_white: daynight::moon_direction(minute_f),
        moon_disc_scale: daynight::moon_disc_scale(minute_f),
        moon_flare_dn: daynight::moon_flare_dn(minute_f),
        moon_dir_02: moon02.0,
        moon02_disc_scale: moon02.1,
        star_alpha: daynight::star_alpha(minute_f),
        sidn_night: daynight::sidn_night_fraction(minute_f),
        celestial_tint: atmo.sun_color,
        cloud_density: atmo.cloud_density,
        cloud_colors: atmo.cloud_colors,
        // The one `bcc` that also weighted the storm blend above.
        storm_bcc: storm,
        // The sun by day, the white moon by night.
        cloud_glow_dir: if daynight::cloud_glow_is_sun(minute_f) {
            celestial_dir
        } else {
            daynight::moon_direction(minute_f)
        },
        cloud_glow_track: daynight::cloud_glow_track(minute_f),
    };
    // Assigned only on a change: the deref marks the resource changed, and readers gate on that.
    if *lighting != resolved {
        *lighting = resolved;
    }
    // `WOW_FOG_DUMP=1` prints the committed scene and interior fog and the ramp `t` once a second;
    // `=frame` prints every frame, which a target flipping frame to frame needs.
    static FOG_DUMP: std::sync::OnceLock<Option<std::ffi::OsString>> = std::sync::OnceLock::new();
    if let Some(mode) = FOG_DUMP.get_or_init(|| std::env::var_os("WOW_FOG_DUMP")) {
        let sec = (mode.as_os_str() != "frame").then(|| time.elapsed_secs() as u32);
        if sec.is_none() || *last_fog_dump != sec {
            *last_fog_dump = sec;
            let b = |c: [f32; 3]| c.map(|v| (v * 255.0).round() as i32);
            eprintln!(
                "[fog] t {:.2} target {:?} scene {:?} {:.0}/{:.0} rate {:.2} interior {:?} {:.0}/{:.0} rate {:.2}",
                wmo_ramp.t,
                wmo_target,
                b(resolved.fog_color),
                resolved.fog_start,
                resolved.fog_end,
                resolved.fog_rate,
                b(resolved.wmo_fog_color),
                resolved.wmo_fog_start,
                resolved.wmo_fog_end,
                resolved.wmo_fog_rate,
            );
        }
    }
    // `WOW_LIGHT_DUMP=1` prints the resolved light once per game minute, led by the map and eye
    // position it sampled, which `benilla-extract lightblend <map> <x> <y> <z> <minute>` replays
    // offline; `=frame` prints every frame, for anything positional.
    static LIGHT_DUMP: std::sync::OnceLock<Option<std::ffi::OsString>> = std::sync::OnceLock::new();
    if let Some(mode) = LIGHT_DUMP.get_or_init(|| std::env::var_os("WOW_LIGHT_DUMP")) {
        let key = (mode.as_os_str() != "frame").then_some(minute);
        if key.is_some() && *last_dump == key {
            return;
        }
        *last_dump = key;
        let b = |c: [f32; 3]| [c[0] * 255.0, c[1] * 255.0, c[2] * 255.0].map(|v| v.round() as i32);
        eprintln!(
            "[light] map {map} at ({:.1}, {:.1}, {:.1}) minute {minute} ({source:?}) ambient {:?} diffuse {:?} spec {:?} sun_dir {:.3} fog {:?} start/end {:.0}/{:.0} submersion {submerged:?} liquid_light {}",
            wow_pos[0],
            wow_pos[1],
            wow_pos[2],
            b(resolved.ambient),
            b(resolved.diffuse),
            b(resolved.spec),
            resolved.sun_dir,
            b(resolved.fog_color),
            resolved.fog_start,
            resolved.fog_end,
            eye_liquid.light(),
        );
    }
}

/// The clear colour is the row-7 fog colour, so a fully fogged texel at the far plane meets the
/// void behind it without a seam. In a room with no exterior portal view it is the room's own fog
/// (`0x79a870`), which nothing covers there.
pub(super) fn apply_sky_backdrop(
    lighting: Option<Res<WowLighting>>,
    portals: Res<crate::wmo_portal::ScenePortalViews>,
    mut clear: ResMut<ClearColor>,
    mut last: Local<Option<[f32; 3]>>,
) {
    let Some(l) = lighting else {
        return;
    };
    let color = if portals.sky() {
        l.fog_color
    } else {
        l.wmo_fog_color
    };
    if *last == Some(color) {
        return;
    }
    *last = Some(color);
    // The buffer holds gamma bytes, so the clear writes the DBC value raw (`linear_rgb` converts
    // nothing); the frame's one decode is the FFXGlow combine.
    clear.0 = Color::linear_rgb(color[0], color[1], color[2]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wmo_portal::WmoFogTarget;
    use benilla_formats::FogLaw;

    /// The old world's law at `farclip`: linear, rate 1.
    fn old_world(farclip: f32) -> FogLaw {
        FogLaw::for_map(0, farclip)
    }

    fn fog(color: [f32; 3], start: f32, end: f32) -> Fog {
        Fog {
            color,
            start,
            end,
            rate: 1.0,
        }
    }

    /// The 4 s crossfade (0.25/s): the staged fog latches on exit and releases at 0.
    #[test]
    fn wmo_fog_ramp_fades_in_and_out_over_four_seconds() {
        let mut ramp = WmoCrossfade::default();
        let target = WmoFogTarget {
            color: [1.0, 0.5, 0.0],
            end: 194.4,
            start_scalar: 0.25,
        };
        let scene = fog([0.2, 0.2, 0.2], -139.0, 278.0);
        let law = old_world(1100.0);
        // 2 s in: the end is midway between the storm's 278 and the room's 194.4.
        let f = ramp.blend(Some(target), scene, law, 2.0);
        assert!((ramp.t - 0.5).abs() < 1e-6);
        assert!((f.end - (278.0 + (194.4 - 278.0) * 0.5)).abs() < 1e-3);
        // 4 s in: the room's fog alone, start = end × scalar.
        let f = ramp.blend(Some(target), scene, law, 2.0);
        assert!((f.end - 194.4).abs() < 1e-3);
        assert!((f.start - 194.4 * 0.25).abs() < 1e-3);
        assert!((f.color[0] - 1.0).abs() < 1e-6);
        assert_eq!(f.rate, 1.0);
        // 2 s out with no target: the latched room fog still blends at half weight.
        let f = ramp.blend(None, scene, law, 2.0);
        assert!((ramp.t - 0.5).abs() < 1e-6);
        assert!((f.end - (278.0 + (194.4 - 278.0) * 0.5)).abs() < 1e-3);
        // 4 s out: the scene fog verbatim.
        assert_eq!(ramp.blend(None, scene, law, 2.0), scene);
        assert_eq!(ramp.blend(None, scene, law, 2.0), scene);
        assert!(ramp.staged.is_none(), "latch releases at t = 0");
    }

    /// A record end past the farclip commits the farclip, and the start scales off the clamped end.
    #[test]
    fn wmo_fog_staging_clamps_end_to_farclip() {
        let mut ramp = WmoCrossfade::default();
        let target = WmoFogTarget {
            color: [1.0; 3],
            end: 444.4,
            start_scalar: 0.25,
        };
        let f = ramp.blend(
            Some(target),
            fog([0.0; 3], 0.0, 200.0),
            old_world(300.0),
            4.0,
        );
        assert!((f.end - 300.0).abs() < 1e-4);
        assert!((f.start - 75.0).abs() < 1e-4);
    }

    /// `0x7ed1b0`: the end floors at 30 yd after the start is taken; from map 530 the rate comes
    /// off that span, the end moves to the far clip and a negative start is held at 0.
    #[test]
    fn wmo_fog_staging_takes_the_floor_and_the_rate_law() {
        let short = WmoFogTarget {
            color: [1.0; 3],
            end: 20.0,
            start_scalar: 0.5,
        };
        let f = wmo_fog_settings(&short, old_world(777.0));
        assert_eq!((f.start, f.end, f.rate), (10.0, 30.0, 1.0));
        let room = WmoFogTarget {
            color: [1.0; 3],
            end: 150.0,
            start_scalar: -0.5,
        };
        let f = wmo_fog_settings(&room, FogLaw::for_map(530, 1277.0));
        assert_eq!(f.rate, benilla_formats::fog_rate(-75.0, 150.0, 1277.0));
        assert_eq!((f.start, f.end), (0.0, 1277.0));
    }

    /// `0x77fb90`: a ghost viewer inside an MFOG room keeps the scene fog (target empty, ramp stays
    /// at 0), while an alive viewer in the same room fades toward the room's MFOG.
    #[test]
    fn ghost_viewer_suppresses_interior_wmo_fog() {
        use std::time::Duration;
        let room_fog = WmoFogTarget {
            color: [0.9, 0.2, 0.1],
            end: 80.0,
            start_scalar: 0.25,
        };
        let mut app = App::new();
        app.init_resource::<super::super::WorldTime>()
            .init_resource::<DebugState>()
            .init_resource::<crate::liquid::Underwater>()
            .init_resource::<crate::view::Viewer>()
            .init_resource::<crate::view::ViewDistance>()
            .init_resource::<Time>()
            .insert_resource(crate::wmo_portal::CameraWmoFog(Some(room_fog)))
            .init_resource::<WmoCrossfade>()
            .init_resource::<GameClock>()
            .init_resource::<WowLighting>()
            .init_resource::<super::super::LightOverrides>()
            .add_systems(Update, update_time_lighting);

        // Ghost inside an MFOG room: ramp stays at 0 and interior fog equals scene fog.
        app.world_mut().resource_mut::<crate::view::Viewer>().ghost = true;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(4));
        app.update();
        {
            let lighting = app.world().resource::<WowLighting>();
            let ramp = app.world().resource::<WmoCrossfade>();
            assert_eq!(
                ramp.t(),
                0.0,
                "ghost must not advance the interior fog ramp"
            );
            assert_eq!(lighting.wmo_fog_color, lighting.fog_color);
            assert_eq!(lighting.wmo_fog_start, lighting.fog_start);
            assert_eq!(lighting.wmo_fog_end, lighting.fog_end);
        }

        // Alive in the same MFOG room: ramp advances to 1 and commits the room's MFOG.
        app.world_mut().resource_mut::<crate::view::Viewer>().ghost = false;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(4));
        app.update();
        {
            let lighting = app.world().resource::<WowLighting>();
            let ramp = app.world().resource::<WmoCrossfade>();
            assert!((ramp.t() - 1.0).abs() < 1e-6);
            for (got, want) in lighting.wmo_fog_color.iter().zip(room_fog.color) {
                assert!((got - want).abs() < 1e-5, "got {got}, want {want}");
            }
            assert!((lighting.wmo_fog_end - room_fog.end).abs() < 1e-4);
            assert!((lighting.wmo_fog_start - room_fog.end * room_fog.start_scalar).abs() < 1e-4);
        }

        // Turning ghost while indoors crossfades back to the scene fog.
        app.world_mut().resource_mut::<crate::view::Viewer>().ghost = true;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs(4));
        app.update();
        {
            let lighting = app.world().resource::<WowLighting>();
            let ramp = app.world().resource::<WmoCrossfade>();
            assert_eq!(ramp.t(), 0.0);
            assert_eq!(lighting.wmo_fog_color, lighting.fog_color);
            assert_eq!(lighting.wmo_fog_end, lighting.fog_end);
        }
    }

    /// The world is lit by the screen effect's slot, not by the ghost flag (`0x7f345a`): a ghost in
    /// an arena has no row, and a row's slot needs no ghost.
    #[test]
    fn the_light_follows_the_slot_and_not_the_ghost_flag() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::Chain::open(&data).expect("open the patch chain");
        let mut app = App::new();
        app.init_resource::<super::super::WorldTime>()
            .init_resource::<DebugState>()
            .init_resource::<crate::liquid::Underwater>()
            .init_resource::<crate::view::Viewer>()
            .init_resource::<crate::view::ViewDistance>()
            .init_resource::<Time>()
            .init_resource::<crate::wmo_portal::CameraWmoFog>()
            .init_resource::<WmoCrossfade>()
            .init_resource::<GameClock>()
            .init_resource::<WowLighting>()
            .init_resource::<super::super::LightOverrides>()
            .insert_resource(LightSampler(
                benilla_formats::LightCatalog::load(&mut chain).expect("load the lights"),
            ))
            .add_systems(Update, update_time_lighting);
        let mut lit = |ghost, light_slot| {
            app.insert_resource(crate::view::Viewer {
                ghost,
                light_slot,
                ..default()
            });
            app.update();
            let l = app.world().resource::<WowLighting>();
            (l.ambient, l.fog_color, l.sky, l.glow)
        };
        let plain = lit(false, None);
        assert_eq!(lit(true, None), plain, "the ghost flag alone");
        let death = lit(false, Some(4));
        assert_ne!((death.0, death.1, death.2), (plain.0, plain.1, plain.2));
        assert_eq!(death.3, plain.3, "the blend's glow stands");
        assert_eq!(lit(true, Some(4)), death);
        assert_eq!(lit(false, None), plain, "off at once");
    }

    /// Under a lake, an ocean or a `LightID` liquid, in a storm, the resolved light is that liquid's
    /// own sample at the eye: no darkening with depth (`0x7f3350`), no storm blend over a `LightID`
    /// row (`0x7f3331`).
    #[test]
    fn a_liquid_lights_the_eye_without_depth_darkening() {
        use crate::liquid::{LiquidSource, WaterChunkInfo};
        use benilla_assets::coords::wow_to_bevy;
        use benilla_formats::{LiquidKind, Submersion};

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::Chain::open(&data).expect("open the patch chain");
        let catalog = benilla_formats::LightCatalog::load(&mut chain).expect("load the lights");
        // A surface at 0, so the deep eye is under sea level too.
        let [x, y, surface] = [-9464.0_f32, 62.0, 0.0];

        for (kind, light_id) in [
            (LiquidKind::Still, 0),
            (LiquidKind::Ocean, 0),
            (LiquidKind::Magma, 6),
        ] {
            let mut storm = crate::weather::WeatherState::default();
            storm.storm_density = 1.0;
            let mut app = App::new();
            app.init_resource::<super::super::WorldTime>()
                .init_resource::<DebugState>()
                .init_resource::<crate::liquid::Underwater>()
                .init_resource::<crate::liquid::SubmergedEye>()
                .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
                .init_resource::<crate::view::Viewer>()
                .init_resource::<crate::view::ViewDistance>()
                .init_resource::<Time>()
                .init_resource::<crate::wmo_portal::CameraWmoFog>()
                .init_resource::<WmoCrossfade>()
                .init_resource::<GameClock>()
                .init_resource::<WowLighting>()
                .init_resource::<super::super::LightOverrides>()
                .insert_resource(storm)
                .insert_resource(LightSampler(
                    benilla_formats::LightCatalog::load(&mut chain).expect("load the lights"),
                ))
                .add_systems(
                    Update,
                    (crate::liquid::detect_submersion, update_time_lighting).chain(),
                );
            let corners = [[-9.0, -9.0], [9.0, -9.0], [-9.0, 9.0], [9.0, 9.0]];
            let mut water = WaterChunkInfo::new(
                LiquidSource::AdtChunk,
                kind,
                [2, 2],
                corners.map(|[dx, dy]| [x + dx, y + dy, surface]).to_vec(),
                vec![true],
            );
            water.light_id = light_id;
            app.world_mut().spawn(water);
            let camera = app
                .world_mut()
                .spawn((WorldCamera, Projection::default()))
                .id();

            for depth in [1.0, 25.0] {
                let eye = [x, y, surface - depth];
                let at = Transform::from_translation(wow_to_bevy(eye));
                app.world_mut()
                    .entity_mut(camera)
                    .insert((at, GlobalTransform::from(at)));
                app.update();
                let submersion = match kind {
                    LiquidKind::Magma => Submersion::Magma,
                    _ => Submersion::Water,
                };
                let farclip = app.world().resource::<crate::view::ViewDistance>().farclip;
                let want = catalog.sample_blended_with(
                    0,
                    eye,
                    1440,
                    // A `LightID` row is the same clear or storm; plain water is the full storm.
                    true,
                    submersion,
                    None,
                    farclip,
                    &[],
                    light_id,
                );
                let lighting = app.world().resource::<WowLighting>();
                for i in 0..3 {
                    let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
                    assert!(
                        near(lighting.ambient[i], want.ambient[i])
                            && near(lighting.diffuse[i], want.sun_diffuse[i]),
                        "{kind:?} {depth} yd: {:?}/{:?}, want {:?}/{:?}",
                        lighting.ambient,
                        lighting.diffuse,
                        want.ambient,
                        want.sun_diffuse
                    );
                }
            }
        }
    }
}
