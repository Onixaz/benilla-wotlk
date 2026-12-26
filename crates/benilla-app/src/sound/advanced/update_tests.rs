//! The advanced sounds as their callers and the frame pump drive them, against 12340's list.

use super::*;
use crate::net::{GameTime, ServerTime};
use crate::sound::kit::stop_source;
use crate::sound::test_rig::{kit, Rig};
use benilla_formats::SoundKit;

/// The kit under test and a second one of the same row.
const HUM: u32 = 1;
const TWIN: u32 = 3;
/// A plain kit, heard everywhere, that the others duck.
const PLAIN: u32 = 2;
/// A kit on a row of its own.
const RIVAL: u32 = 4;
const ROW: u32 = 9;
const RIVAL_ROW: u32 = 10;

fn row(usage: i32) -> SoundAdvancedRow {
    SoundAdvancedRow {
        id: ROW,
        usage,
        duck: [1.0; 3],
        ..Default::default()
    }
}

/// `HUM` and `TWIN` on `ROW`, `RIVAL` on `RIVAL_ROW`, each of `files` one-second files, heard whole
/// within 10 yd and not at all past 50.
fn rig_of(files: usize, rows: impl IntoIterator<Item = SoundAdvancedRow>) -> Rig {
    let on = |id: u32, advanced_id| SoundKit {
        advanced_id,
        files: (0..files).map(|i| (format!("{id}-{i}.wav"), 1)).collect(),
        min_distance: 10.0,
        ..kit(id, 50.0)
    };
    let kits = [
        on(HUM, ROW),
        on(TWIN, ROW),
        on(RIVAL, RIVAL_ROW),
        kit(PLAIN, 0.0),
    ];
    Rig::with(kits, rows)
}

fn rig(row: SoundAdvancedRow) -> Rig {
    rig_of(1, [row])
}

fn at(x: f32) -> Option<Vec3> {
    Some(Vec3::new(x, 0.0, 0.0))
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 5e-3
}

/// Play `kit` at `pos` with the default properties.
fn play_at(rig: &mut Rig, kit: u32, pos: Option<Vec3>) -> bool {
    rig.play(kit, pos, PlayExtras::default())
}

/// A 2D loop of the plain kit, for the others to duck.
fn play_plain(rig: &mut Rig) {
    let forced = PlayExtras {
        force_loop: true,
        ..default()
    };
    assert!(rig.play(PLAIN, None, forced));
}

/// The amplitudes of `kit`'s channels, oldest first.
fn amps(rig: &mut Rig, kit: u32) -> Vec<f32> {
    let of_kit = rig.out().channels.iter().filter(|c| c.kit == kit);
    of_kit.map(|c| c.mixed().2).collect()
}

/// The amplitude of `kit`'s only channel.
fn amp(rig: &mut Rig, kit: u32) -> f32 {
    let amps = amps(rig, kit);
    assert_eq!(amps.len(), 1, "kit {kit}: {amps:?}");
    amps[0]
}

/// How many channels of `HUM` live.
fn voices(rig: &mut Rig) -> usize {
    amps(rig, HUM).len()
}

/// The frames of `n`, `secs` long each, at which `HUM` starts a play.
fn starts(rig: &mut Rig, n: usize, secs: f32) -> Vec<usize> {
    let mut before = voices(rig);
    let mut starts = Vec::new();
    for frame in 0..n {
        rig.frame(secs);
        let now = voices(rig);
        if now > before {
            starts.push(frame);
        }
        before = now;
    }
    starts
}

/// Set the game clock to `hour:minute` and run a frame of no length.
fn clock(rig: &mut Rig, hour: u8, minute: u8) {
    let clock = GameTime::new(hour, minute, 7, 0.0);
    let scale = clock.timescale();
    rig.world.insert_resource(ServerTime(Some(clock), scale));
    rig.frame(0.0);
}

/// Each play of a repeating sound draws its next interval between the row's two (`0x4cab80`), and
/// the interval runs only while the sound is silent (`0x4cab67`).
#[test]
fn a_repeating_sound_draws_each_interval_and_counts_it_in_silence() {
    let mut rig = rig(SoundAdvancedRow {
        interval: [1000, 4000],
        ..row(USAGE_REPEAT)
    });
    play_at(&mut rig, HUM, at(5.0));
    let starts = starts(&mut rig, 600, 0.1);
    let gaps: Vec<_> = starts.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.len() >= 10, "{gaps:?}");
    // One second of sound, then one to four of silence.
    assert!(gaps.iter().all(|g| (19..=54).contains(g)), "{gaps:?}");
    let (least, most) = (gaps.iter().min(), gaps.iter().max());
    assert!(most.unwrap() - least.unwrap() > 5, "{gaps:?}");
}

/// A row that gives no least interval never changes a loop's take (`0x4ca90a`).
#[test]
fn a_loop_without_a_least_interval_keeps_its_take() {
    for (interval, changes) in [([0, 1000], false), ([1000, 1000], true)] {
        let mut rig = rig_of(
            3,
            [SoundAdvancedRow {
                interval,
                ..row(USAGE_LOOP)
            }],
        );
        play_at(&mut rig, HUM, at(5.0));
        rig.frames(20, 0.1);
        assert_eq!(voices(&mut rig) > 1, changes, "{interval:?}");
    }
}

/// A clock set back passes no time (`0x4ca7db`): the interval goes on from where it stood.
#[test]
fn a_clock_set_back_holds_the_interval() {
    let mut rig = rig(SoundAdvancedRow {
        interval: [90_000, 90_000],
        ..row(USAGE_REPEAT)
    });
    clock(&mut rig, 12, 0);
    play_at(&mut rig, HUM, at(5.0));
    clock(&mut rig, 11, 0);
    clock(&mut rig, 11, 1);
    assert_eq!(voices(&mut rig), 0, "30 s are left");
    clock(&mut rig, 11, 2);
    assert_eq!(voices(&mut rig), 1);
}

/// On the server's clock a row whose hours pass midnight sounds after it, at the hour's volume
/// (`0x4cb67b`, `0x4c9d19`, `0x4caaeb`), and is silent by day.
#[test]
fn hours_past_midnight_sound_on_the_games_clock() {
    const HOUR: i32 = 3_600_000;
    let mut rig = rig(SoundAdvancedRow {
        times: [20 * HOUR, 22 * HOUR, 2 * HOUR, 4 * HOUR],
        ..row(USAGE_LOOP)
    });
    clock(&mut rig, 19, 0);
    play_at(&mut rig, HUM, at(5.0));
    clock(&mut rig, 19, 30);
    assert_eq!(voices(&mut rig), 0);
    clock(&mut rig, 1, 0);
    rig.frames(4, 1.0);
    let whole = amp(&mut rig, HUM);
    assert!(near(whole, 1.0), "{whole}");
    clock(&mut rig, 3, 0);
    let falling = amp(&mut rig, HUM);
    assert!(near(falling, 0.5), "{falling}");
    clock(&mut rig, 21, 0);
    let rising = amp(&mut rig, HUM);
    assert!(near(rising, 0.5), "{rising}");
}

/// A loop whose hours end in silence is cut there, with no fade to run (`0x4ca8a9`, `0x4ca8af`).
#[test]
fn hours_that_end_in_silence_cut_the_loop() {
    let mut rig = rig(SoundAdvancedRow {
        times: [1000, 1000, 3000, 5000],
        ..row(USAGE_LOOP)
    });
    play_at(&mut rig, HUM, at(5.0));
    rig.frames(50, 0.1);
    assert!(near(amp(&mut rig, HUM), 0.0));
    rig.frame(0.1);
    assert_eq!(voices(&mut rig), 0);
}

/// A repeating sound that plays as its hours end rings out (`0x4ca899`), then comes no more
/// (`0x4cab49`).
#[test]
fn a_repeating_sound_rings_out_past_its_hours() {
    let mut rig = rig(SoundAdvancedRow {
        interval: [100, 100],
        times: [0, 0, 500, 500],
        ..row(USAGE_REPEAT)
    });
    play_at(&mut rig, HUM, at(5.0));
    rig.frames(9, 0.1);
    assert_eq!(voices(&mut rig), 1, "0.9 s, past its hours");
    rig.frames(5, 0.1);
    assert_eq!(voices(&mut rig), 0);
    assert!(starts(&mut rig, 30, 0.1).is_empty());
}

/// A one-shot plays as it is added, whatever the hour (`0x4cb88e`).
#[test]
fn a_one_shot_does_not_ask_the_hour() {
    let mut rig = rig(SoundAdvancedRow {
        times: [5000, 5000, 6000, 6000],
        ..row(USAGE_ONCE)
    });
    assert!(play_at(&mut rig, HUM, at(5.0)));
    rig.frame(0.1);
    assert_eq!(voices(&mut rig), 1);
}

/// The random offset moves a sound's hours either way (`0x4cb69e`).
#[test]
fn the_random_offset_starts_a_sound_early_or_late() {
    let mut rig = rig(SoundAdvancedRow {
        times: [10_000, 10_000, 40_000, 40_000],
        random_offset: 5000,
        ..row(USAGE_LOOP)
    });
    for i in 0..12 {
        play_at(&mut rig, HUM, at(3.0 * i as f32));
    }
    rig.frames(49, 0.1);
    assert_eq!(voices(&mut rig), 0, "none before the most it moves");
    rig.frames(50, 0.1);
    let early = voices(&mut rig);
    assert!((1..12).contains(&early), "{early} of 12 early");
    rig.frames(55, 0.1);
    assert_eq!(voices(&mut rig), 12);
}

/// A second kit of a row that sounds nearby is refused: the test asks the row, not the kit
/// (`0x4ca16f`).
#[test]
fn another_kit_of_the_row_nearby_is_refused() {
    let rival = SoundAdvancedRow {
        id: RIVAL_ROW,
        ..row(USAGE_LOOP)
    };
    let mut rig = rig_of(1, [row(USAGE_LOOP), rival]);
    assert!(play_at(&mut rig, HUM, at(5.0)));
    assert!(!play_at(&mut rig, TWIN, at(6.0)));
    assert!(play_at(&mut rig, RIVAL, at(6.0)));
}

/// The near test asks where a moved sound is, not where it began (`0x4cb2d0`).
#[test]
fn the_near_test_follows_a_moved_sound() {
    let mut rig = rig(row(USAGE_LOOP));
    let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
    let ride = PlayExtras {
        source: Some(unit),
        force_loop: true,
        ..default()
    };
    assert!(rig.play(HUM, at(5.0), ride));
    rig.world.get_mut::<Transform>(unit).unwrap().translation.x = 25.0;
    rig.frame(0.1);
    assert!(!play_at(&mut rig, HUM, at(25.0)));
    assert!(play_at(&mut rig, HUM, at(5.0)));
}

/// Without a place a one-shot is 2D (`0x4c9ead`), and a loop sounds from the world's origin
/// (`0x4c9fb6`).
#[test]
fn a_loop_without_a_place_sounds_at_the_origin() {
    let whole = |usage, x| {
        let mut rig = rig(row(usage));
        rig.listen_at(Vec3::new(x, 0.0, 0.0));
        play_at(&mut rig, HUM, None);
        rig.frames(if usage == USAGE_LOOP { 40 } else { 1 }, 0.1);
        amp(&mut rig, HUM)
    };
    assert!(near(whole(USAGE_ONCE, 1000.0), 1.0));
    assert!(near(whole(USAGE_LOOP, 5.0), 1.0));
    let far = whole(USAGE_LOOP, 30.0);
    assert!(far < 0.5, "{far}");
}

/// The sound plays under its row's volume slider, not its caller's (`0x4c9dfb`, `0x4c9f23`).
#[test]
fn the_row_names_the_volume_slider() {
    for (slider, volume) in [(0, 1.0), (1, 0.5), (2, 0.25)] {
        let mut rig = rig(SoundAdvancedRow {
            volume_slider: slider,
            ..row(USAGE_LOOP)
        });
        let config = SoundConfig {
            sfx: 1.0,
            music: 0.5,
            ambience: 0.25,
            ..default()
        };
        rig.world.insert_resource(config);
        play_at(&mut rig, HUM, at(5.0));
        rig.frames(5, 1.0);
        assert!(near(amp(&mut rig, HUM), volume), "slider {slider}");
    }
}

/// The 2D part of a sound does not fall off with distance (`0x8787b0`): whole inside the inner
/// radius, half way down between the two, and the kit's own fall past the outer one.
#[test]
fn the_2d_part_does_not_fall_off() {
    let mut rig = rig(SoundAdvancedRow {
        inner_radius_2d: 20.0,
        outer_radius_2d: 40.0,
        ..row(USAGE_LOOP)
    });
    play_at(&mut rig, HUM, at(0.0).map(|p| p + Vec3::Y * 0.1));
    let mut heard = |x: f32| {
        rig.listen_at(Vec3::new(x, 0.1, 0.0));
        rig.frames(5, 1.0);
        amp(&mut rig, HUM)
    };
    assert!(near(heard(19.0), 1.0));
    let fall = |x: f32| math::fmod_rolloff(x * x, 10.0);
    assert!(near(heard(30.0), 1.0 + (fall(30.0) - 1.0) * 0.5));
    assert!(near(heard(41.0), fall(41.0)));
}

/// A row with no outer radius is 3D inside its inner one too (`0x4ca973`), and never ducks from the
/// update, whose near test it skips.
#[test]
fn no_outer_radius_is_3d_and_ducks_nothing() {
    let ducking = |outer_radius_2d| {
        let mut rig = rig(SoundAdvancedRow {
            inner_radius_2d: 30.0,
            outer_radius_2d,
            duck: [0.0; 3],
            influence: [30.0, 30.0],
            ..row(USAGE_LOOP)
        });
        play_plain(&mut rig);
        play_at(&mut rig, HUM, at(20.0));
        rig.frames(5, 1.0);
        (amp(&mut rig, HUM), amp(&mut rig, PLAIN))
    };
    let (own, other) = ducking(40.0);
    assert!(near(own, 1.0) && near(other, 0.0), "{own} {other}");
    let (own, other) = ducking(0.0);
    assert!(own < 0.5 && near(other, 1.0), "{own} {other}");
}

/// A sound without a place ducks wherever the listener stands (`0x4ca580`), and the levels come
/// back over the row's time once it ends (`0x4ca0b0`, `0x4ca678`).
#[test]
fn a_one_shot_without_a_place_ducks_everywhere() {
    let mut rig = rig(SoundAdvancedRow {
        duck: [0.25, 1.0, 1.0],
        duck_ms: [0, 1500],
        influence: [1.0, 1.0],
        ..row(USAGE_ONCE)
    });
    rig.listen_at(Vec3::new(5000.0, 0.0, 0.0));
    play_plain(&mut rig);
    assert!(play_at(&mut rig, HUM, None));
    rig.frame(0.1);
    assert!(near(amp(&mut rig, PLAIN), 0.25));
    while voices(&mut rig) > 0 {
        rig.frame(0.1);
    }
    rig.frames(6, 0.1);
    let back = amp(&mut rig, PLAIN);
    assert!((0.5..0.85).contains(&back), "{back}");
    rig.frames(10, 0.1);
    assert!(near(amp(&mut rig, PLAIN), 1.0));
}

/// A one-shot past its kit's range still ducks where its influence reaches (`0x4cb8a5`).
#[test]
fn a_one_shot_too_far_to_hear_still_ducks() {
    for (reach, level) in [(100.0, 0.25), (55.0, 1.0)] {
        let mut rig = rig(SoundAdvancedRow {
            duck: [0.25, 1.0, 1.0],
            influence: [reach, reach],
            ..row(USAGE_ONCE)
        });
        play_plain(&mut rig);
        play_at(&mut rig, HUM, at(60.0));
        rig.frames(5, 0.1);
        assert!(near(amp(&mut rig, PLAIN), level), "{reach}");
        rig.frames(10, 0.1);
        assert!(near(amp(&mut rig, PLAIN), 1.0), "it has ended");
    }
}

/// The ducking starts no farther out than the outer influence (`0x4cb7b7`).
#[test]
fn the_outer_influence_bounds_the_inner_one() {
    let mut rig = rig(SoundAdvancedRow {
        duck: [0.0, 1.0, 1.0],
        influence: [30.0, 10.0],
        ..row(USAGE_ONCE)
    });
    play_plain(&mut rig);
    play_at(&mut rig, HUM, at(20.0));
    rig.frame(0.1);
    assert!(near(amp(&mut rig, PLAIN), 1.0));
}

/// A ducking level outside 0 to 1 ducks nothing (`0x4cb767`, `0x4cb785`), beside one that does.
#[test]
fn a_level_out_of_bounds_ducks_nothing() {
    let mut rig = rig(SoundAdvancedRow {
        duck: [0.5, -1.0, 3.0],
        ..row(USAGE_ONCE)
    });
    play_at(&mut rig, HUM, None);
    rig.frame(0.1);
    let mut duck = |c| rig.out().advanced.duck(c, None);
    assert_eq!(duck(SoundCategory::Sfx), 0.5);
    assert_eq!(duck(SoundCategory::Music), 1.0);
    assert_eq!(duck(SoundCategory::Ambience), 1.0);
}

/// Of two ducking sounds the lower level counts (`0x4ca024`). The later one hears neither its own
/// nor the one listed ahead of it (`0x4ca014`); the earlier one hears the later.
#[test]
fn two_ducking_sounds_count_the_lower_level() {
    let ducks = |id, level| SoundAdvancedRow {
        id,
        duck: [level, 1.0, 1.0],
        ..row(USAGE_ONCE)
    };
    let mut rig = rig_of(1, [ducks(ROW, 0.5), ducks(RIVAL_ROW, 0.25)]);
    play_plain(&mut rig);
    play_at(&mut rig, HUM, None);
    rig.frame(0.1);
    assert!(near(amp(&mut rig, PLAIN), 0.5));
    play_at(&mut rig, RIVAL, None);
    rig.frame(0.1);
    assert!(near(amp(&mut rig, PLAIN), 0.25));
    assert!(near(amp(&mut rig, HUM), 0.25));
    assert!(near(amp(&mut rig, RIVAL), 1.0));
    // The lower one ahead of the other counts too.
    let mut rig = rig_of(1, [ducks(ROW, 0.25), ducks(RIVAL_ROW, 0.5)]);
    play_plain(&mut rig);
    play_at(&mut rig, HUM, None);
    play_at(&mut rig, RIVAL, None);
    rig.frame(0.1);
    assert!(near(amp(&mut rig, PLAIN), 0.25));
}

/// A stopped ducking loop leaves at once, and what it held comes back over the row's time, not
/// with a jump (`0x4ca0b0`).
#[test]
fn a_stopped_loops_ducking_eases_back() {
    let mut rig = rig(SoundAdvancedRow {
        duck: [0.0, 1.0, 1.0],
        duck_ms: [0, 2000],
        influence: [30.0, 30.0],
        outer_radius_2d: 1.0,
        ..row(USAGE_LOOP)
    });
    let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
    let ride = PlayExtras {
        source: Some(unit),
        ..default()
    };
    play_plain(&mut rig);
    rig.play(HUM, at(5.0), ride);
    rig.frames(5, 0.1);
    assert!(near(amp(&mut rig, PLAIN), 0.0));
    stop_source(rig.out(), unit);
    rig.frame(1.0);
    assert!(near(amp(&mut rig, PLAIN), 0.5));
    rig.frame(1.1);
    assert!(near(amp(&mut rig, PLAIN), 1.0));
}

/// The cone's inner angle is no wider than its outer one (`0x4cb7f9`): past the outer one the sound
/// has its outside volume.
#[test]
fn the_outer_angle_bounds_the_inner_one() {
    let mut rig = rig(SoundAdvancedRow {
        cone_angles: [360.0, 90.0],
        cone_outside_volume: 0.25,
        ..row(USAGE_LOOP)
    });
    let facing = PlayExtras {
        facing: Vec3::Z,
        ..default()
    };
    rig.play(HUM, at(5.0), facing);
    rig.frames(5, 1.0);
    assert!(near(amp(&mut rig, HUM), 0.25), "the listener is beside it");
}

/// The ducking that began inside the inner influence holds out to the outer one, and does not begin
/// between the two (`0x4ca5c4`, `0x4ca5cc`).
#[test]
fn a_ducking_holds_out_to_the_outer_influence() {
    let mut rig = rig_of(
        1,
        [SoundAdvancedRow {
            duck: [0.25, 0.25, 1.0],
            influence: [10.0, 20.0],
            outer_radius_2d: 1.0,
            ..row(USAGE_LOOP)
        }],
    );
    play_plain(&mut rig);
    play_at(&mut rig, HUM, at(15.0));
    let mut at_x = |x: f32| {
        rig.listen_at(Vec3::new(x, 0.0, 0.0));
        rig.frames(5, 0.1);
        amp(&mut rig, PLAIN)
    };
    assert!(near(at_x(0.0), 1.0), "never inside the inner one");
    assert!(near(at_x(7.0), 0.25));
    assert!(near(at_x(0.0), 0.25), "it holds");
    assert!(near(at_x(-6.0), 1.0));
    // A one-shot asks to duck wherever it starts, and does not between the two.
    let mut rig = rig_of(
        1,
        [SoundAdvancedRow {
            duck: [0.25, 1.0, 1.0],
            influence: [10.0, 20.0],
            ..row(USAGE_ONCE)
        }],
    );
    play_plain(&mut rig);
    play_at(&mut rig, HUM, at(15.0));
    rig.frames(5, 0.1);
    assert!(near(amp(&mut rig, PLAIN), 1.0));
}

/// Inside its 2D radius a sound does not fall off, past its kit's cutoff too (`0x4ca9c1`).
#[test]
fn a_2d_radius_past_the_cutoff_is_heard() {
    for (radius, live) in [(80.0, true), (40.0, false)] {
        let mut rig = rig(SoundAdvancedRow {
            inner_radius_2d: radius,
            outer_radius_2d: radius,
            ..row(USAGE_LOOP)
        });
        play_at(&mut rig, HUM, at(60.0));
        rig.frames(5, 1.0);
        assert_eq!(voices(&mut rig) == 1, live, "{radius}");
        assert!(!live || near(amp(&mut rig, HUM), 1.0));
    }
}
