//! The engine's screen fade to black and back, the reference's general facility:
//! - the fade-out `(ecx = completion fn, edx = its arg, [ebp+8] = seconds)`, whose completion runs
//!   when the screen reaches full black, not after a delay;
//! - the fade-in `(ecx, edx, seconds)`, a no-op unless a fade is up.
//!
//! Completion-driven matters under a hitch: a cinematic shot boundary does a blocking terrain
//! load, and a delay-driven cut would show. The callback stays with the caller: this owns the
//! ramp and exposes [`ScreenFade::is_black`] as a level, and the caller runs its pending step
//! while black. The one caller is `crate::cinematic`.

use bevy::prelude::*;

/// The fade duration at every cinematic boundary, a constant in `.rdata`.
pub(crate) const CINEMATIC: f32 = 0.25;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Phase {
    /// Alpha 0, the world visible.
    #[default]
    Clear,
    /// Ramping 0 → 1.
    Out,
    /// Held at 1 until [`ScreenFade::fade_in`]: the caller's step runs here, maybe for many frames.
    Black,
    /// Ramping 1 → 0.
    In,
}

/// The screen fade's state.
#[derive(Resource, Default)]
pub(crate) struct ScreenFade {
    alpha: f32,
    phase: Phase,
    /// Seconds for a full linear 0 to 1 ramp.
    seconds: f32,
    /// An arm no paint has seen: the first one stamps the ramp's start and spends no time
    /// (`0x5ed20d` -> `0x5ed23c`).
    fresh: bool,
    /// An arm landed on a running ramp, for the timeline's line.
    restarted: bool,
}

impl ScreenFade {
    /// Arms the fade to black (`0x5ed480`): whatever ramp is up is torn down (`0x5ed497`-`0x5ed4b6`)
    /// and the new one runs from alpha 0 over its full time (`0x5ed55a`, `0x5ed23c`). A held black
    /// stays: it stands for a blocking step of 12340's, where no arm can land.
    pub(crate) fn fade_out(&mut self, seconds: f32) {
        if self.phase == Phase::Black {
            return;
        }
        self.restarted = matches!(self.phase, Phase::Out | Phase::In);
        self.alpha = 0.0;
        self.fresh = true;
        self.seconds = seconds.max(0.0);
        self.phase = Phase::Out;
        if self.seconds == 0.0 {
            self.alpha = 1.0;
            self.phase = Phase::Black;
        }
    }

    /// Arms the fade to black unless one is on its way there or holding: a per-frame caller's
    /// one arm.
    pub(crate) fn fade_out_once(&mut self, seconds: f32) {
        if self.phase != Phase::Out {
            self.fade_out(seconds);
        }
    }

    /// Comes back from black (`0x5ed080`), a no-op unless a fade is up (`0x5ed086`), since a shot
    /// arm's tail fades in unconditionally; the ramp runs from full black (`0x5ed0aa`, `0x5ed457`).
    pub(crate) fn fade_in(&mut self, seconds: f32) {
        if self.phase == Phase::Clear {
            return;
        }
        self.alpha = 1.0;
        self.fresh = true;
        self.seconds = seconds.max(0.0);
        self.phase = Phase::In;
        if self.seconds == 0.0 {
            self.alpha = 0.0;
            self.phase = Phase::Clear;
        }
    }

    /// Fully black and holding: the caller's boundary step runs now.
    pub(crate) fn is_black(&self) -> bool {
        self.phase == Phase::Black
    }

    /// Ramping to black, for tests.
    #[cfg(test)]
    pub(crate) fn is_fading_out(&self) -> bool {
        self.phase == Phase::Out
    }

    /// The cover's alpha, for tests.
    #[cfg(test)]
    pub(crate) fn alpha(&self) -> f32 {
        self.alpha
    }

    /// Runs the ramp `dt` seconds on from a paint that has already stamped it, for tests.
    #[cfg(test)]
    pub(crate) fn test_advance(&mut self, dt: f32) {
        self.fresh = false;
        self.tick(dt);
    }

    /// No fade in progress and the world fully visible.
    #[cfg(test)]
    fn is_clear(&self) -> bool {
        self.phase == Phase::Clear
    }

    /// Drops the fade with no ramp, for a teardown that must not leave the screen black.
    pub(crate) fn clear(&mut self) {
        self.alpha = 0.0;
        self.phase = Phase::Clear;
    }

    fn tick(&mut self, dt: f32) {
        // The arm's first paint stamps the start time and draws the ramp's first alpha (`0x5ed23c`).
        if std::mem::take(&mut self.fresh) {
            return;
        }
        let step = if self.seconds > 0.0 {
            dt / self.seconds
        } else {
            1.0
        };
        match self.phase {
            Phase::Out => {
                self.alpha = (self.alpha + step).min(1.0);
                if self.alpha >= 1.0 {
                    self.phase = Phase::Black;
                }
            }
            Phase::In => {
                self.alpha = (self.alpha - step).max(0.0);
                if self.alpha <= 0.0 {
                    self.phase = Phase::Clear;
                }
            }
            Phase::Clear | Phase::Black => {}
        }
    }
}

#[derive(Component)]
struct FadeCover;

/// The fading screen's tick and draw, its layer over the UI's (z 10.0, `0x5ed53e`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FadeCoverLayer;

pub(crate) struct ScreenFadePlugin;

impl Plugin for ScreenFadePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ScreenFade>()
            .add_systems(Startup, spawn_cover)
            // `PostUpdate`: after this frame's boundary steps, so the cover matches their state.
            // The fading screen's draw, a layer of the paint (`0x5ed480` arms it).
            .add_systems(
                PostUpdate,
                // Its tick and draw (`0x5ed219`, `0x5ed3a4`), over the loading screen's (z 9.0), ahead
                // of the start its end calls (`0x5ed429`).
                drive_cover
                    .in_set(FadeCoverLayer)
                    .in_set(crate::game_loop::RenderStep::Layers)
                    .after(crate::loading_screen::LoadingCoverLayer)
                    .before(crate::cinematic::FadeLayer),
            );
    }
}

/// One full-screen black node, spawned once and parked hidden.
fn spawn_cover(mut commands: Commands) {
    commands.spawn((
        FadeCover,
        Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        },
        BackgroundColor(Color::NONE),
        // Above the loading cover's z-index, 1000: the world enter dismisses the loading screen at
        // full black. Below the glue screens' 1100, so leaving the world is never trapped.
        GlobalZIndex(1050),
        Visibility::Hidden,
    ));
}

fn drive_cover(
    time: Res<Time>,
    mut fade: ResMut<ScreenFade>,
    mut cover: Query<
        (
            &mut BackgroundColor,
            &mut Visibility,
            &mut InheritedVisibility,
        ),
        With<FadeCover>,
    >,
    mut was: Local<Option<Phase>>,
) {
    fade.tick(time.delta_secs());
    // One line per edge, for a timeline (`scripts/cine.sh`).
    if std::mem::take(&mut fade.restarted) && *was == Some(Phase::Out) {
        info!("screen fade: out (restarted)");
    }
    if *was != Some(fade.phase) {
        match fade.phase {
            Phase::Out => info!("screen fade: out"),
            Phase::Black => info!("screen fade: black"),
            Phase::In => info!("screen fade: in"),
            Phase::Clear => info!("screen fade: clear"),
        }
        *was = Some(fade.phase);
    }
    for (mut color, mut vis, mut inherited) in &mut cover {
        let shown = fade.alpha > 0.0;
        let want = if shown {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != want {
            *vis = want;
        }
        // The render runs after Bevy's visibility pass: the cover, a root with no child, takes its
        // inherited flag here, so the draw this frame reads it.
        let flag = if shown {
            InheritedVisibility::VISIBLE
        } else {
            InheritedVisibility::HIDDEN
        };
        if *inherited != flag {
            *inherited = flag;
        }
        let next = Color::srgba(0.0, 0.0, 0.0, fade.alpha);
        if color.0 != next {
            color.0 = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticks(fade: &mut ScreenFade, n: usize, dt: f32) {
        for _ in 0..n {
            fade.tick(dt);
        }
    }

    #[test]
    fn a_fade_out_reaches_black_and_holds_there() {
        let mut fade = ScreenFade::default();
        fade.fade_out(CINEMATIC);
        ticks(&mut fade, 6, CINEMATIC / 10.0);
        assert!(!fade.is_black(), "half a ramp is not black");
        ticks(&mut fade, 5, CINEMATIC / 10.0);
        assert!(fade.is_black(), "a full ramp reaches black");
        ticks(&mut fade, 100, CINEMATIC);
        assert!(fade.is_black(), "black holds until fade_in");
    }

    #[test]
    fn fade_in_from_black_returns_to_clear() {
        let mut fade = ScreenFade::default();
        fade.fade_out(CINEMATIC);
        ticks(&mut fade, 11, CINEMATIC / 10.0);
        assert!(fade.is_black());
        fade.fade_in(CINEMATIC);
        ticks(&mut fade, 11, CINEMATIC / 10.0);
        assert!(fade.is_clear(), "a full ramp back reaches clear");
        assert_eq!(fade.alpha, 0.0);
    }

    #[test]
    fn fade_in_on_a_clear_screen_does_nothing() {
        // The fade-in's guard: no fade up, nothing to do.
        let mut fade = ScreenFade::default();
        fade.fade_in(CINEMATIC);
        assert!(fade.is_clear());
        assert_eq!(fade.alpha, 0.0);
        ticks(&mut fade, 10, CINEMATIC / 10.0);
        assert_eq!(fade.alpha, 0.0, "no black ever appeared");
    }

    /// An arm over a running ramp tears it down (`0x5ed497`-`0x5ed4b6`) and runs its own from alpha
    /// 0 over the full time (`0x5ed55a`, `0x5ed23c`): black comes a whole ramp after the second arm.
    #[test]
    fn an_arm_over_a_running_ramp_starts_its_own_from_clear() {
        let mut fade = ScreenFade::default();
        fade.fade_out(CINEMATIC);
        ticks(&mut fade, 6, CINEMATIC / 10.0);
        assert!(fade.alpha > 0.0 && fade.alpha < 1.0);
        fade.fade_out(CINEMATIC);
        assert_eq!(fade.alpha, 0.0, "the old ramp's alpha is gone");
        ticks(&mut fade, 10, CINEMATIC / 10.0);
        assert!(!fade.is_black(), "the first ramp's time does not count");
        ticks(&mut fade, 1, CINEMATIC / 10.0);
        assert!(fade.is_black(), "black one full ramp after the second arm");
    }

    /// An arm over the fade back in restarts from clear as well (`0x5ed23c`), and a held black stays.
    #[test]
    fn an_arm_over_a_fade_in_restarts_and_one_over_black_holds() {
        let mut fade = ScreenFade::default();
        fade.fade_out(0.0);
        fade.fade_out(CINEMATIC);
        assert!(fade.is_black(), "a held black is not re-armed");
        fade.fade_in(CINEMATIC);
        ticks(&mut fade, 4, CINEMATIC / 10.0);
        assert!(fade.alpha > 0.0 && fade.alpha < 1.0);
        fade.fade_out(CINEMATIC);
        assert!(fade.is_fading_out());
        assert_eq!(fade.alpha, 0.0);
    }

    /// The arm's first paint stamps the ramp's start and spends no time (`0x5ed20d` -> `0x5ed23c`).
    #[test]
    fn the_first_paint_after_an_arm_spends_no_time() {
        let mut fade = ScreenFade::default();
        fade.fade_out(CINEMATIC);
        fade.tick(10.0);
        assert_eq!(fade.alpha, 0.0);
        assert!(fade.is_fading_out());
        fade.tick(CINEMATIC);
        assert!(fade.is_black());
    }

    /// A per-frame caller's arm lands once: asked again mid-ramp, the ramp runs on.
    #[test]
    fn a_repeated_ask_does_not_restart_the_ramp() {
        let mut fade = ScreenFade::default();
        fade.fade_out_once(CINEMATIC);
        ticks(&mut fade, 6, CINEMATIC / 10.0);
        let half = fade.alpha;
        fade.fade_out_once(CINEMATIC);
        assert_eq!(fade.alpha, half);
    }

    #[test]
    fn a_zero_length_fade_is_instant_in_both_directions() {
        let mut fade = ScreenFade::default();
        fade.fade_out(0.0);
        assert!(fade.is_black(), "no frames to ramp over: black now");
        fade.fade_in(0.0);
        assert!(fade.is_clear());
    }

    #[test]
    fn clear_drops_a_fade_with_no_ramp() {
        let mut fade = ScreenFade::default();
        fade.fade_out(CINEMATIC);
        ticks(&mut fade, 11, CINEMATIC / 10.0);
        assert!(fade.is_black());
        fade.clear();
        assert!(fade.is_clear());
        assert_eq!(fade.alpha, 0.0, "a teardown leaves no black behind it");
    }
}
