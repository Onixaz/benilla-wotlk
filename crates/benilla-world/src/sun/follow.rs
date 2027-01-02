//! Per-frame placement of the celestial layer: discs, glares and the star dome face the camera at
//! their world directions, tinted by the celestial diffuse. The glares sit on the reference's near
//! sphere (`cam + 12·dir`), clipped per pixel by depth (its `[0.995, 1.0]` slice) and dimmed by the
//! [`FlareGate`] envelope, which takes the disc's visible share from [`super::measure`]. These run
//! after the animate and write `GlobalTransform`, so they place from this frame's camera: a frame
//! of lag is ~1% of the glare's distance.

use bevy::camera::Projection;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::clouds::{occ1_moon, occ1_sun, CloudCoverage};
use crate::dev_state::DebugState;
use crate::lighting::WowLighting;
use crate::view::WorldCamera;

use super::materials::{CelestialMaterial, StarMaterial};
use super::measure::{Disc, GlareProbe, GlareShare, SUN, WHITE_MOON};
use super::{MoonPart, MoonSprite, StarDome, SunPart, SunSprite};

/// Every disc and glare is a unit quad at radius 12, 4.77° per world unit, so a billboard at
/// distance `d` scales by `0.0833 × size × d`.
const SUN_SIZE: f32 = 0.0833;

/// The glares sit on the reference's near sphere, `cam + 12·dir`, in world units, at the sky's far
/// depth pin (`sky_vertex.wgsl`), drawn last ([`crate::sky_order::GLARE_BIAS`]).
const GLARE_DIST: f32 = 12.0;

/// The envelope's linear slew rates per second (`[glare+0x28]`/`[+0x2c]`): the sun rises at 4.0,
/// the moon at 100/33, and both fall at 50/33.
const SUN_FLARE_RISE: f32 = 4.0;
const MOON_FLARE_RISE: f32 = f32::from_bits(0x4041_f07c); // ≈ 3.0303
const FLARE_FALL: f32 = f32::from_bits(0x3fc1_f07c); // ≈ 1.5152

/// A body's sprite rows; every disc and glare rides [`CelestialMaterial`].
type BodySprites<'w, 's, T> = Query<
    'w,
    's,
    (
        &'static mut Transform,
        &'static mut GlobalTransform,
        &'static T,
        &'static MeshMaterial3d<CelestialMaterial>,
    ),
    // Statically disjoint from the camera query in the same system (both touch GlobalTransform).
    crate::view::SceneObject,
>;

/// The lens flare's view lerp, growing as the view swings onto the body.
fn view_lerp(cam_forward: Vec3, to_body: Vec3) -> f32 {
    ((cam_forward.dot(to_body) - 0.7) / 0.3).clamp(0.0, 1.0)
}

/// One step of the `[glare+0x30]` slew toward `target`.
fn flare_slew(current: f32, target: f32, rise: f32, fall: f32, dt: f32) -> f32 {
    current + (target - current).clamp(-fall * dt, rise * dt)
}

/// The disc quad's bottom and top edges in sin-elevation, `elevation ∓ atan(size / 2)`, for the
/// shader's per-vertex fade; `size` is the quad's scale over its distance.
pub(super) fn disc_span(dir_y: f32, size: f32) -> Vec4 {
    let elev = dir_y.clamp(-1.0, 1.0).asin();
    let half = (0.5 * size).atan();
    Vec4::new((elev - half).sin(), (elev + half).sin(), 0.0, 0.0)
}

/// A [`disc_span`] in 1/4096 sin-elevation steps, so its drift does not defeat the write gate.
fn quant_span(v: Vec4) -> Vec4 {
    Vec4::new(
        benilla_assets::quantize(v.x, 4096.0),
        benilla_assets::quantize(v.y, 4096.0),
        v.z,
        v.w,
    )
}

/// The flare envelope, the reference's `[glare+0x30]`, seeded at 0 like its `.bss` and slewed
/// toward dnCurve × cloud cover `occ1` × the disc's visible share, indoors as out (`0x7ef6e0` asks
/// about no room); a 0 target skips the measure (`0x7ef805`). Nothing dims a body below the horizon
/// by itself: what covers it there is the ground, and water writes no depth. Not modelled: the
/// reference's `occ2` and lens-flare-slot gate `1−V`, both 1.0 outdoors without scene-light flares.
#[derive(SystemParam)]
pub(super) struct FlareGate<'w, 's> {
    time: Res<'w, Time>,
    /// For the glare's own submersion fade: its pass is outside the sky pass that the reference
    /// skips underwater.
    submerged: Res<'w, crate::liquid::SubmergedEye>,
    /// The cloud coverage `occ1` samples; as in the reference, the visible clouds draw from it too.
    clouds: Res<'w, CloudCoverage>,
    /// The skies' glare fade: the target takes `1 − w` of the strongest sky (`0x7ef6e0`).
    skybox: Res<'w, crate::skybox::SkyboxWeight>,
    probe: ResMut<'w, GlareProbe>,
    share: Res<'w, GlareShare>,
    env: Local<'s, f32>,
}

/// The glares' submersion fade, a 10-yard ramp on `liquidSurfaceHeight − probeZ`, reached through
/// vtable slot 4; the discs have none, as their whole sky pass is skipped.
fn submersion_glare_fade(depth: f32) -> f32 {
    1.0 - (depth * 0.1).clamp(0.0, 1.0)
}

/// The weather alpha seed: with `bcc > 0` the recompute writes `floor(255·(1−bcc))` over all five
/// body alpha bytes, moon02's included; clear weather leaves them alone.
fn celestial_alpha_seed(bcc: f32) -> Option<f32> {
    (bcc > 0.0).then(|| (255.0 * (1.0 - bcc.min(1.0))).floor() / 255.0)
}

impl FlareGate<'_, '_> {
    /// The envelope of `body`'s glare, its disc the quad `size` wide at unit distance along `dir`.
    /// The submersion fade is inside the slew, so surfacing ramps the glare back in: the target
    /// `[glare+0x34]` takes it, before the limiter reads it.
    fn envelope(
        &mut self,
        body: usize,
        dir: Vec3,
        dn: f32,
        occ1: f32,
        size: f32,
        rise: f32,
    ) -> f32 {
        let base = dn
            * occ1
            * submersion_glare_fade(self.submerged.depth)
            * (1.0 - self.skybox.glare_weight());
        let disc = (base > 0.0).then_some(Disc {
            dir,
            half: 0.5 * size,
        });
        if self.probe.0[body] != disc {
            self.probe.0[body] = disc;
        }
        let target = if disc.is_some() {
            base * self.share.0[body]
        } else {
            0.0
        };
        *self.env = flare_slew(*self.env, target, rise, FLARE_FALL, self.time.delta_secs());
        *self.env
    }
}

/// Place the sun's disc and glare, tinted by the broadcast. The disc is the unit quad × the day
/// curve (1× at midday); the glare is the reference's flare, `lerp(3, 20, f)` units at
/// `lerp(0.5, 1, f)` × the envelope, a day flare (07:30 to 19:30).
pub(super) fn follow_sun(
    cam: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    light: Res<WowLighting>,
    debug: Res<DebugState>,
    mut gate: FlareGate,
    mut mats: ResMut<Assets<CelestialMaterial>>,
    mut sprites: BodySprites<SunSprite>,
) {
    let Some((cam_gt, proj)) = cam.iter().next() else {
        return;
    };
    // The visible sun, which rises and sets, not the near-fixed lighting sun.
    let to_light = light.celestial_dir.normalize_or_zero();
    if to_light == Vec3::ZERO {
        return;
    }
    let far = match proj {
        Projection::Perspective(p) => p.far,
        _ => 3000.0,
    };
    let dist = far * 0.85; // inside the far plane; occlusion is the far-depth pin
    let cam_pos = cam_gt.translation();
    // Billboard: the quad's +Z normal faces back toward the camera (= −to_light).
    let rot = Quat::from_rotation_arc(Vec3::Z, -to_light);
    let hidden = debug.lighting.disable_sky_dome; // part of the sky, hidden with the dome
    let f = view_lerp(*cam_gt.forward(), to_light);
    // Byte-quantized like the reference's colour lanes, so the write gates fire on visible change.
    let tint = benilla_assets::quant255(light.celestial_tint);
    let seed = celestial_alpha_seed(light.storm_bcc);
    // occ1: the cloud cover at the glare point, `cam + 12·dir`, dims the flare.
    let occ1 = occ1_sun(gate.clouds.coverage(to_light * GLARE_DIST));
    // The measure covers the disc's own quad.
    let env30 = gate.envelope(
        SUN,
        to_light,
        light.sun_flare_dn,
        occ1,
        SUN_SIZE * light.sun_disc_scale,
        SUN_FLARE_RISE,
    );
    for (mut tf, mut gt, sprite, mat) in &mut sprites {
        tf.rotation = rot;
        match sprite.part {
            SunPart::Disc => {
                tf.translation = cam_pos + to_light * dist;
                let size = if hidden {
                    0.0
                } else {
                    SUN_SIZE * light.sun_disc_scale
                };
                tf.scale = Vec3::splat(size * dist);
                let color = Color::srgb(tint[0], tint[1], tint[2]);
                let span = quant_span(disc_span(to_light.y, size));
                // Above-band opacity: the 0xFF broadcast, or the weather seed.
                let fade_w = benilla_assets::quantize(seed.unwrap_or(1.0), 255.0);
                benilla_assets::write_gated(
                    &mut mats,
                    &mat.0,
                    |m| {
                        m.base.base_color != color
                            || m.extension.span != span
                            || m.extension.fade.w != fade_w
                    },
                    |m| {
                        m.base.base_color = color;
                        m.extension.span = span;
                        m.extension.fade.w = fade_w;
                    },
                );
            }
            SunPart::Glare => {
                tf.translation = cam_pos + to_light * GLARE_DIST;
                // `lerp(3, 20, f)` world units.
                let units = 3.0 + 17.0 * f;
                tf.scale = Vec3::splat(if hidden { 0.0 } else { units });
                // Alpha is `lerp(0.5, 1, f)` (`[glare+0x9c]`) × the envelope × the weather seed,
                // the reference's `[+0x1b] = floor(255·lerp·[+0x30])` on the seed byte.
                let env =
                    benilla_assets::quantize((0.5 + 0.5 * f) * env30 * seed.unwrap_or(1.0), 255.0);
                let color = Color::srgba(tint[0], tint[1], tint[2], env);
                benilla_assets::write_gated(
                    &mut mats,
                    &mat.0,
                    |m| m.base.base_color != color,
                    |m| m.base.base_color = color,
                );
            }
        }
        // Past the animate, so the direct global write is what renders.
        *gt = GlobalTransform::from(*tf);
    }
}

/// Place the white moon (azimuth 45°) and its glare, tinted by the same broadcast, and moon02. The
/// disc is the unit quad × 1.75 × the size curve (1× overhead); the glare is 2.0 × that curve at
/// `lerp(0.1, 1, f)` × the envelope, dark until 22:45.
pub(super) fn follow_moons(
    cam: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    light: Res<WowLighting>,
    debug: Res<DebugState>,
    mut gate: FlareGate,
    mut mats: ResMut<Assets<CelestialMaterial>>,
    mut sprites: BodySprites<MoonSprite>,
) {
    let Some((cam_gt, proj)) = cam.iter().next() else {
        return;
    };
    let far = match proj {
        Projection::Perspective(p) => p.far,
        _ => 3000.0,
    };
    let dist = far * 0.85;
    let cam_pos = cam_gt.translation();
    let hidden = debug.lighting.disable_sky_dome;
    let tint = benilla_assets::quant255(light.celestial_tint);
    let seed = celestial_alpha_seed(light.storm_bcc);
    // One envelope, along the white moon's ray, the only glare; its dnCurve is 0 until 22:45.
    let to_white = light.moon_dir_white.normalize_or_zero();
    let env30 = if to_white == Vec3::ZERO {
        0.0
    } else {
        // occ1: the tent `1−|2(R−0.5)|`, 0 in clear sky and under full cover, peaking on a wisp.
        let occ1 = occ1_moon(gate.clouds.coverage(to_white * GLARE_DIST));
        // The measure covers the white moon's own disc quad.
        gate.envelope(
            WHITE_MOON,
            to_white,
            light.moon_flare_dn,
            occ1,
            SUN_SIZE * 1.75 * light.moon_disc_scale,
            MOON_FLARE_RISE,
        )
    };
    for (mut tf, mut gt, moon, mat) in &mut sprites {
        // moon02 rides its own phase-precessed bearing; the disc and glare share the white moon's.
        let to_moon = match moon.part {
            MoonPart::Moon02 => light.moon_dir_02.normalize_or_zero(),
            _ => to_white,
        };
        if to_moon == Vec3::ZERO {
            continue;
        }
        tf.rotation = Quat::from_rotation_arc(Vec3::Z, -to_moon);
        match moon.part {
            MoonPart::Disc => {
                tf.translation = cam_pos + to_moon * dist;
                let size = if hidden {
                    0.0
                } else {
                    SUN_SIZE * 1.75 * light.moon_disc_scale
                };
                tf.scale = Vec3::splat(size * dist);
                let color = Color::srgb(tint[0], tint[1], tint[2]);
                let span = quant_span(disc_span(to_moon.y, size));
                let fade_w = benilla_assets::quantize(seed.unwrap_or(1.0), 255.0);
                benilla_assets::write_gated(
                    &mut mats,
                    &mat.0,
                    |m| {
                        m.base.base_color != color
                            || m.extension.span != span
                            || m.extension.fade.w != fade_w
                    },
                    |m| {
                        m.base.base_color = color;
                        m.extension.span = span;
                        m.extension.fade.w = fade_w;
                    },
                );
            }
            MoonPart::Moon02 => {
                // Base ×1.0 on its own phase clock. Its colour is never written, black at alpha 0,
                // but the weather seed lands on its alpha byte, a faint dark disc; the span still
                // drives its wedge in the horizon band.
                tf.translation = cam_pos + to_moon * dist;
                let size = if hidden {
                    0.0
                } else {
                    SUN_SIZE * light.moon02_disc_scale
                };
                tf.scale = Vec3::splat(size * dist);
                let span = quant_span(disc_span(to_moon.y, size));
                let fade_w = benilla_assets::quantize(seed.unwrap_or(0.0), 255.0);
                benilla_assets::write_gated(
                    &mut mats,
                    &mat.0,
                    |m| m.extension.span != span || m.extension.fade.w != fade_w,
                    |m| {
                        m.extension.span = span;
                        m.extension.fade.w = fade_w;
                    },
                );
            }
            MoonPart::Glare => {
                // `2.0 × the size curve` at both lerp ends, whatever `f`.
                tf.translation = cam_pos + to_moon * GLARE_DIST;
                let size = if hidden {
                    0.0
                } else {
                    2.0 * light.moon_disc_scale
                };
                tf.scale = Vec3::splat(size);
                // `lerp(0.1, 1, f)` × the envelope, the reference's byte shape.
                let f = view_lerp(*cam_gt.forward(), to_moon);
                // × the weather seed on the glare's alpha byte.
                let env =
                    benilla_assets::quantize((0.1 + 0.9 * f) * env30 * seed.unwrap_or(1.0), 255.0);
                let color = Color::srgba(tint[0], tint[1], tint[2], env);
                benilla_assets::write_gated(
                    &mut mats,
                    &mat.0,
                    |m| m.base.base_color != color,
                    |m| m.base.base_color = color,
                );
            }
        }
        // Past the animate, so the direct global write is what renders.
        *gt = GlobalTransform::from(*tf);
    }
}

/// Anchor the star dome and fade it by the model-global byte `trunc(curve·254 + 1)`, the draw
/// skipped below 2, times each patch's [`StarDome::weight`].
pub(super) fn follow_stars(
    cam: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    light: Res<WowLighting>,
    debug: Res<DebugState>,
    mut star_mats: ResMut<Assets<StarMaterial>>,
    mut stars: Query<
        (
            &mut Transform,
            &mut GlobalTransform,
            &MeshMaterial3d<StarMaterial>,
            &StarDome,
        ),
        crate::view::SceneObject,
    >,
) {
    let Some((cam_gt, proj)) = cam.iter().next() else {
        return;
    };
    let far = match proj {
        Projection::Perspective(p) => p.far,
        _ => 3000.0,
    };
    let byte = (light.star_alpha * 254.0 + 1.0).trunc();
    let global = if debug.lighting.disable_sky_dome || byte < 2.0 {
        0.0
    } else {
        byte / 255.0
    };
    let eye = cam_gt.translation();
    let scale = Vec3::splat(far * 0.88);
    for (mut tf, mut gt, mat, dome) in &mut stars {
        if tf.translation != eye || tf.scale != scale {
            tf.translation = eye;
            tf.scale = scale;
            // Past the animate, so the direct global write is what renders.
            *gt = GlobalTransform::from(*tf);
        }
        // The fade × the patch weight, in 1/255 steps, as the reference's vertex alpha is a byte.
        let color = Color::srgba(
            1.0,
            1.0,
            1.0,
            benilla_assets::quantize(global * dome.weight, 255.0),
        );
        benilla_assets::write_gated(
            &mut star_mats,
            &mat.0,
            |m| m.base.base_color != color,
            |m| m.base.base_color = color,
        );
    }
}

#[cfg(test)]
mod glare_fade_tests {
    use super::submersion_glare_fade;

    /// Dry must be the exact identity, or the fade would dim every glare in the game.
    #[test]
    fn the_glare_fades_linearly_over_ten_yards() {
        assert_eq!(submersion_glare_fade(0.0), 1.0, "dry is the exact identity");
        assert_eq!(submersion_glare_fade(5.0), 0.5);
        assert_eq!(submersion_glare_fade(10.0), 0.0);
        assert_eq!(submersion_glare_fade(200.0), 0.0, "clamped, never negative");
        let mut prev = 1.0;
        for i in 1..=10 {
            let f = submersion_glare_fade(i as f32);
            assert!(f <= prev && f >= 0.0);
            assert!((f - (1.0 - i as f32 * 0.1)).abs() < 1e-6);
            prev = f;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev_state::DebugState;
    use crate::wmo_portal::{CameraInteriorClaim, InteriorClaim};

    /// The glare is placed from the moving camera's same-frame pose, under `SunPlugin`'s wiring.
    #[test]
    fn glare_rides_the_same_frame_camera_while_moving() {
        let dir = Vec3::new(0.0, 0.5, -1.0).normalize();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::transform::TransformPlugin));
        app.init_resource::<GlareProbe>();
        app.init_resource::<GlareShare>();
        app.init_resource::<CloudCoverage>();
        app.init_resource::<DebugState>();
        // Dry (depth 0), where the submersion fade is the exact identity.
        app.init_resource::<crate::liquid::SubmergedEye>();
        // No sky: the glare's skybox fade is the identity.
        app.init_resource::<crate::skybox::SkyboxWeight>();
        app.insert_resource(WowLighting {
            moon_dir_white: dir,
            moon_disc_scale: 1.0,
            celestial_tint: [1.0, 1.0, 1.0],
            ..default()
        });
        let mut mats = Assets::<CelestialMaterial>::default();
        let mat = mats.add(CelestialMaterial {
            base: StandardMaterial::default(),
            extension: super::super::materials::CelestialExt::default(),
        });
        app.insert_resource(mats);
        app.world_mut().spawn((
            crate::view::WorldCamera,
            Transform::default(),
            GlobalTransform::default(),
            Projection::Perspective(PerspectiveProjection::default()),
        ));
        let glare = app
            .world_mut()
            .spawn((
                MoonSprite {
                    part: MoonPart::Glare,
                },
                Transform::default(),
                GlobalTransform::default(),
                MeshMaterial3d(mat),
            ))
            .id();
        // The camera mover (stands in for seat_camera): +1 unit along the moon ray per Update.
        app.add_systems(
            Update,
            move |mut q: Query<&mut Transform, With<crate::view::WorldCamera>>| {
                q.single_mut().unwrap().translation += dir * 1.0;
            },
        );
        app.configure_sets(
            PostUpdate,
            crate::billboard::BillboardPlace.after(bevy::transform::TransformSystems::Propagate),
        );
        app.add_systems(
            PostUpdate,
            follow_moons.in_set(crate::billboard::BillboardPlace),
        );
        app.update();
        app.update();
        app.update();
        let cam_now = app
            .world_mut()
            .query_filtered::<&GlobalTransform, With<crate::view::WorldCamera>>()
            .single(app.world())
            .unwrap()
            .translation();
        let glare_pos = app
            .world()
            .entity(glare)
            .get::<GlobalTransform>()
            .unwrap()
            .translation();
        let want = cam_now + dir * GLARE_DIST;
        let err = (glare_pos - want).length();
        assert!(
            err < 1e-4,
            "glare must be placed from the render-frame camera: cam_now {cam_now:?} glare \
             {glare_pos:?} want {want:?} error {err} (the old Update wiring measured exactly 1.0 \
             frame of camera motion here)"
        );
    }

    #[test]
    fn flare_slew_is_asymmetric_linear_and_never_overshoots() {
        // Rising at the sun's 4.0/s: 0.1 s covers exactly 0.4.
        assert!((flare_slew(0.0, 1.0, SUN_FLARE_RISE, FLARE_FALL, 0.1) - 0.4).abs() < 1e-6);
        // Falling is the shared slower 1.5152/s regardless of the rise rate passed.
        let fell = flare_slew(1.0, 0.0, SUN_FLARE_RISE, FLARE_FALL, 0.1);
        assert!((fell - (1.0 - FLARE_FALL * 0.1)).abs() < 1e-6);
        // Never overshoots: a big step lands exactly on the target.
        assert_eq!(flare_slew(0.9, 1.0, SUN_FLARE_RISE, FLARE_FALL, 1.0), 1.0);
        assert_eq!(flare_slew(0.1, 0.0, SUN_FLARE_RISE, FLARE_FALL, 1.0), 0.0);
        // The moon rises slower than the sun (100/33 ≈ 3.03/s vs 4.0/s).
        assert!(MOON_FLARE_RISE < SUN_FLARE_RISE && (MOON_FLARE_RISE - 100.0 / 33.0).abs() < 1e-4);
    }

    /// The sun's envelope after a second of frames over a disc `share` visible, from `room`.
    fn sun_envelope(share: f32, room: Option<InteriorClaim>) -> f32 {
        use bevy::ecs::system::RunSystemOnce;

        #[derive(Resource, Default)]
        struct Env(f32);
        let mut app = App::new();
        app.init_resource::<CloudCoverage>();
        app.init_resource::<crate::liquid::SubmergedEye>();
        app.init_resource::<crate::skybox::SkyboxWeight>();
        app.init_resource::<GlareProbe>();
        app.insert_resource(GlareShare([share, 0.0]));
        app.insert_resource(CameraInteriorClaim(room));
        app.init_resource::<Env>();
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs(1));
        app.insert_resource(time);
        app.world_mut()
            .run_system_once(|mut gate: FlareGate, mut out: ResMut<Env>| {
                out.0 = gate.envelope(SUN, Vec3::Y, 1.0, 1.0, SUN_SIZE, SUN_FLARE_RISE);
            })
            .unwrap();
        app.world().resource::<Env>().0
    }

    #[test]
    fn the_glare_follows_the_visible_share_indoors_as_out() {
        let room = InteriorClaim {
            room: crate::wmo_portal::WmoRoom {
                instance: Entity::PLACEHOLDER,
                group: 0,
            },
            exterior_visible: true,
            moved: None,
        };
        assert_eq!(sun_envelope(0.0, None), 0.0, "a building covers the disc");
        assert_eq!(sun_envelope(1.0, None), 1.0, "open sky");
        assert_eq!(
            sun_envelope(1.0, Some(room)),
            1.0,
            "a room with the sun in its doorway keeps the glare"
        );
    }

    #[test]
    fn disc_span_feeds_the_per_vertex_fade_regimes() {
        // Elevated: above the ~1.9° fade band (sin ≈ 1/30), so both edges take the colour alpha.
        let up = disc_span(30_f32.to_radians().sin(), 0.0833);
        assert!(up.x > 1.0 / 30.0 && up.y > up.x, "elevated: above the band");
        // A 2× setting sun 2° up: bottom edge below the horizon, top edge above the band.
        let setting = disc_span(2_f32.to_radians().sin(), 0.1667);
        assert!(setting.x < 0.0, "setting: bottom edge under the horizon");
        assert!(setting.y > 1.0 / 30.0, "setting: top edge above the band");
        // The span brackets the body symmetrically in elevation.
        let mid = disc_span(0.0, 0.1);
        assert!((mid.x + mid.y).abs() < 1e-6);
    }

    #[test]
    fn weather_seed_is_gated_and_byte_quantized() {
        assert_eq!(celestial_alpha_seed(0.0), None);
        // Full storm: the seed zeroes every body alpha.
        assert_eq!(celestial_alpha_seed(1.0), Some(0.0));
        // Half density: floor(255·0.5) = 127, the byte floor, not a smooth 0.5.
        let half = celestial_alpha_seed(0.5).unwrap();
        assert!((half - 127.0 / 255.0).abs() < 1e-6);
    }
}
