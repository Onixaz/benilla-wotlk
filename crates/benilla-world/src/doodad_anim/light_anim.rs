//! Animated point lights: an M2 light whose visibility, colour or intensity moves
//! ([`benilla_formats::LightAnim`]), sampled each frame into its [`WorldPointLight`] on its host's
//! sequence clock.

use std::sync::Arc;

use bevy::prelude::*;

use benilla_formats::LightAnim;

use super::mat_anim::{instance_clock, HostClocks};
use crate::lighting::{LightDrawn, LightOwner, WorldPointLight};

/// An animated point light's clock: the host whose sequence it follows, or slot 0 when pinned. The
/// light is in the scene in the frames its visibility shows it (`0x828aa8`). Its colour ×
/// intensity × model alpha is re-sampled every frame until the first frame its model is drawn at
/// full alpha (`0x828f7b`), and after that only when the colour track is re-sampled
/// ([`LightAnim::color_follows`], `0x830572`).
#[derive(Component)]
// Sparse: few lights animate, and a column would split the light table in two.
#[component(storage = "SparseSet")]
pub struct LightAnimClock {
    anim: Arc<LightAnim>,
    /// The entity whose `AnimationPlayer` names the sequence and whose render alpha the light
    /// takes, re-resolved each frame: a GameObject's lamp, a unit's carried torch. `None` pins the
    /// light to slot 0 on its spawn clock.
    host: Option<Entity>,
    /// The slot last resolved, kept while a host has no player yet.
    seq: Option<usize>,
    spawned_at: Option<f32>,
    /// The global-sequence cursor's anchor, stamped on the first sample, as [`super::MatAnim`]'s.
    gseq_attach: Option<f64>,
    /// The model has been drawn at full alpha: the colour × intensity × alpha holds from then on
    /// unless the colour track is re-sampled.
    settled: bool,
    /// The visibility last sampled.
    visible: bool,
}

impl LightAnimClock {
    /// A light following `host`'s playing sequence, or pinned when `host` is `None`. Until its
    /// first sample it shows as slot 0 does at its start.
    pub fn new(anim: Arc<LightAnim>, host: Option<Entity>) -> Self {
        let visible = anim.sample(None, 0.0, 0.0).visible;
        Self {
            anim,
            host,
            seq: None,
            spawned_at: None,
            gseq_attach: None,
            settled: false,
            visible,
        }
    }

    /// Whether the light's visibility shows it this frame, so it is in the scene light table.
    pub fn visible(&self) -> bool {
        self.visible
    }
}

/// Samples every animated light: its visibility each frame, and its [`WorldPointLight`] as colour ×
/// intensity × model alpha while [`LightAnimClock`] re-samples it, written where it moved.
///
/// The model alpha is the one its emitters take (`0x830c05`): the host's render alpha, and a placed
/// model's distance fade through its [`LightOwner`]. The drawn verdict ([`LightDrawn`]) is the one
/// the last frame's light pack marked; a light with none counts as drawn.
#[allow(clippy::type_complexity)]
pub fn sample_light_anims(
    time: Res<Time>,
    hosts: HostClocks,
    alphas: crate::model_fade::ModelAlphas,
    cam: Query<&GlobalTransform, With<crate::view::WorldCamera>>,
    mut q: Query<(
        &mut LightAnimClock,
        &mut WorldPointLight,
        Option<&LightOwner>,
        Option<&LightDrawn>,
    )>,
) {
    let now = time.elapsed_secs();
    let shared = time.elapsed_secs_f64();
    let cam_pos = cam.single().ok().map(|t| t.translation());
    for (mut c, mut light, owner, drawn) in &mut q {
        let spawned_at = *c.spawned_at.get_or_insert(now);
        let attach = *c.gseq_attach.get_or_insert(shared);
        // A placed doodad's light samples slot 0 on its spawn clock (see `spawn_lights_for`), so
        // no light reads a doodad host's armed variation.
        let (seq, t) = instance_clock(&hosts, c.host, false, c.seq, spawned_at, now);
        c.seq = seq;
        let s = c.anim.sample(seq, t, shared - attach);
        if c.visible != s.visible {
            c.visible = s.visible;
        }
        let alpha = crate::particles::emitter_alpha(
            c.host.map_or(1.0, |h| alphas.get(h)),
            owner
                .and_then(|o| o.fade.as_ref())
                .zip(cam_pos)
                .map_or(1.0, |(fade, p)| fade.distance_alpha(p)),
            1.0,
        );
        if !c.settled || c.anim.color_follows() {
            let k = s.diffuse_intensity * alpha;
            let next = crate::terrain_stream::point_light(s.diffuse_color.map(|v| v * k), 1.0);
            if *light != next {
                *light = next;
            }
        }
        if !c.settled && alpha >= 1.0 && drawn.is_none_or(|d| d.0) {
            c.settled = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::LightSample;

    const LAMP: LightSample = LightSample {
        visible: false,
        diffuse_color: [0.8, 0.6, 0.4],
        diffuse_intensity: 1.0,
    };

    /// Dark in slot 0 (a lamp's Stand), lit in slot 1.
    fn lamp_anim() -> Arc<LightAnim> {
        Arc::new(LightAnim::with_slot_visibility(&[false, true], LAMP))
    }

    /// Lit in slot 0, at [`LAMP`]'s colour and intensity.
    fn lit_anim() -> LightAnim {
        LightAnim::with_slot_visibility(&[true], LAMP)
    }

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_systems(Update, sample_light_anims);
        app
    }

    fn color_of(app: &App, e: Entity) -> [f32; 3] {
        app.world().get::<WorldPointLight>(e).unwrap().color
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    /// A pinned light reads slot 0, so a lamp whose Stand is dark is out of the scene; its colour ×
    /// intensity stays the authored one.
    #[test]
    fn a_pinned_light_reads_slot_zero() {
        let mut app = app();
        let e = app
            .world_mut()
            .spawn((
                crate::terrain_stream::point_light([1.0; 3], 1.0),
                LightAnimClock::new(lamp_anim(), None),
            ))
            .id();
        app.update();
        assert!(!app.world().get::<LightAnimClock>(e).unwrap().visible());
        assert!(near(color_of(&app, e), LAMP.diffuse_color));
    }

    /// The colour × intensity takes the model's alpha, as its emitters do (`0x8305b9`).
    #[test]
    fn a_light_takes_its_models_alpha() {
        let mut app = app();
        let host = app
            .world_mut()
            .spawn(crate::model_fade::ModelAlpha(0.5))
            .id();
        let e = app
            .world_mut()
            .spawn((
                crate::terrain_stream::point_light([1.0; 3], 1.0),
                LightAnimClock::new(Arc::new(lit_anim()), Some(host)),
            ))
            .id();
        app.update();
        assert!(app.world().get::<LightAnimClock>(e).unwrap().visible());
        assert!(near(color_of(&app, e), [0.4, 0.3, 0.2]));
    }

    /// The product follows the model's fade until a frame it is drawn at full alpha, then holds;
    /// a re-sampled colour track keeps following.
    #[test]
    fn a_light_settles_once_drawn_at_full_alpha() {
        for follows in [false, true] {
            let mut app = app();
            let host = app
                .world_mut()
                .spawn(crate::model_fade::ModelAlpha(0.5))
                .id();
            let anim = if follows {
                lit_anim().with_color_following()
            } else {
                lit_anim()
            };
            let e = app
                .world_mut()
                .spawn((
                    crate::terrain_stream::point_light([1.0; 3], 1.0),
                    LightAnimClock::new(Arc::new(anim), Some(host)),
                    LightDrawn(false),
                ))
                .id();
            app.update();
            assert!(near(color_of(&app, e), [0.4, 0.3, 0.2]), "fading in");
            // Full alpha but not drawn: still unsettled.
            app.world_mut()
                .entity_mut(host)
                .insert(crate::model_fade::ModelAlpha(1.0));
            app.update();
            app.world_mut()
                .entity_mut(host)
                .insert(crate::model_fade::ModelAlpha(0.5));
            app.update();
            assert!(
                near(color_of(&app, e), [0.4, 0.3, 0.2]),
                "undrawn, it follows"
            );
            // Drawn at full alpha: settled on that frame's product.
            app.world_mut().entity_mut(e).insert(LightDrawn(true));
            app.world_mut()
                .entity_mut(host)
                .insert(crate::model_fade::ModelAlpha(1.0));
            app.update();
            assert!(near(color_of(&app, e), LAMP.diffuse_color));
            app.world_mut()
                .entity_mut(host)
                .insert(crate::model_fade::ModelAlpha(0.5));
            app.update();
            let want = if follows {
                [0.4, 0.3, 0.2]
            } else {
                LAMP.diffuse_color
            };
            assert!(near(color_of(&app, e), want), "follows {follows}");
        }
    }
}
