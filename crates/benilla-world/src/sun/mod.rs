//! The celestial layer over the sky dome: the sun and white moon (each a disc and an additive
//! glare), moon02 and the `Stars.m2` stars. The reference's setup builds the six bodies, the
//! builder places each at `cam + 12·dir`, the sky render draws stars, sun, white moon and moon02 in
//! a far depth slice without depth writes, and every disc takes the horizon clip and fade. One
//! broadcast celestial diffuse (LightIntBand sub-9, alpha 0xFF) tints every disc and glare but
//! moon02, which has no colour writer; the white moon's teal rim is the dome's night bands
//! (sub-3..6) through its feathered edge. Every body takes the sky's far-depth pin. The bodies are
//! placed in plain world space, so they project through the camera's 54° fovy, the reference's.

use bevy::pbr::MaterialPlugin;
use bevy::prelude::*;

use benilla_assets::AssetSet;

mod follow;
mod materials;
mod measure;
mod mesh;
mod setup;

use follow::{follow_moons, follow_stars, follow_sun};
pub use materials::{CelestialMaterial, StarMaterial};
pub use measure::reads_view_depth;
use setup::setup_sun;

/// Which sun sprite: the disc or its additive lens-flare glare.
#[derive(Clone, Copy)]
enum SunPart {
    /// The `sunCenter.blp` disc (alpha-blended, band-tinted, horizon clip+fade).
    Disc,
    /// The additive lens flare (`sunGlare.blp`): view-lerped scale 3→20, alpha 0.5→1.
    Glare,
}

#[derive(Component)]
pub(crate) struct SunSprite {
    part: SunPart,
}

/// Which moon sprite: the white moon's disc, its additive glare ring, or moon02.
#[derive(Clone, Copy)]
enum MoonPart {
    /// The `moon.blp` disc (alpha-blended, band-tinted, horizon clip+fade).
    Disc,
    /// The additive `moonglare.blp` ring: scale `2.0 ×` the size curve, view-lerped 0.1→1.
    Glare,
    /// The third disc (`moon02.blp`), drawn every frame on its own phase-precessed bearing
    /// (az 135–165°) at colour alpha 0, as its colour has no writer; the weather seed surfaces it.
    Moon02,
}

#[derive(Component)]
pub(crate) struct MoonSprite {
    part: MoonPart,
}

/// Neither a sun, a moon nor a star sprite: a dome's gate filters them apart.
pub(crate) type NotCelestial = (Without<SunSprite>, Without<MoonSprite>, Without<StarDome>);

/// One `Stars.m2` patch or the fallback, faded by the star curve's model-global byte `[stars+0xb]`.
#[derive(Component)]
pub(crate) struct StarDome {
    /// The patch's authored transparency weight (`Stars.m2` keys 1.0 to 0.25 over its seven
    /// batches, `A = colorAlpha × weight`), under the star-curve alpha; 1.0 for the fallback.
    weight: f32,
}

/// The celestial layer: spawns the sun, moons and stars at startup and places them each frame.
pub(crate) struct SunPlugin;

impl Plugin for SunPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(measure::plugin)
            .add_plugins(MaterialPlugin::<CelestialMaterial>::default())
            .add_plugins(MaterialPlugin::<StarMaterial>::default())
            .add_systems(Startup, setup_sun.after(AssetSet::Open))
            // After the animate, so the follows place from this frame's camera: a frame of lag is
            // ~1% of the glare's 12-unit distance, a visible swim.
            .add_systems(
                PostUpdate,
                (
                    follow_stars.in_set(crate::schedule::SkyDraw::Stars),
                    follow_sun.in_set(crate::schedule::SkyDraw::Sun),
                    follow_moons.in_set(crate::schedule::SkyDraw::Moons),
                ),
            )
            // After the skybox resolve and off the last render's viewer liquid (`0x780620`), as the
            // sky's own gate reads them, so the bodies agree with the sky within a frame.
            .add_systems(
                Update,
                apply_celestial_visibility
                    .after(crate::skybox::SkyboxResolve)
                    .before(crate::liquid::SubmersionVerdict)
                    // Day and night (`0x7816f0` at `0x783394`): the sky's parts, shown off its resolve.
                    .in_set(crate::lighting::LightingConsumeSet),
            );
    }
}

/// Hide the sky pass's elements while a skybox owns the sky or the eye is submerged. The sky
/// render gates stars, sun disc, white moon, moon02, gradient and cloud dome on one boolean: the
/// reference sets it, a skybox slot whose weight exceeds 0.99 clears it, and the sky render then
/// skips all six; through the 4 s crossfade they draw under the skybox. A submerged eye skips the
/// sky render whole, or the discs would draw black under the murk, and so does a room with no
/// exterior portal view (`0x79ac3f`). The glares draw on their own path, which none of these gates
/// reaches, and fade by the sky weight and underwater themselves (`sun::follow`); the gradient and
/// cloud domes ([`crate::sky`], [`crate::clouds`]) gate themselves.
#[allow(clippy::type_complexity)]
fn apply_celestial_visibility(
    skybox: Res<crate::skybox::SkyboxWeight>,
    underwater: Res<crate::liquid::Underwater>,
    portals: Res<crate::wmo_portal::ScenePortalViews>,
    mut suns: Query<(&SunSprite, &mut Visibility), Without<MoonSprite>>,
    mut moons: Query<(&MoonSprite, &mut Visibility), Without<SunSprite>>,
    mut stars: Query<&mut Visibility, (With<StarDome>, Without<SunSprite>, Without<MoonSprite>)>,
) {
    let suppressed = skybox.replaces_celestial() || underwater.0.any() || !portals.sky();
    // Lifting the gate restores the spawn default, `Inherited`, never `Visible`.
    let want = |in_sky_pass: bool| {
        if in_sky_pass && suppressed {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        }
    };
    // `set_if_neq`, never a `&mut Visibility` reborrow, which alone would mark the row changed.
    for (sprite, mut vis) in &mut suns {
        vis.set_if_neq(want(matches!(sprite.part, SunPart::Disc)));
    }
    for (sprite, mut vis) in &mut moons {
        vis.set_if_neq(want(matches!(
            sprite.part,
            MoonPart::Disc | MoonPart::Moon02
        )));
    }
    for mut vis in &mut stars {
        vis.set_if_neq(want(true));
    }
}
