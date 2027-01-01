//! A load's end arms its hold (`0x73b7a6`, `0x73b86d`), also while the spell's cast hold asks for
//! the load.

use super::*;
use crate::units::creature_anim::AutoRepeatArmed;
use benilla_session::net::SelfPlayer;

const BOW: (u8, u8) = (2, 2);
const CROSSBOW: (u8, u8) = (2, 18);
const THROWN: (u8, u8) = (2, 16);

fn model() -> ModelAnimations {
    ModelAnimations {
        clips: [0, 46, 51, 105, 106, 109, 110, 111, 112]
            .map(|id| clip(id, 0, matches!(id, 0 | 51 | 109 | 110 | 111)))
            .to_vec(),
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    }
}

/// A drawn, auto-repeating shooter under a cast hold of `anim`, as Auto Shot (75) leaves one.
fn shooter(app: &mut App, ranged: (u8, u8), anim: u16) -> Entity {
    let unit = app
        .world_mut()
        .spawn((
            model(),
            AnimPlayer::default(),
            AnimDriver::default(),
            SelfPlayer,
            Wielded {
                ranged: Some(ranged),
                ..Default::default()
            },
            AutoRepeatArmed,
            CastHold {
                anim_id: anim,
                spell_id: 75,
                ranged: true,
                start_anim: None,
                seq: 1,
                play: Default::default(),
            },
        ))
        .id();
    app.world_mut().write_message(SheathRequest {
        entity: unit,
        state: 2,
    });
    app.update();
    app.update();
    unit
}

fn gait(app: &App, unit: Entity) -> Option<u16> {
    app.world().entity(unit).get::<AnimDriver>().unwrap().gait
}

/// Runs the base clip out; the driver reads a completion a frame late.
fn run_out(app: &mut App) {
    advance(app, 1000);
    app.update();
}

#[test]
fn a_loads_end_arms_its_hold_under_the_cast_hold() {
    for (ranged, load, hold) in [(BOW, 105, 109), (CROSSBOW, 106, 110)] {
        let mut app = app();
        let unit = shooter(&mut app, ranged, load);
        assert_eq!(gait(&app, unit), Some(load), "the pull");
        for pass in 0..3 {
            run_out(&mut app);
            assert_eq!(
                gait(&app, unit),
                Some(hold),
                "the hold, pass {pass} of {hold}"
            );
        }
    }
}

#[test]
fn each_shot_leaves_the_hold_and_loads_again() {
    for (ranged, load, hold) in [(BOW, 105, 109), (CROSSBOW, 106, 110)] {
        let mut app = app();
        let unit = shooter(&mut app, ranged, load);
        run_out(&mut app);
        for seq in 1..=2 {
            assert_eq!(gait(&app, unit), Some(hold));
            app.world_mut().write_message(EmoteAnim {
                entity: unit,
                anim_id: 46,
                seq,
                via_player: false,
                play: Default::default(),
            });
            app.update();
            let mode = app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
            assert_eq!(
                mode,
                super::super::select::Mode::Swing {
                    id: 46,
                    under: None
                },
                "the shot plays from the hold"
            );
            run_out(&mut app);
            // The shot's end only puts its mode down; the next frame picks.
            app.update();
            assert_eq!(gait(&app, unit), Some(load), "the next pull");
            run_out(&mut app);
            assert_eq!(gait(&app, unit), Some(hold), "and its hold");
        }
    }
}

/// The thrown load's arm (`0x73b885`) is conditional, and any other held anim has none.
#[test]
fn another_cast_hold_keeps_its_anim() {
    for (ranged, anim) in [(BOW, 51), (THROWN, 112)] {
        let mut app = app();
        let unit = shooter(&mut app, ranged, anim);
        for _ in 0..2 {
            run_out(&mut app);
            assert_eq!(gait(&app, unit), Some(anim));
        }
    }
}
