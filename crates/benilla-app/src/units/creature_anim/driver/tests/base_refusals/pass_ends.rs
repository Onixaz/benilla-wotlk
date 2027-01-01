//! What a loop's pass end does: raised every pass (`0x83234d`-`0x8323a7`), it re-picks (`0x73ba72`),
//! the pick runs on, starts anew or carries its stride, and an end no pick takes is the model's own
//! (`0x831fc0`).

use super::*;
use crate::units::scene_keys::{fire_scene_anim_keys, AnimateList, EndedUnits};

const WALK: u16 = 4;

/// A rig on the scene's walk, which answers a pass end in the frame it falls in.
fn walked(more: &[(u16, f32, bool)]) -> Rig {
    let mut rig = Rig::with_clips(more);
    let app = &mut rig.app;
    app.init_resource::<AnimateList>()
        .init_resource::<EndedUnits>()
        .init_resource::<benilla_world::rig_anim::MovedModels>()
        .add_message::<crate::units::creature_anim::AnimSoundEvent>();
    app.add_systems(
        PostUpdate,
        (
            fire_scene_anim_keys,
            crate::units::creature_anim::driver::drive_ended_units,
        )
            .chain()
            .after(bevy::app::AnimationSystems),
    );
    app.world_mut()
        .entity_mut(rig.unit)
        .insert(Transform::default());
    app.update();
    rig
}

impl Rig {
    fn start_ms(&self) -> i64 {
        let player = self.app.world().get::<AnimPlayer>(self.unit).unwrap();
        player.root().unwrap().current.start_ms
    }

    /// Authors `id`'s travel speed.
    fn travels(&mut self, id: u16, move_speed: f32) {
        let mut e = self.app.world_mut().entity_mut(self.unit);
        for c in &mut e.get_mut::<ModelAnimations>().unwrap().clips {
            if c.anim_id == id {
                c.move_speed = move_speed;
            }
        }
    }

    /// Sets off at `speed` in the next frame.
    fn sets_off(&mut self, speed: f32) {
        self.app
            .world_mut()
            .entity_mut(self.unit)
            .insert(MovementState {
                flags: move_flags::FORWARD,
                speed,
                base_speed: Some(speed),
                ..Default::default()
            });
    }
}

/// A run held for five passes, at the frame times 12340 ran at and with the starts it gave each pass:
/// 597 ms apart whatever the frame the pass ended in, never the frame's own time.
#[test]
fn a_run_carries_the_time_its_pass_ran_over_by() {
    let mut rig = walked(&[]);
    {
        let mut e = rig.app.world_mut().entity_mut(rig.unit);
        for c in &mut e.get_mut::<ModelAnimations>().unwrap().clips {
            if c.anim_id == RUN {
                c.duration = 0.6;
                c.move_speed = 7.0 / 1.008;
            }
        }
    }
    let mut at = 49_236;
    let zero = clock_now(&rig.app) - at;
    rig.sets_off(7.0);
    let mut starts = Vec::new();
    for (before, end) in [
        (49_829, 49_847),
        (50_424, 50_441),
        (51_016, 51_032),
        (51_614, 51_631),
        (52_211, 52_227),
    ] {
        for to in [before, end] {
            advance(&mut rig.app, (to - at) as u64);
            at = to;
            starts.push(rig.start_ms() - zero);
        }
    }
    assert_eq!(rig.base(), Some(RUN));
    let recorded = [49_237, 49_834, 50_431, 51_028, 51_625, 52_222];
    starts.dedup();
    assert_eq!(starts, recorded);
}

/// A gait over another that travels starts as far into its stride, by the two lengths
/// (`0x73897b`-`0x73898c`); over one that does not, at its beginning.
#[test]
fn a_gait_takes_up_the_stride_of_the_one_it_replaces() {
    for travels in [true, false] {
        let mut rig = walked(&[(WALK, 2.0, true)]);
        rig.travels(RUN, 7.0);
        rig.travels(WALK, if travels { 2.5 } else { 0.0 });
        rig.sets_off(2.5);
        rig.app.update();
        assert_eq!(rig.base(), Some(WALK));
        let walks = rig.start_ms();
        advance(&mut rig.app, 1000);
        let run_ms = clock_now(&rig.app) - walks;
        rig.sets_off(7.0);
        rig.packet(ALWAYS, ());
        let now = clock_now(&rig.app);
        rig.app.update();
        assert_eq!(rig.base(), Some(RUN));
        // Half of the walk's time, by the two lengths; armed outside the walk, from the next ms.
        assert!((990..1010).contains(&run_ms), "{run_ms}");
        let started = now + 1 - rig.start_ms();
        assert_eq!(started, if travels { run_ms / 2 } else { 0 });
    }
}

/// Every pass end of a loop picks again, however many passes its arm rolled, and the pick starts on
/// the frame's time.
#[test]
fn a_loop_of_several_passes_is_picked_again_at_its_first_end() {
    let mut rig = walked(&[]);
    rig.replays(STAND, 3);
    rig.moves(move_flags::FORWARD);
    rig.stands(0);
    assert_eq!(rig.base(), Some(STAND));
    let first = rig.start_ms();
    advance(&mut rig.app, 3_900);
    assert_eq!(rig.start_ms(), first);
    advance(&mut rig.app, 150);
    assert_eq!(rig.start_ms(), clock_now(&rig.app));
}

/// A pass that ends on the frame's own time still reads as playing a millisecond short of its length
/// (`0x8267b0`), so the pick of the same anim leaves it (`0x738000`), to its next pass's end.
#[test]
fn a_pass_that_ends_on_the_frames_time_runs_on() {
    let mut rig = walked(&[]);
    rig.stands(0);
    let first = rig.start_ms();
    let end = first + 3_999;
    let left = end - clock_now(&rig.app);
    advance(&mut rig.app, left as u64);
    assert_eq!((clock_now(&rig.app), rig.start_ms()), (end, first));
    advance(&mut rig.app, 3_980);
    assert_eq!(rig.start_ms(), first, "past its one length, before its end");
    advance(&mut rig.app, 40);
    assert_eq!(rig.start_ms(), clock_now(&rig.app));
}

/// A model off the scene's list hears no pass end: its loop runs on from its old start, and back on
/// the list nothing is caught up, but its next end picks again.
#[test]
fn a_loop_off_the_scenes_list_runs_on() {
    let mut rig = walked(&[]);
    rig.stands(0);
    let first = rig.start_ms();
    let off = benilla_world::scene_list::FrameSceneMember;
    rig.app.world_mut().entity_mut(rig.unit).insert(off);
    rig.run(13_000);
    assert_eq!(rig.start_ms(), first);
    rig.remove::<benilla_world::scene_list::FrameSceneMember>();
    rig.run(1_000);
    assert_eq!(rig.start_ms(), first, "nothing is caught up");
    rig.run(3_000);
    assert_eq!(rig.base(), Some(STAND));
    assert!(rig.start_ms() > first + 13_000);
}

/// A clip authored as a loop ends its first pass when played once too, whatever the arm rolled; one
/// authored as a one-shot plays them all.
#[test]
fn an_anim_played_once_plays_its_rolled_passes_only_if_it_is_clamped() {
    for (looping, passes) in [(true, 1), (false, 3)] {
        let mut rig = walked(&[]);
        rig.replays(WAVE, 3);
        let mut e = rig.app.world_mut().entity_mut(rig.unit);
        for c in &mut e.get_mut::<ModelAnimations>().unwrap().clips {
            c.looping |= looping && c.anim_id == WAVE;
        }
        rig.play(WAVE);
        let start = rig.start_ms();
        assert_eq!(rig.base(), Some(WAVE));
        advance(&mut rig.app, passes * 1000 - 50);
        assert_eq!((rig.base(), rig.start_ms()), (Some(WAVE), start));
        advance(&mut rig.app, 100);
        assert_eq!(rig.base(), Some(STAND), "{looping}");
    }
}

/// Run, a stop and the way back in one frame: the stop arms Stand and the backpedal starts over it,
/// at its beginning, out of the pose that weighed most. At the times 12340 ran it at: 66 ms in, the
/// blend out of Stand goes on; 82 ms in, one out of the Run begins, as long as Stand's.
#[test]
fn a_reversed_move_starts_over_the_stops_stand() {
    const BACK: u16 = 13;
    for (ran, out, ends) in [(66, STAND, 150 - 66), (82, RUN, 300)] {
        let mut rig = walked(&[(BACK, 1.0, true)]);
        {
            let mut e = rig.app.world_mut().entity_mut(rig.unit);
            for c in &mut e.get_mut::<ModelAnimations>().unwrap().clips {
                c.blend_time = match c.anim_id {
                    STAND => 0.3,
                    _ => 0.15,
                };
                c.move_speed = if c.anim_id == STAND { 0.0 } else { 7.0 };
            }
        }
        rig.sets_off(7.0);
        advance(&mut rig.app, ran);
        rig.sets_off(7.0);
        rig.app
            .world_mut()
            .get_mut::<MovementState>(rig.unit)
            .unwrap()
            .flags = move_flags::BACKWARD;
        let now = clock_now(&rig.app);
        rig.app.update();
        assert_eq!((rig.base(), rig.start_ms()), (Some(BACK), now + 1));
        let world = rig.app.world();
        let root = *world.get::<AnimPlayer>(rig.unit).unwrap().root().unwrap();
        assert_eq!(root.outgoing.anim_id, out, "{ran}");
        assert_eq!(root.blend_end_ms - now, ends, "{ran}");
    }
}
