//! The water corridor: `cameraWaterCollision`'s floor/cap block, which re-bases the framing pivot
//! against the waterline before the boom's origin is built from it.
//!
//! The one CVar read has two consumers: its `0xf0000` nibble rides the trace mask of all three
//! queries, so the boom hits the waterline ([`benilla_world::collision`]), and a test on the same
//! nibble gates this block. They ship together: without the floor, a surface swimmer's pivot sits
//! 11 mm under the plane the trace makes solid, and the boom straddles it.
//!
//! The live height a corridor or a ceiling holds down comes back over two seconds
//! ([`super::camera::PivotGlide::hold_down`]).
//!
//! Untraced: whether the followed unit's z is swept or pinned entering the submerge band (the
//! mover's liquid update); ours is pinned.

use super::camera_channel::{Arm, Armed, SmoothChannel};
use super::camera_dynamics::CameraOptions;
use super::view_subject::Target;

/// The least the pivot stays over the feet, and the least it stays under the surface over a submerged
/// unit where the first leaves room for it.
const REST: f32 = 5.0 / 6.0;
/// The pivot's lift over the surface while the unit is at it, and how far short of its collision
/// height the unit's depth ends that (`0x604a38`).
const SURFACE_BAND: f32 = 2.0 / 9.0;
/// The least head-room the pivot keeps above the corridor floor.
const MIN_HEADROOM: f32 = 1.0 / 9.0;

/// The followed unit's place in a liquid, the two bits `0x6049c0` writes into `[cam+0x98]`. Both are
/// cleared before any test, so every frame derives them anew: no hysteresis.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum WaterBand {
    /// Neither bit: no liquid.
    #[default]
    Clear,
    /// `0x100000`: at the surface; the floor lifts the pivot to `surface + 2/9`.
    Surface,
    /// `0x200000`: submerged; the pivot sits no higher than `surface − 5/6`.
    Submerged,
}

/// The band, and `d = liquidSurfaceZ − z` of the followed unit's own origin, or of its seat's camera
/// point (`0x603090`), the origin the pivot base also comes from. With no liquid it is `+0.0` with
/// both bits clear. The unit is submerged once deeper than its collision height (`[unit+0x854]`)
/// less 2/9 yd, whatever the pivot's height is (`0x604a24`-`0x604a59`); that depth itself is still
/// the surface.
pub(super) fn classify(surface_y: Option<f32>, feet_y: f32, body: f32) -> (WaterBand, f32) {
    let Some(surface_y) = surface_y else {
        return (WaterBand::Clear, 0.0);
    };
    let d = surface_y - feet_y;
    let band = if d <= body - SURFACE_BAND {
        WaterBand::Surface
    } else {
        WaterBand::Submerged
    };
    (band, d)
}

/// The free look sync's `cameraDive` limit on the pitch it hands the mover (`0x6024c6`-`0x6025a8`),
/// radians up: at the surface a look down short of `cameraSubmergePitch` is level, and under water a
/// look up short of a negative `cameraSurfacePitch` is. The camera's pitch is left as it is.
pub(super) fn dive_limit(pitch: f32, band: WaterBand, options: &CameraOptions) -> f32 {
    let down = -pitch;
    let level = options.dive
        && match band {
            WaterBand::Surface => down > 0.0 && down < options.submerge_pitch.to_radians(),
            WaterBand::Submerged => down < 0.0 && down > options.surface_pitch.to_radians(),
            WaterBand::Clear => false,
        };
    if level {
        0.0
    } else {
        pitch
    }
}

/// The floor/cap pair the corridor block leaves in `[ebp-0x4]` / `[ebp-0xc]`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Corridor {
    /// `[ebp-0x4]`, seeded [`REST`].
    pub(super) floor: f32,
    /// `[ebp-0xc]`, seeded from the live pivot height.
    pub(super) cap: f32,
}

/// The floor/cap block, gated on the CVar's own nibble.
///
/// | arm | predicate | floor | cap |
/// |---|---|---|---|
/// | gate off | the nibble `0xf0000` clear | `5/6` | `live` |
/// | A surface | bit `0x100000` set | `d + 2/9` | `max(live, d + 2/9)` |
/// | B submerged | bit `0x200000` set | `5/6` (untouched) | `max(d − 5/6, 5/6)` |
/// | C clear | both bits clear | `5/6` | `live` |
///
/// From A to B the pivot drops `2/9 + 5/6 = 19/18` yd in one frame, as in the reference, where
/// nothing smooths it. Swimming at the surface never grazes that edge: the unit floats `0.75·h`
/// deep, `0.25·h − 2/9` short of it (0.286 yd for a human male), so a dive crosses it once. The cap
/// of a deep diver is over its pivot and does nothing.
pub(super) fn corridor(band: WaterBand, d: f32, live: f32) -> Corridor {
    match band {
        WaterBand::Surface => {
            let floor = d + SURFACE_BAND;
            Corridor {
                floor,
                cap: live.max(floor),
            }
        }
        WaterBand::Submerged => Corridor {
            floor: REST,
            cap: (d - REST).max(REST),
        },
        WaterBand::Clear => Corridor {
            floor: REST,
            cap: live,
        },
    }
}

/// The CVar off: the reference's `je` past the block leaves both seeds, the same corridor as dry
/// land.
pub(super) fn corridor_off(live: f32) -> Corridor {
    Corridor {
        floor: REST,
        cap: live,
    }
}

/// How far over the corridor's floor the pivot asks to be, and the head-room ray's length
/// (`0x605ea4`-`0x605ec5`).
pub(super) fn reach(c: &Corridor, target: f32, live: f32) -> f32 {
    (target.max(live) - c.floor).max(MIN_HEADROOM)
}

/// The least pivot height, as a part of the followed unit's collision height, under a ceiling or not
/// (`0x605fc4`).
const LEAST_OF_BODY: f32 = 0.75;

/// The height the camera turns around and its arm starts from (`0x605f05`-`0x60600f`): the floor
/// plus the `reach`, cut by a head-room hit (`headroom`, the open part of the reach) to 1/9 short
/// of the ceiling and never to less than 1/9, but not under 3/4 of a unit's collision height
/// (`body`). The cap applies last, so it wins on a crossed corridor (arm A with the live pivot
/// under the waterline), landing the pivot at `surface + 2/9`. On NaN the reference's compares
/// leave the seeds standing, as Rust's `max`/`min` (returning the other operand) do, so a NaN `d`
/// yields the resting corridor.
pub(super) fn pivot_height(
    c: &Corridor,
    reach: f32,
    headroom: Option<f32>,
    body: Option<f32>,
) -> f32 {
    let reach = headroom.map_or(reach, |open| {
        (reach * open - MIN_HEADROOM).max(MIN_HEADROOM)
    });
    let least = body.map_or(c.floor, |h| h * LEAST_OF_BODY);
    (c.floor + reach).max(least).max(c.floor).min(c.cap)
}

/// The turn of the camera to a set pitch as the followed unit dives or comes up (`0x607400`-`0x60748c`).
#[derive(Default)]
pub(super) struct DiveTilt {
    channel: SmoothChannel,
    target: Target,
    /// The last frame's band, none after a target set anew.
    seen: Option<WaterBand>,
}

impl DiveTilt {
    /// This frame's target. One set anew has its bits made for where it is now (`0x6066e0` ->
    /// `0x604e00` -> `0x605394`), so that the way there is no crossing. A turn that runs goes on.
    ///
    /// The point of a seat entered without a motion moves after that, and so can turn the camera (in
    /// `0x74cf30`, `0x6066e0` comes before `0x75aac0`).
    pub(super) fn follow(&mut self, target: Target) {
        let kept = Target {
            moved: false,
            ..target
        };
        if target.moved || kept != self.target {
            self.seen = None;
        }
        self.target = kept;
    }

    /// One frame: the camera's `pitch` (up-positive) as it turns. A crossing from one band into the
    /// other starts a turn, at once while `looking`, else at `cameraPitchSmoothSpeed`; going in or out
    /// of the liquid itself starts none. A pitch that something else has moved ends the turn.
    pub(super) fn advance(
        &mut self,
        band: WaterBand,
        looking: bool,
        options: &CameraOptions,
        pitch: f32,
        dt: f32,
    ) -> f32 {
        let before = self.seen.replace(band);
        let down = match (before, band) {
            _ if !options.water_collision => 0.0,
            (Some(WaterBand::Submerged), WaterBand::Surface) => options.surface_final_pitch,
            (Some(WaterBand::Surface), WaterBand::Submerged) => options.submerge_final_pitch,
            _ => 0.0,
        };
        if pitch != self.channel.live() {
            self.channel.snap(pitch);
        }
        if down != 0.0 {
            let target = -down.to_radians();
            if looking {
                self.channel.snap(target);
            } else {
                let rate = options.pitch_smooth_speed.to_radians();
                self.channel.arm(&Arm::at(target, rate));
            }
        }
        self.channel.advance(dt)
    }

    /// Move a running turn's goal; `false` with none running.
    pub(super) fn move_goal(&mut self, goal: impl FnOnce(f32) -> f32) -> bool {
        self.channel.move_goal(goal)
    }

    /// Arm the auto-return's ease from `pitch` on the turn's channel (`0x601190`): the duration of
    /// the ease now running to `arm`'s target and whether it is new, or `None` already there.
    pub(super) fn ease(&mut self, pitch: f32, arm: &Arm) -> Option<(f32, bool)> {
        if pitch != self.channel.live() {
            self.channel.snap(pitch);
        }
        let armed = self.channel.arm(arm);
        let duration = self.channel.duration()?;
        (armed != Armed::AtRest).then_some((duration, armed == Armed::Started))
    }

    /// Give the running turn `duration` seconds from its start, as the channels armed together
    /// share one (`0x602d90`).
    pub(super) fn lasting(&mut self, duration: f32) {
        self.channel.set_duration(duration);
    }

    /// One step of the running turn: the pitch after `dt`.
    pub(super) fn step(&mut self, dt: f32) -> f32 {
        self.channel.advance(dt)
    }

    /// Ends a running turn where it is, as the start of a mouse-look does (`0x602046`-`0x60205d`).
    pub(super) fn stop(&mut self) {
        self.channel.snap(self.channel.live());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::camera_channel::assert_bounded_step;
    use bevy::prelude::{default, Entity};

    /// A human male's swim framing pivot (`cam+0x124`, off the model's Stand and Swim sequence
    /// boxes) and surface swim depth (`0.75 · CollisionHeight`, `h = 2.0309999`).
    const SWIM_PIVOT: f32 = 1.512_012;
    const SURFACE_DEPTH: f32 = 0.75 * HUMAN;

    /// The human male's collision height, and the depth past which he is submerged.
    const HUMAN: f32 = 2.031;
    const DIVE: f32 = HUMAN - SURFACE_BAND;

    /// The pivot's height over the water plane, feet at the origin so `d` is the surface.
    fn pivot_over_surface(d: f32, target: f32, live: f32) -> f32 {
        let (band, dd) = classify(Some(d), 0.0, HUMAN);
        let c = corridor(band, dd, live);
        pivot_height(&c, reach(&c, target, live), None, Some(HUMAN)) - d
    }

    #[test]
    fn the_surface_band_lifts_the_pivot_clear_of_the_water() {
        let over = pivot_over_surface(SURFACE_DEPTH, SWIM_PIVOT, SWIM_PIVOT);
        assert!(
            (over - SURFACE_BAND).abs() < 1e-5,
            "a surface swimmer's pivot must sit 2/9 ABOVE the plane, got {over:+}"
        );
        assert!(
            over > 0.0,
            "and above it at all — a pivot at or under the plane is what breaks the camera"
        );
    }

    /// The collision height less 2/9 yd decides, not the pivot's: a human male and a gnome (1.056
    /// at a model scale of 1.15), on both sides of the limit and on it.
    #[test]
    fn a_unit_is_submerged_past_its_collision_height_less_two_ninths() {
        for h in [HUMAN, 1.2144, 1.0, 4.0] {
            let limit = h - SURFACE_BAND;
            for (d, want) in [
                (0.01, WaterBand::Surface),
                (
                    0.75 * h,
                    if h > 8.0 / 9.0 {
                        WaterBand::Surface
                    } else {
                        WaterBand::Submerged
                    },
                ),
                (limit - 1e-3, WaterBand::Surface),
                (limit, WaterBand::Surface),
                (limit + 1e-3, WaterBand::Submerged),
                (limit + 0.4, WaterBand::Submerged),
                (limit + 10.0, WaterBand::Submerged),
            ] {
                assert_eq!(classify(Some(d), 0.0, h), (want, d), "{h}, {d} deep");
            }
        }
        // The gnome of the issue: its feet 1.03 yd deep.
        assert_eq!(classify(Some(21.23), 20.2, 1.2144).0, WaterBand::Submerged);
    }

    /// A diving human male: 2/9 over the surface down to the limit, then 5/6 under it, and from where
    /// that is higher over his feet, 3/4 of his collision height. That least holds without a ceiling
    /// too (`0x605f83`-`0x605fd8`), and he swims with a pivot 0.011 yd lower.
    #[test]
    fn a_diver_s_pivot_drops_once_and_stays_under() {
        let least = LEAST_OF_BODY * HUMAN;
        assert!(least > SWIM_PIVOT);
        for (d, want) in [
            (1.734, SURFACE_BAND),
            (1.78, SURFACE_BAND),
            (DIVE - 1e-3, SURFACE_BAND),
            (DIVE + 1e-3, -REST),
            (2.068, -REST),
            (2.2, -REST),
            (SWIM_PIVOT + REST, -REST),
            (least + REST, -REST),
            (2.6, least - 2.6),
            (6.0, least - 6.0),
        ] {
            let over = pivot_over_surface(d, SWIM_PIVOT, SWIM_PIVOT);
            assert!((over - want).abs() < 1e-5, "{d} deep: {over:+}");
        }
    }

    /// A small unit's pivot stays 5/6 over its feet, though that is less than 5/6 under the surface.
    #[test]
    fn a_submerged_pivot_keeps_its_height_over_the_feet() {
        let (band, d) = classify(Some(1.03), 0.0, 1.2144);
        let c = corridor(band, d, 0.8768);
        assert_eq!(c.cap, REST);
        let h = pivot_height(&c, reach(&c, 0.8768, 0.8768), None, Some(1.2144));
        assert_eq!(h, REST);
        // 2.5 yd deep the water leaves it alone, and only the head-room over the floor moves it.
        let (band, d) = classify(Some(2.5), 0.0, 1.2144);
        let c = corridor(band, d, 0.8768);
        assert!((c.cap - 5.0 / 3.0).abs() < 1e-6);
        let h = pivot_height(&c, reach(&c, 0.8768, 0.8768), None, Some(1.2144));
        assert!((h - (REST + MIN_HEADROOM)).abs() < 1e-6, "{h}");
    }

    #[test]
    fn the_only_jump_in_the_whole_range_is_the_dive() {
        let t = SWIM_PIVOT;
        let over = |d| pivot_over_surface(d, t, t);
        assert_bounded_step((0.01, DIVE - 1e-3), 0.001, 0.002, over);
        assert_bounded_step((DIVE + 1e-3, t + 4.0), 0.001, 0.002, over);
        assert_bounded_step((0.01, t + 4.0), 0.0005, 19.0 / 18.0 + 1e-3, over);
    }

    #[test]
    fn the_option_off_is_indistinguishable_from_dry_land() {
        let off = corridor_off(SWIM_PIVOT);
        let dry = corridor(WaterBand::Clear, 3.0, SWIM_PIVOT);
        assert_eq!(off.floor, dry.floor);
        assert_eq!(off.cap, dry.cap);
        assert_eq!(off.floor, REST);
    }

    /// Under a ceiling the pivot stops 1/9 short of it, but not under 3/4 of the unit's height, nor
    /// over the live one: a human male on foot, a gnome, and a far-sight effect, which has no body.
    #[test]
    fn a_ceiling_lowers_the_pivot_to_three_quarters_of_the_body() {
        for (live, body, ceiling, want) in [
            (1.8643, Some(2.031), None, 1.8643),
            (1.8643, Some(2.031), Some(1.8), 1.8 - 1.0 / 9.0),
            (1.8643, Some(2.031), Some(1.4), 0.75 * 2.031),
            (0.8768, Some(1.2144), Some(0.86), 0.8768),
            (1.8643, None, Some(1.4), 1.4 - 1.0 / 9.0),
            (1.8643, None, Some(0.9), REST + 1.0 / 9.0),
        ] {
            let c = corridor_off(live);
            let r = reach(&c, live, live);
            let open = ceiling.map(|y: f32| (y - c.floor) / r);
            let got = pivot_height(&c, r, open, body);
            assert!((got - want).abs() < 1e-5, "{live}, {ceiling:?}: {got}");
        }
    }

    /// `cameraDive`'s two dead zones, degrees up: a look down short of `cameraSubmergePitch` at the
    /// surface, and under water a look up short of a negative `cameraSurfacePitch`, are level.
    #[test]
    fn a_swimmers_look_short_of_a_dive_limit_is_level() {
        use WaterBand::{Clear, Submerged, Surface};
        let stock = CameraOptions::default();
        let up = CameraOptions {
            surface_pitch: -10.0,
            ..default()
        };
        let off = CameraOptions { dive: false, ..up };
        for (options, band, pitch, want) in [
            (&stock, Surface, -1.0, 0.0),
            (&stock, Surface, -17.9, 0.0),
            (&stock, Surface, -18.1, -18.1),
            (&stock, Surface, -89.0, -89.0),
            (&stock, Surface, 40.0, 40.0),
            (&stock, Submerged, -10.0, -10.0),
            (&stock, Submerged, 10.0, 10.0),
            (&up, Submerged, 9.9, 0.0),
            (&up, Submerged, 10.1, 10.1),
            (&up, Submerged, -5.0, -5.0),
            (&up, Surface, 5.0, 5.0),
            (&up, Clear, -10.0, -10.0),
            (&up, Clear, 5.0, 5.0),
            (&off, Surface, -10.0, -10.0),
            (&off, Submerged, 5.0, 5.0),
        ] {
            let got = dive_limit(f32::to_radians(pitch), band, options).to_degrees();
            assert!(
                (got - want).abs() < 1e-4,
                "{band:?} at {pitch}: {got}, not {want}"
            );
        }
    }

    /// Where the camera's pitch goes over `bands`, a quarter of a second in each, from 30 degrees
    /// down.
    fn turned(
        bands: &[(Option<Entity>, WaterBand)],
        looking: bool,
        options: &CameraOptions,
    ) -> f32 {
        let mut tilt = DiveTilt::default();
        let mut pitch = -30_f32.to_radians();
        for &(followed, band) in bands {
            tilt.follow(Target {
                unit: followed,
                ..default()
            });
            for _ in 0..15 {
                pitch = tilt.advance(band, looking, options, pitch, 1.0 / 60.0);
            }
        }
        -pitch.to_degrees()
    }

    /// Diving turns the camera to `cameraSubmergeFinalPitch` and coming up to
    /// `cameraSurfaceFinalPitch`, for whichever unit it follows; nothing else does.
    #[test]
    fn a_dive_and_a_rise_turn_the_camera() {
        use WaterBand::{Clear, Submerged, Surface};
        let options = CameraOptions {
            submerge_final_pitch: 7.0,
            surface_final_pitch: 3.0,
            ..default()
        };
        let other = Some(Entity::from_raw_u32(7).expect("an entity"));
        let near = |got: f32, want: f32| assert!((got - want).abs() < 1e-3, "{got}, not {want}");
        for who in [None, other] {
            let go = |bands: &[WaterBand]| -> Vec<_> { bands.iter().map(|&b| (who, b)).collect() };
            let dive = go(&[Surface, Submerged, Submerged, Submerged]);
            near(turned(&dive, false, &options), 7.0);
            let rise = go(&[Submerged, Surface, Surface, Surface]);
            near(turned(&rise, false, &options), 3.0);
            // Into the water and out of it, and staying in it.
            for still in [
                go(&[Clear, Submerged, Clear, Surface, Clear]),
                go(&[Surface, Surface]),
                go(&[Submerged, Submerged]),
            ] {
                near(turned(&still, false, &options), 30.0);
            }
        }
        // The view jumps from a swimmer to a diver.
        let jump = [(None, Surface), (other, Submerged), (None, Surface)];
        near(turned(&jump, false, &options), 30.0);
        let off = CameraOptions {
            water_collision: false,
            ..options
        };
        let zero = CameraOptions {
            submerge_final_pitch: 0.0,
            ..options
        };
        for options in [off, zero] {
            let dive = [(None, Surface), (None, Submerged)];
            near(turned(&dive, false, &options), 30.0);
        }
    }

    /// A target set anew starts from where it is (`0x605394`): no teleport or other seat turns the
    /// camera. A seat's own point that crosses in the frame after the step does, as the next real
    /// crossing does, and a turn that runs goes on.
    #[test]
    fn a_target_set_anew_starts_no_turn_and_ends_none() {
        use WaterBand::{Submerged, Surface};
        let options = CameraOptions::default();
        let from = -30_f32.to_radians();
        let five = -5_f32.to_radians();
        let dt = 1.0 / 60.0;
        let near = |got: f32, want: f32| assert!((got - want).abs() < 1e-5, "{got}, not {want}");
        let body = Target::default();
        let moved = Target {
            moved: true,
            ..body
        };
        let seated = Target {
            seat: Some((7, 0, 3)),
            ..body
        };
        let run = |tilt: &mut DiveTilt, frames: &[(Target, WaterBand)], mut pitch: f32| {
            for &(target, band) in frames {
                tilt.follow(target);
                pitch = tilt.advance(band, false, &options, pitch, dt);
            }
            pitch
        };
        for (old, new) in [(Surface, Submerged), (Submerged, Surface)] {
            for (ways, want) in [
                // The new place there at once.
                ([(moved, new), (body, new), (body, new), (body, new)], from),
                ([(seated, new); 4], from),
                // The point a frame after the step, into the seat and out of it.
                (
                    [(seated, old), (seated, new), (seated, new), (seated, new)],
                    five,
                ),
                (
                    [(seated, old), (seated, old), (body, old), (body, new)],
                    five,
                ),
            ] {
                let mut tilt = DiveTilt::default();
                let pitch = run(&mut tilt, &[(body, old); 4], from);
                let pitch = run(&mut tilt, &ways, pitch);
                let last = ways[3].0;
                near(run(&mut tilt, &[(last, new); 60], pitch), want);
                // It is seen again at the next crossing.
                let turned = run(&mut tilt, &[(last, old); 60], from);
                near(turned, five);
            }
            // A teleport during a turn.
            let mut tilt = DiveTilt::default();
            let pitch = run(&mut tilt, &[(body, old), (body, new), (body, new)], from);
            assert!(pitch > from, "turning: {pitch}");
            let pitch = run(&mut tilt, &[(moved, old); 4], pitch);
            near(run(&mut tilt, &[(body, old); 60], pitch), five);
        }
    }

    /// The turn takes the way over `cameraPitchSmoothSpeed`, is at once in mouse-look, and ends where
    /// something else moves the pitch.
    #[test]
    fn a_dive_s_turn_is_smooth_but_in_mouse_look() {
        let options = CameraOptions::default();
        let from = -50_f32.to_radians();
        let five = -5_f32.to_radians();
        let step = |tilt: &mut DiveTilt, band, looking, pitch, dt| {
            tilt.advance(band, looking, &options, pitch, dt)
        };
        // 45 degrees at 45 a second: half way after half a second.
        let mut tilt = DiveTilt::default();
        step(&mut tilt, WaterBand::Surface, false, from, 0.1);
        let half = step(&mut tilt, WaterBand::Submerged, false, from, 0.5);
        assert!((half - (from + five) / 2.0).abs() < 1e-4, "{half}");
        let end = step(&mut tilt, WaterBand::Submerged, false, half, 0.5);
        assert!((end - five).abs() < 1e-5, "{end}");

        let mut tilt = DiveTilt::default();
        step(&mut tilt, WaterBand::Surface, true, from, 0.1);
        let there = step(&mut tilt, WaterBand::Submerged, true, from, 1.0 / 60.0);
        assert!((there - five).abs() < 1e-5, "{there}");

        let mut tilt = DiveTilt::default();
        step(&mut tilt, WaterBand::Surface, false, from, 0.1);
        step(&mut tilt, WaterBand::Submerged, false, from, 0.5);
        let set = -20_f32.to_radians();
        for _ in 0..9 {
            assert_eq!(step(&mut tilt, WaterBand::Submerged, false, set, 0.2), set);
        }
    }

    /// No liquid is the band test's null return, `+0.0` with both bits clear; the reference's compare
    /// takes a NaN depth for submerged.
    #[test]
    fn a_missing_surface_is_clear_and_a_nan_depth_does_not_poison_the_pivot() {
        assert_eq!(classify(None, 0.0, HUMAN), (WaterBand::Clear, 0.0));
        let (band, d) = classify(Some(f32::NAN), 0.0, HUMAN);
        assert_eq!(band, WaterBand::Submerged);
        let c = corridor(band, d, SWIM_PIVOT);
        let h = pivot_height(&c, reach(&c, SWIM_PIVOT, SWIM_PIVOT), None, Some(HUMAN));
        assert!(h.is_finite(), "the pivot stays finite, got {h}");
    }
}
