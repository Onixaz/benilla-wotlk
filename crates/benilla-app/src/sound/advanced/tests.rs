use super::*;
use crate::sound::kit::{stop_all, stop_source, Latch};
use crate::sound::test_rig::{kit, Rig};
use benilla_formats::{sound_kit_flags, SoundKit};

const HUM: u32 = 1;
const ROW: u32 = 9;

/// `HUM` heard within 50 yd, its row and `files` files.
fn hum(files: usize) -> SoundKit {
    SoundKit {
        advanced_id: ROW,
        files: (0..files).map(|i| (format!("hum{i}.wav"), 1)).collect(),
        ..kit(HUM, 50.0)
    }
}

fn row(usage: i32) -> SoundAdvancedRow {
    SoundAdvancedRow {
        id: ROW,
        usage,
        duck: [1.0; 3],
        ..Default::default()
    }
}

fn rig(row: SoundAdvancedRow) -> Rig {
    Rig::with([hum(1), kit(2, 50.0)], [row])
}

fn at(x: f32) -> Option<Vec3> {
    Some(Vec3::new(x, 0.0, 0.0))
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 2e-3
}

/// The gain of channel `i`'s place at the listener, its rolloff being `attenuation`.
fn heard(rig: &mut Rig, i: usize, attenuation: f32) -> f32 {
    let listener = rig.world.resource::<crate::sound::AudioListener>().pos;
    let c = &rig.out().channels[i];
    let pos = c.pos().expect("placed");
    c.mixed().1.attenuated(attenuation, listener, pos)
}

/// The fade levels of `HUM`'s channels, oldest first.
fn levels(rig: &mut Rig) -> Vec<f32> {
    let hums = rig.out().channels.iter().filter(|c| c.kit == HUM);
    hums.map(|c| c.fade.map_or(1.0, |f| f.level())).collect()
}

fn listed(rig: &mut Rig) -> usize {
    rig.out().advanced.sounds.len()
}

/// Usage 0 loops in the list: it starts at the next update, fades in over 3 s, and never ends by
/// itself, though its kit does not loop.
#[test]
fn a_loop_starts_at_the_update_and_fades_in_over_three_seconds() {
    let mut rig = rig(row(USAGE_LOOP));
    assert!(rig.play(HUM, at(5.0), PlayExtras::default()));
    assert!(levels(&mut rig).is_empty(), "the update plays it");
    rig.frame(0.0);
    assert_eq!(levels(&mut rig), [0.0]);
    rig.frame(1.5);
    assert!(near(levels(&mut rig)[0], 0.5));
    rig.frames(4, 1.0);
    assert_eq!(levels(&mut rig), [1.0]);
    assert_eq!(rig.out().channels[0].mixed().0.map(|t| t.number), Some(1));
}

/// Usage 1 plays once each interval, the first after one, and rings out between.
#[test]
fn a_repeating_sound_plays_once_each_interval() {
    let mut rig = rig(SoundAdvancedRow {
        interval: [2000, 2000],
        ..row(USAGE_REPEAT)
    });
    assert!(rig.play(HUM, at(5.0), PlayExtras::default()));
    let mut plays = Vec::new();
    for _ in 0..70 {
        rig.frame(0.1);
        plays.push(levels(&mut rig).len());
    }
    let starts = plays.windows(2).filter(|w| w == &[0, 1]).count();
    assert_eq!(starts, 2, "{plays:?}");
    assert!(plays[..20].iter().all(|&n| n == 0), "{plays:?}");
    assert_eq!(listed(&mut rig), 1);
}

/// Usage 2 plays at once, and the end of its sound ends it.
#[test]
fn a_one_shot_plays_at_once_and_leaves() {
    let mut rig = rig(row(USAGE_ONCE));
    assert!(rig.play(HUM, at(5.0), PlayExtras::default()));
    assert_eq!(levels(&mut rig).len(), 1);
    rig.frame(0.5);
    assert_eq!(levels(&mut rig), [1.0], "0.01 s in");
    rig.frames(3, 0.5);
    assert_eq!((listed(&mut rig), levels(&mut rig).len()), (0, 0));
}

/// A one-shot out of range that ducks nothing is not opened, and the caller hears of it.
#[test]
fn a_one_shot_out_of_range_is_not_opened() {
    let mut rig = rig(row(USAGE_ONCE));
    assert!(!rig.play(HUM, at(60.0), PlayExtras::default()));
    assert_eq!(listed(&mut rig), 0);
}

/// A usage past 2 plays nothing (`0x4c9de4`), and a kit whose row is missing is silent
/// (`0x4cb58c`).
#[test]
fn an_unknown_usage_and_a_missing_row_are_silent() {
    let mut rig = rig(row(3));
    rig.play(HUM, at(5.0), PlayExtras::default());
    rig.frames(3, 0.1);
    assert!(levels(&mut rig).is_empty());
    let mut rig = Rig::with([hum(1)], []);
    assert!(!rig.play(HUM, at(5.0), PlayExtras::default()));
    assert_eq!(listed(&mut rig), 0);
}

/// The caller's loop mode makes any usage a loop (`0x4cb6b1`).
#[test]
fn the_caller_can_force_a_loop() {
    let mut looped = rig(row(USAGE_ONCE));
    let force = PlayExtras {
        force_loop: true,
        ..default()
    };
    assert!(looped.play(HUM, at(5.0), force));
    looped.frames(5, 1.0);
    assert_eq!(levels(&mut looped), [1.0]);
}

/// Several files on an interval change the take: the old one fades out over 3 s under the new
/// one's fade-in (`0x4ca926`). One file never changes.
#[test]
fn a_loop_of_several_files_changes_its_take() {
    let row = SoundAdvancedRow {
        interval: [5000, 5000],
        ..row(USAGE_LOOP)
    };
    let mut rig = Rig::with([hum(3)], [row]);
    rig.play(HUM, at(5.0), PlayExtras::default());
    rig.frames(51, 0.1);
    rig.frame(0.0);
    assert_eq!(levels(&mut rig).len(), 1);
    rig.frames(15, 0.1);
    let both = levels(&mut rig);
    assert_eq!(both.len(), 2, "{both:?}");
    assert!((both[0] + both[1] - 1.0).abs() < 0.08, "{both:?}");
    rig.frames(20, 0.1);
    assert_eq!(levels(&mut rig).len(), 1);

    let mut one = self::rig(row);
    one.play(HUM, at(5.0), PlayExtras::default());
    one.frames(80, 0.1);
    assert_eq!(one.out().channels[0].mixed().0.map(|t| t.number), Some(1));
}

/// A take played over keeps its 2D part and place through its fade (`0x4ca94d`, `0x4caa17`), while
/// its cone still turns with the listener (`0x8dcf80`).
#[test]
fn an_old_take_keeps_its_2d_part_and_its_place() {
    let row = SoundAdvancedRow {
        interval: [2000, 2000],
        inner_radius_2d: 10.0,
        outer_radius_2d: 20.0,
        cone_angles: [90.0, 180.0],
        cone_outside_volume: 0.25,
        ..row(USAGE_LOOP)
    };
    let mut rig = Rig::with([hum(3)], [row]);
    let unit = rig.world.spawn(Transform::from_xyz(30.0, 0.0, 0.0)).id();
    let ride = PlayExtras {
        source: Some(unit),
        force_loop: true,
        facing: Vec3::X,
        ..default()
    };
    rig.play(HUM, at(30.0), ride);
    rig.frames(22, 0.1);
    assert_eq!(levels(&mut rig).len(), 2);
    let pans = |rig: &mut Rig| {
        let channels = rig.out().channels.iter();
        channels.map(|c| c.mixed().1.pan).collect::<Vec<_>>()
    };
    assert_eq!(pans(&mut rig), [1.0, 1.0]);
    rig.world.get_mut::<Transform>(unit).unwrap().translation.x = 15.0;
    rig.frame(0.1);
    assert_eq!(pans(&mut rig), [1.0, 0.5]);
    assert_eq!(rig.out().channels[0].pos(), at(30.0));
    assert_eq!(rig.out().channels[1].pos(), at(15.0));
    assert!(near(heard(&mut rig, 0, 1.0), 0.25), "behind the old take");
    rig.listen_at(Vec3::new(45.0, 0.0, 0.0));
    rig.frame(0.0);
    assert!(near(heard(&mut rig, 0, 1.0), 1.0), "in front of it");
}

/// A loop refused a voice, at its start or its take change, plays on without one and is heard once
/// a voice is free, its variations unspent.
#[test]
fn a_loop_refused_a_voice_comes_back() {
    let row = SoundAdvancedRow {
        interval: [2000, 2000],
        ..row(USAGE_LOOP)
    };
    let mut rig = Rig::with([hum(3), kit(2, 50.0)], [row]);
    let other = PlayExtras {
        force_loop: true,
        ..default()
    };
    rig.play(HUM, at(5.0), PlayExtras::default());
    rig.frames(15, 0.1);
    assert!(rig.play(2, at(5.0), other));
    rig.out().engine.voices = 2;
    let left = |rig: &mut Rig| rig.world.resource::<SoundKits>().picks_left(HUM);
    let spent = left(&mut rig);
    rig.frames(20, 0.1);
    assert_eq!(listed(&mut rig), 1, "it stays in the list");
    assert_eq!(levels(&mut rig).len(), 1, "the old take alone");
    let denied = rig.out().voices_denied;
    assert_eq!(denied, 0, "it asks for a voice before it plays");
    assert_eq!(left(&mut rig), spent, "no variation goes to a refusal");
    rig.frames(10, 0.1);
    let level = levels(&mut rig);
    assert_eq!(level.len(), 1, "it is back in the old take's voice");
    assert!(rig
        .out()
        .channels
        .iter()
        .any(|c| c.kit == HUM && c.live_take().is_some()));
}

/// A sound is all 2D inside its inner radius, all 3D past the outer one, and between in between.
#[test]
fn a_sound_turns_2d_as_the_listener_comes_near() {
    let mut rig = rig(SoundAdvancedRow {
        inner_radius_2d: 10.0,
        outer_radius_2d: 20.0,
        ..row(USAGE_LOOP)
    });
    rig.play(HUM, at(0.0).map(|p| p + Vec3::Y), PlayExtras::default());
    for (x, pan) in [(5.0, 0.0), (15.0, 0.5), (30.0, 1.0)] {
        rig.listen_at(Vec3::new(x, 1.0, 0.0));
        rig.frames(2, 0.1);
        assert!(near(rig.out().channels[0].mixed().1.pan, pan), "{x}");
    }
}

/// A sound with no outer 2D radius is 3D however near, inside its inner one too (`0x4ca973`).
#[test]
fn no_2d_radius_is_all_3d() {
    let mut rig = rig(SoundAdvancedRow {
        inner_radius_2d: 10.0,
        ..row(USAGE_LOOP)
    });
    rig.play(HUM, at(1.0), PlayExtras::default());
    rig.frames(2, 0.1);
    assert_eq!(rig.out().channels[0].mixed().1.pan, 1.0);
}

/// In front the cone is whole, behind it is its outside volume.
#[test]
fn a_cone_quiets_the_sound_behind_it() {
    let mut rig = rig(SoundAdvancedRow {
        cone_angles: [90.0, 180.0],
        cone_outside_volume: 0.25,
        ..row(USAGE_LOOP)
    });
    let facing = PlayExtras {
        facing: Vec3::X,
        ..default()
    };
    rig.play(HUM, at(10.0), facing);
    rig.frames(40, 0.1);
    let mut amp = |x: f32| {
        rig.listen_at(Vec3::new(x, 0.0, 0.0));
        rig.frame(0.1);
        heard(&mut rig, 0, 1.0)
    };
    assert!(near(amp(20.0), 1.0));
    assert!(near(amp(0.0), 0.25));
}

/// A kit effect's advanced sound follows the effect's unit, its next sound takes the handle
/// (`0x4c6c96`), and its end stops a loop (`0x6f885d`) and lets a one-shot ring out (`0x6f8868`).
#[test]
fn an_effects_advanced_sound_is_on_its_handle() {
    for (usage, after) in [(USAGE_LOOP, 0), (USAGE_REPEAT, 1), (USAGE_ONCE, 1)] {
        let mut rig = rig(row(usage));
        let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
        let root = rig.world.spawn(Transform::default()).id();
        let effect = PlayExtras {
            follow: Follow::Object(unit),
            handle_of: Some(root),
            stacks: true,
            ..default()
        };
        assert!(rig.play(HUM, at(5.0), effect));
        rig.frame(0.1);
        assert!(rig.play(HUM, at(5.0), effect));
        assert_eq!(listed(&mut rig), 1, "{usage}: one handle");
        rig.frame(0.1);
        let there = Vec3::new(9.0, 0.0, 0.0);
        *rig.world.get_mut::<Transform>(unit).unwrap() = Transform::from_translation(there);
        rig.frame(0.1);
        assert_eq!(rig.out().channels[0].pos(), Some(there), "{usage}");
        rig.world.despawn(root);
        rig.frame(0.1);
        let left = (listed(&mut rig), levels(&mut rig).len());
        assert_eq!(left, (0, after), "{usage}: past the effect");
        rig.world.get_mut::<Transform>(unit).unwrap().translation.x = 12.0;
        rig.frame(0.1);
        for c in &rig.out().channels {
            assert_eq!(c.pos(), at(12.0), "{usage}: it rings out on its unit");
        }
    }
}

const HOUR: i32 = 3_600_000;

fn advanced(row: SoundAdvancedRow) -> AdvancedSound {
    let mut list = AdvancedSounds::default();
    let request = Request {
        kit: HUM,
        files: 1,
        cutoff: 50.0,
        pos: None,
        facing: Vec3::ZERO,
        tag: Tag::default(),
        follows: None,
        force_loop: false,
        stacks: false,
    };
    let mut kits = SoundKits::new(benilla_formats::SoundKitCatalog::empty_for_tests());
    list.add(row, request, &mut kits);
    list.sounds.remove(0)
}

/// The hours rise from A to B and fall from C to D, over midnight too (`0x4cb66a`).
#[test]
fn a_sound_keeps_its_hours_over_midnight() {
    let s = advanced(SoundAdvancedRow {
        times: [20 * HOUR, 22 * HOUR, 2 * HOUR, 4 * HOUR],
        ..row(USAGE_LOOP)
    });
    for (hour, volume) in [(21, 0.5), (23, 1.0), (1, 1.0), (3, 0.5)] {
        assert!(s.in_hours(hour * HOUR), "{hour}");
        assert!(near(s.volume_at(hour * HOUR), volume), "{hour}");
    }
    assert!(!s.in_hours(19 * HOUR) && !s.in_hours(5 * HOUR));
}

/// The random offset moves the window and its slopes alike.
#[test]
fn a_random_offset_moves_the_slopes_with_the_window() {
    let mut s = advanced(SoundAdvancedRow {
        times: [6 * HOUR, 8 * HOUR, 18 * HOUR, 20 * HOUR],
        ..row(USAGE_LOOP)
    });
    s.offset = HOUR;
    assert!(!s.in_hours(6 * HOUR) && s.in_hours(7 * HOUR));
    assert!(near(s.volume_at(7 * HOUR), 0.0));
    assert!(near(s.volume_at(8 * HOUR), 0.5));
    assert!(near(s.volume_at(20 * HOUR), 0.5));
    let sudden = [6 * HOUR, 6 * HOUR, 18 * HOUR, 18 * HOUR];
    (s.row.times, s.offset) = (sudden, 0);
    assert_eq!([6, 18].map(|h| s.volume_at(h * HOUR)), [1.0, 0.0]);
}

/// Out of its hours a loop is silent, and one that they end leaves the list with its fade.
#[test]
fn the_end_of_its_hours_ends_a_loop() {
    let mut rig = rig(SoundAdvancedRow {
        times: [1000, 1000, 60_000, 60_000],
        ..row(USAGE_LOOP)
    });
    rig.play(HUM, at(5.0), PlayExtras::default());
    rig.frame(0.5);
    assert_eq!((levels(&mut rig).len(), listed(&mut rig)), (0, 1));
    rig.frames(6, 1.0);
    assert_eq!(levels(&mut rig), [1.0]);
    rig.frame(53.4);
    rig.frame(0.2);
    assert_eq!(levels(&mut rig).len(), 1, "it fades");
    rig.frames(4, 1.0);
    assert_eq!((levels(&mut rig).len(), listed(&mut rig)), (0, 0));
}

/// Two of one row nearer than the square root of 6 are one, unless the caller does not mind.
#[test]
fn a_second_sound_of_the_row_nearby_is_refused() {
    let mut rig = rig(row(USAGE_LOOP));
    assert!(rig.play(HUM, at(5.0), PlayExtras::default()));
    assert!(!rig.play(HUM, at(7.4), PlayExtras::default()));
    assert!(rig.play(HUM, at(7.5), PlayExtras::default()));
    let stacks = PlayExtras {
        stacks: true,
        ..default()
    };
    assert!(rig.play(HUM, at(5.0), stacks));
    assert!(rig.play(HUM, None, PlayExtras::default()), "no place");
    assert_eq!(listed(&mut rig), 4);
}

/// The amplitude of kit 2's channel.
fn other(rig: &mut Rig) -> f32 {
    let mut of = rig.out().channels.iter().filter(|c| c.kit == 2);
    of.next().expect("kit 2 plays").mixed().2
}

/// A ducking loop brings the others down over its time once the listener comes inside its inner
/// influence, keeps itself whole, and lets them back up once he leaves the outer one.
#[test]
fn a_ducking_sound_lowers_the_others_and_lets_them_back() {
    let mut rig = rig(SoundAdvancedRow {
        duck: [0.2, 0.5, 1.0],
        influence: [10.0, 20.0],
        outer_radius_2d: 1.0,
        duck_ms: [1000, 2000],
        ..row(USAGE_LOOP)
    });
    let force = PlayExtras {
        force_loop: true,
        ..default()
    };
    rig.play(2, at(0.0), force);
    rig.play(HUM, at(15.0), PlayExtras::default());
    rig.frames(4, 1.0);
    let whole = other(&mut rig);
    assert_eq!(rig.out().advanced.duck(SoundCategory::Sfx, None), 1.0);
    rig.listen_at(Vec3::new(7.0, 0.0, 0.0));
    rig.frame(0.0);
    rig.frame(0.4);
    let duck = |rig: &mut Rig, c| rig.out().advanced.duck(c, None);
    assert!(near(duck(&mut rig, SoundCategory::Sfx), 0.6));
    rig.frame(2.0);
    assert!(near(duck(&mut rig, SoundCategory::Sfx), 0.2));
    assert!(near(duck(&mut rig, SoundCategory::Music), 0.5));
    assert_eq!(duck(&mut rig, SoundCategory::Ambience), 1.0);
    assert!(near(other(&mut rig), 0.2 * whole));
    let own = rig.out().advanced.sounds[0].id;
    assert_eq!(rig.out().advanced.duck(SoundCategory::Sfx, Some(own)), 1.0);
    // Between the two influences it holds; past the outer one it lets go, over 2 s.
    rig.listen_at(Vec3::new(0.0, 0.0, 0.0));
    rig.frames(4, 0.5);
    assert!(near(duck(&mut rig, SoundCategory::Sfx), 0.2));
    rig.listen_at(Vec3::new(-6.0, 0.0, 0.0));
    rig.frame(0.0);
    rig.frame(1.0);
    assert!(near(duck(&mut rig, SoundCategory::Sfx), 0.7));
    rig.frame(1.0);
    assert!(rig.out().advanced.suppressors.is_empty());
}

/// A one-shot ducks from its first moment to its last (`0x4cb8a5`), and the removal brings the
/// levels back.
#[test]
fn a_one_shot_ducks_while_it_plays() {
    let mut rig = rig(SoundAdvancedRow {
        duck: [1.0, 0.0, 1.0],
        duck_ms: [0, 0],
        influence: [30.0, 30.0],
        ..row(USAGE_ONCE)
    });
    rig.play(HUM, at(5.0), PlayExtras::default());
    rig.frame(0.1);
    assert_eq!(rig.out().advanced.duck(SoundCategory::Music, None), 0.0);
    rig.frames(4, 0.5);
    assert_eq!(rig.out().advanced.duck(SoundCategory::Music, None), 1.0);
}

/// Out of range a loop holds no channel; back in range it stands where its fade is.
#[test]
fn a_loop_out_of_range_keeps_only_its_fade() {
    let mut rig = rig(row(USAGE_LOOP));
    rig.play(HUM, at(60.0), PlayExtras::default());
    rig.frame(0.0);
    rig.frame(1.5);
    assert_eq!((levels(&mut rig).len(), listed(&mut rig)), (0, 1));
    rig.listen_at(Vec3::new(20.0, 0.0, 0.0));
    rig.frame(0.0);
    assert!(near(levels(&mut rig)[0], 0.5));
    rig.listen_at(Vec3::ZERO);
    rig.frame(0.3);
    assert!(levels(&mut rig).is_empty());
    rig.frame(0.3);
    rig.listen_at(Vec3::new(20.0, 0.0, 0.0));
    rig.frame(0.0);
    let level = levels(&mut rig);
    assert!(level[0] > 0.6 && level[0] < 0.75, "{level:?}");
}

/// A loop follows its source; its owner's stop ends it, channel and all.
#[test]
fn a_loop_rides_its_source_and_ends_with_it() {
    let mut rig = rig(row(USAGE_LOOP));
    let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
    let ride = PlayExtras {
        source: Some(unit),
        force_loop: true,
        ..default()
    };
    rig.play(HUM, at(5.0), ride);
    rig.frame(0.1);
    rig.world.get_mut::<Transform>(unit).unwrap().translation.x = 9.0;
    rig.frame(0.1);
    assert_eq!(rig.out().channels[0].mixed().1.pos, at(9.0));
    assert_eq!(stop_source(rig.out(), unit), 1);
    assert_eq!((levels(&mut rig).len(), listed(&mut rig)), (0, 0));
}

/// The world's end drops the list and its ducking; a restart keeps the loops, which play again.
#[test]
fn a_restart_keeps_the_loops_and_a_teardown_drops_them() {
    let mut rig = rig(SoundAdvancedRow {
        duck: [0.5; 3],
        influence: [30.0, 30.0],
        outer_radius_2d: 1.0,
        ..row(USAGE_LOOP)
    });
    rig.play(HUM, at(5.0), PlayExtras::default());
    rig.frames(3, 0.1);
    assert_eq!(rig.out().advanced.suppressors.len(), 1);
    stop_all(rig.out());
    assert!(rig.out().advanced.suppressors.is_empty());
    rig.frame(0.1);
    assert_eq!(levels(&mut rig).len(), 1);
    crate::sound::kit::clear_advanced(rig.out());
    assert_eq!(listed(&mut rig), 0);
    rig.frames(4, 0.3);
    assert!(levels(&mut rig).is_empty(), "it fades out over 0.5 s");
}

/// A kit that does not double plays once, its advanced loops included (`0x4c6c63`).
#[test]
fn a_kit_that_does_not_double_holds_one_channel() {
    let single = || SoundKit {
        flags: sound_kit_flags::NO_DUPLICATES,
        ..hum(1)
    };
    let mut rig = Rig::with([single()], [row(USAGE_LOOP)]);
    rig.play(HUM, at(5.0), PlayExtras::default());
    rig.play(HUM, at(15.0), PlayExtras::default());
    rig.frames(2, 0.1);
    assert_eq!(levels(&mut rig).len(), 1);
    let mut rig = Rig::with([single()], [row(USAGE_LOOP)]);
    rig.play(HUM, at(60.0), PlayExtras::default());
    rig.frame(0.1);
    let second = rig.play(HUM, at(5.0), PlayExtras::default());
    assert!(!second, "the first plays on out of range");
}

/// A loop refused beside a plain copy of its kit waits in silence, near or far, and fades in from
/// nothing once the copy is stopped (`0x4c6c63`, `0x4cab55`).
#[test]
fn a_loop_refused_beside_a_copy_fades_in_anew() {
    use crate::sound::kit::let_go;
    for from in [5.0, 60.0] {
        let single = SoundKit {
            flags: sound_kit_flags::NO_DUPLICATES,
            ..hum(1)
        };
        let mut rig = Rig::with([single], [row(USAGE_LOOP)]);
        rig.play(HUM, at(from), PlayExtras::default());
        rig.play(HUM, at(from + 9.0), PlayExtras::default());
        rig.frames(40, 0.1);
        let away = |rig: &mut Rig| {
            let sounds = rig.out().advanced.sounds.iter();
            sounds.map(|s| s.away.is_some()).collect::<Vec<_>>()
        };
        assert_eq!(away(&mut rig), [from > 50.0, false], "one loop from {from}");
        rig.listen_at(Vec3::X * from);
        let_go(rig.out(), Some(0.0), |_| true);
        assert_eq!(listed(&mut rig), 0);
        rig.play(HUM, at(from), PlayExtras::default());
        rig.play(HUM, at(from + 9.0), PlayExtras::default());
        rig.frames(40, 0.1);
        assert_eq!(levels(&mut rig), [1.0]);
        stop_take(rig.out(), 3, Stop::AtOnce);
        rig.frame(0.1);
        assert!(
            levels(&mut rig)[0] < 0.1,
            "the second fades in from silence"
        );
    }
}

/// A play that names its file spends no pick (`0x4cbb05`), any other its own beside the list's
/// (`0x4c6cd1`).
#[test]
fn a_named_file_spends_no_pick() {
    for (variant, picked) in [(Some(1), false), (None, true)] {
        let mut rig = Rig::with([hum(3)], [row(USAGE_LOOP)]);
        let named = PlayExtras {
            variant,
            ..default()
        };
        rig.play(HUM, at(5.0), named);
        let left = rig.world.resource::<SoundKits>().picks_left(HUM);
        assert_eq!(left.is_some(), picked);
    }
}

/// An emote voice takes its unit's last one's place, on the list as on a channel (`0x746fc3`).
#[test]
fn an_emote_voice_replaces_a_listed_one() {
    let mut rig = Rig::with([hum(1), kit(2, 50.0)], [row(USAGE_REPEAT)]);
    let unit = rig.world.spawn(Transform::default()).id();
    let voice = PlayExtras {
        source: Some(unit),
        latch: Latch::EmoteVoice,
        ..default()
    };
    rig.play(2, at(5.0), voice);
    rig.play(HUM, at(5.0), voice);
    assert!(rig.out().channels.is_empty(), "the plain one stops");
    assert_eq!(listed(&mut rig), 1);
    rig.play(2, at(5.0), voice);
    assert_eq!((listed(&mut rig), rig.out().channels.len()), (0, 1));
}

/// A stop frees such a kit before its fade (`0x4c63de`), a handle's end only after it (`0x4c7440`).
#[test]
fn a_stop_frees_a_kit_that_does_not_double() {
    use crate::sound::kit::{drop_handles, let_go};
    type StopFn = fn(&mut SoundOutput);
    let stops: [(StopFn, bool); 4] = [
        (|out| let_go(out, None, |_| true), true),
        (|out| stop_take(out, 1, Stop::Fading), true),
        (|out| drop_handles(out, |_| true), false),
        (|out| assert!(release(out, 0.5, |_| true)), false),
    ];
    for (i, (stop, frees)) in stops.iter().enumerate() {
        for from in [5.0, 60.0] {
            let single = SoundKit {
                flags: sound_kit_flags::NO_DUPLICATES | sound_kit_flags::LOOPING,
                ..hum(1)
            };
            let mut rig = Rig::with([single], [row(USAGE_LOOP)]);
            rig.play(HUM, at(from), PlayExtras::default());
            rig.frames(8, 0.5);
            stop(rig.out());
            let away = from > 50.0;
            // Off the list, a loop without a channel is gone.
            let gone = away && rig.out().advanced.sounds.is_empty();
            let took = rig.play(HUM, at(15.0), PlayExtras::default());
            assert_eq!(took, *frees || gone, "stop {i} from {from}");
        }
    }
}

/// A latch holds from the play on, before the first channel opens.
#[test]
fn a_listed_sound_holds_its_latch() {
    let mut rig = rig(row(USAGE_LOOP));
    let unit = rig.world.spawn(Transform::default()).id();
    let bark = PlayExtras {
        source: Some(unit),
        latch: Latch::ObjectSound,
        ..default()
    };
    rig.play(HUM, at(5.0), bark);
    assert!(crate::sound::kit::object_sound_playing(rig.out(), unit));
}

/// The install's kits through the play path: a loop that comes again (17477, 17478), one that
/// loops (15344), a wound (13813) and the Demolisher's engine idle (13883).
#[test]
fn the_installs_kits_play_as_their_rows_say() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let kits = benilla_formats::load_sound_kit_catalog(&mut chain).expect("SoundEntries");
    let rows = benilla_formats::load_sound_advanced(&mut chain).expect("SoundEntriesAdvanced");
    let mut rig = Rig::over(kits, rows);
    for id in [13813, 13883, 15344, 17477, 17478] {
        let usage = rig.world.resource::<SoundKits>().usage(id);
        assert!(rig.play(id, at(5.0), PlayExtras::default()), "{id}");
        assert_eq!(rig.out().advanced.sounds[0].usage, usage, "{id}");
        rig.frame(0.1);
        rig.frames(8, 0.5);
        let live = rig.out().channels.iter().any(|c| c.kit == id);
        match usage {
            USAGE_LOOP => assert!(live, "{id} loops"),
            USAGE_REPEAT => assert_eq!(listed(&mut rig), 1, "{id} comes again"),
            _ => assert!(!live && listed(&mut rig) == 0, "{id} ends"),
        }
        rig.out().channels.clear();
        rig.out().advanced.clear();
    }
    let usage = |rig: &Rig, id| rig.world.resource::<SoundKits>().usage(id);
    assert_eq!(usage(&rig, 17477), USAGE_REPEAT);
    assert_eq!(usage(&rig, 13883), USAGE_LOOP);
}
