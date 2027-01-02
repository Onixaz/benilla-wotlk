//! A model frame's scene clock. 12340 gives each model frame a scene of its own, whose time only
//! the frame's update advances (`0x960280`: `0x81c9c0` at `0x960313`), and the update runs only
//! while the frame is shown: hiding it takes it off its level's update list (`0x491871` →
//! `0x493f30` → `0x493e90`), showing it puts it back (`0x491953` → `0x4960d0` → `0x495de0`). So a
//! hidden pane's whole scene stands, its sequences, loop ends, global sequences and effects, and
//! goes on from where it stood when the pane shows again. A round portrait's scene is made, walked
//! at its time zero and freed (`0x6196bb`-`0x619d42`, no `0x81c9c0`), so everything in it stands
//! at zero.
//!
//! Here a frame's scene runs on the world's clock while its frame is shown. [`SceneStopped`] marks
//! each entity of a scene that stands: the clocked passes leave it as it stood, and
//! [`resume_scene`] moves every time the entity keeps on by the span it stood, so it goes on from
//! there. A world entity never carries the mark, so nothing of the world's scene changes.

use std::time::Duration;

use bevy::prelude::*;

/// This entity's scene clock stands: a hidden model frame's, or a round portrait's, whose scene
/// never advances. `since` is the world's `Time::elapsed` when it stopped, the time the entity's
/// clocks read until it resumes.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
// Table, not sparse: the world's clocked passes filter on it over every entity, and a sparse
// filter walks them archetype by archetype, not table by table, a cost the world would pay for a
// mark it never carries. A frame scene's entities sit in tables of their own (they carry
// `FrameSceneMember` and their frame's layer), so a stop or resume moves none of the world's.
pub struct SceneStopped {
    since: Duration,
}

impl SceneStopped {
    /// A clock standing since `since` (the world's `Time::elapsed`).
    pub fn at(since: Duration) -> Self {
        Self { since }
    }

    /// The world's time when the clock stopped.
    pub fn since(&self) -> Duration {
        self.since
    }

    /// [`Self::since`] in whole ms, as the scene's ms clock reads it ([`super::AnimClock`]).
    pub fn since_ms(&self) -> i64 {
        self.since.as_millis() as i64
    }
}

/// Stops the scene clock of each of `entities` that runs, at the world's time now; one already
/// standing keeps its own start.
pub fn stop_scene(world: &mut World, entities: &[Entity]) {
    let now = world
        .get_resource::<Time>()
        .map_or(Duration::ZERO, Time::elapsed);
    for &e in entities {
        if let Ok(mut ent) = world.get_entity_mut(e) {
            if !ent.contains::<SceneStopped>() {
                ent.insert(SceneStopped::at(now));
            }
        }
    }
}

/// One entity [`resume_scene`] started again, with the world's time its clock stood at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resumed {
    pub entity: Entity,
    pub since: Duration,
}

impl Resumed {
    /// [`Self::since`] in whole ms, as the scene's ms clock reads it.
    pub fn since_ms(&self) -> i64 {
        self.since.as_millis() as i64
    }
}

/// Starts the scene clock of each standing one of `entities` again, as a shown frame's update
/// goes on from the time its scene stood at: every time the entity keeps (its sequences' starts
/// and ends and blend end, its material alpha's and global sequences' anchors, its card's, the
/// per-instance texture lanes of the effects it hosts) moves on by the span it stood; a time set
/// while it stood was set at the standing time, so it moves to now. Returns each resumed entity
/// with its standing time, for the caller's own clocks.
pub fn resume_scene(world: &mut World, entities: &[Entity]) -> Vec<Resumed> {
    let now = world
        .get_resource::<Time>()
        .map_or(Duration::ZERO, Time::elapsed);
    let mut resumed = Vec::new();
    for &e in entities {
        let Ok(mut ent) = world.get_entity_mut(e) else {
            continue;
        };
        let Some(stopped) = ent.take::<SceneStopped>() else {
            continue;
        };
        let (since_ms, now_ms) = (stopped.since_ms(), now.as_millis() as i64);
        let (since, at) = (stopped.since.as_secs_f64(), now.as_secs_f64());
        if let Some(mut player) = ent.get_mut::<super::AnimPlayer>() {
            player.resume_clock(since_ms, now_ms);
        }
        if let Some(mut anim) = ent.get_mut::<crate::doodad_anim::MatAnim>() {
            anim.resume_clock(since, at);
        }
        if let Some(mut drive) = ent.get_mut::<super::GlobalSeqDrive>() {
            drive.resume_clock(since, at);
        }
        if let Some(mut card) = ent.get_mut::<crate::billboard::BillboardCard>() {
            card.resume_clock(since_ms, now_ms);
        }
        resumed.push(Resumed {
            entity: e,
            since: stopped.since,
        });
    }
    if let Some(mut uv) = world.get_resource_mut::<crate::doodad_anim::UvAnimMaterials>() {
        for r in &resumed {
            uv.resume_instance_lanes(r.entity, r.since.as_secs_f32(), now.as_secs_f32());
        }
    }
    resumed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig_anim::{AnimClock, AnimPlayer, ArmParams};
    use benilla_assets::AnimClip;

    fn clip(duration: f32) -> AnimClip {
        AnimClip {
            anim_id: 0,
            seq_index: 0,
            looping: true,
            duration,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency: 0x7fff,
            replay: (0, 0),
            poses_bones: true,
            outgoing_clamps: false,
        }
    }

    fn world_at(ms: u64) -> World {
        let mut world = World::new();
        let mut time = Time::<()>::default();
        time.advance_to(Duration::from_millis(ms));
        world.insert_resource(time);
        world
    }

    fn set_time(world: &mut World, ms: u64) {
        world
            .resource_mut::<Time>()
            .advance_to(Duration::from_millis(ms));
    }

    /// A hidden pane's sequence stands where it was and goes on from there when it shows: 12340's
    /// frame scene advances only on its shown frame's update (`0x960313`; hidden, `0x491871` takes
    /// the frame off the update walk `0x494a10`). Stopped at 1.3 s into a 2 s loop, hidden for
    /// 5 s, the sequence reads 1.3 s on resuming, not 6.3 s mod 2 = 0.3 s.
    #[test]
    fn a_resumed_scene_goes_on_from_where_its_sequence_stood() {
        let mut world = world_at(10_000);
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &clip(2.0),
            ArmParams::default(),
            &AnimClock::in_walk(10_000, 10_000),
        );
        let e = world.spawn(player).id();
        set_time(&mut world, 11_300);
        stop_scene(&mut world, &[e]);
        assert_eq!(
            world.get::<SceneStopped>(e).map(SceneStopped::since_ms),
            Some(11_300)
        );
        // A second stop keeps the first start.
        set_time(&mut world, 12_000);
        stop_scene(&mut world, &[e]);
        assert_eq!(
            world.get::<SceneStopped>(e).map(SceneStopped::since_ms),
            Some(11_300)
        );
        set_time(&mut world, 16_300);
        let resumed = resume_scene(&mut world, &[e]);
        assert_eq!(resumed.len(), 1);
        assert_eq!(resumed[0].since, Duration::from_millis(11_300));
        assert!(!world.entity(e).contains::<SceneStopped>());
        let b = *world.get::<AnimPlayer>(e).unwrap().bone(0).unwrap();
        assert_eq!(b.current.sample_time_ms(16_300), 1_300);
        // A sequence armed while the scene stood opens when it resumes: it was armed at the
        // scene's standing time.
        let mut player = AnimPlayer::default();
        set_time(&mut world, 20_000);
        let late = world.spawn_empty().id();
        stop_scene(&mut world, &[late]);
        player.arm_bone(
            0,
            0,
            &clip(2.0),
            ArmParams::default(),
            &AnimClock::in_walk(21_000, 21_000),
        );
        world.entity_mut(late).insert(player);
        set_time(&mut world, 25_000);
        resume_scene(&mut world, &[late]);
        let b = *world.get::<AnimPlayer>(late).unwrap().bone(0).unwrap();
        assert_eq!(b.current.sample_time_ms(25_000), 0);
        assert_eq!(b.current.sample_time_ms(25_700), 700);
        // A running entity is not touched.
        let other = world.spawn(AnimPlayer::default()).id();
        assert!(resume_scene(&mut world, &[other]).is_empty());
    }

    /// A standing scene's material alpha holds, and its first sample opens the gseq cursor at
    /// zero: a model's copy stamps its global-sequence origin from its scene's time (`0x834855`),
    /// and the cursor is the scene's time less it (`0x82e32c`-`0x82e33a`), so a portrait's, never
    /// advanced, reads zero, and a hidden pane's goes on from where it stood.
    #[test]
    fn a_standing_scenes_material_alpha_holds_and_goes_on_from_where_it_stood() {
        use crate::doodad_anim::{sample_mat_anim, MatAnim};
        let ramp = benilla_formats::ScalarAnim {
            period: 2.0,
            step: false,
            wrap: true,
            gseq: true,
            keys: vec![(0.0, 0.0), (2.0, 1.0)],
        };
        let alpha = std::sync::Arc::new(
            benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
                color: Some(ramp),
                weight: None,
            }])
            .unwrap(),
        );
        let mut app = App::new();
        app.add_plugins(bevy::app::TaskPoolPlugin::default());
        app.init_resource::<Time>()
            .add_systems(Update, sample_mat_anim);
        let at = |app: &mut App, ms: u64| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_to(Duration::from_millis(ms));
            app.update();
        };
        let current =
            |app: &App, e: Entity| app.world().get::<MatAnim>(e).map(|m| m.current).unwrap();
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        let pane = app
            .world_mut()
            .spawn(MatAnim::new(alpha.clone(), 10.0, false))
            .id();
        at(&mut app, 10_000);
        at(&mut app, 11_000);
        assert!(near(current(&app, pane), 0.5), "{}", current(&app, pane));
        stop_scene(app.world_mut(), &[pane]);
        // A model joining the standing scene at 12 s: its first sample opens at zero.
        let joined = app.world_mut().spawn(MatAnim::new(alpha, 12.0, false)).id();
        stop_scene(app.world_mut(), &[joined]);
        at(&mut app, 13_000);
        // Off the 2 s period, so a sample at the world's time shows: at 14.5 s the pane's cursor
        // would read 0.25 (4.5 s from its 10 s origin) and the joined model's 0.75 (3.5 s from 11 s).
        at(&mut app, 14_500);
        assert!(
            near(current(&app, pane), 0.5),
            "held off the period: {}",
            current(&app, pane)
        );
        assert!(
            near(current(&app, joined), 0.0),
            "held off the period: {}",
            current(&app, joined)
        );
        at(&mut app, 15_000);
        assert!(near(current(&app, pane), 0.5), "held while it stands");
        assert!(
            near(current(&app, joined), 0.0),
            "opened at the standing time"
        );
        // Shown again at 15.5 s, after a stand of 4.5 s, off the 2 s period, so a clock that
        // did not move on would read 0.85 and 0.35 below.
        at(&mut app, 15_500);
        resume_scene(app.world_mut(), &[pane, joined]);
        at(&mut app, 15_700);
        assert!(near(current(&app, pane), 0.6), "{}", current(&app, pane));
        assert!(
            near(current(&app, joined), 0.1),
            "{}",
            current(&app, joined)
        );
    }

    /// A frame card's pulse reads its standing scene's time, and goes on from it: the card stands
    /// with the model it follows (`0x82e32c`, the card's bone on its model's global cursor).
    #[test]
    fn a_standing_cards_clock_resumes_where_it_stood() {
        let info = benilla_assets::BillboardInfo {
            pivot: Vec3::ZERO,
            bone: 0,
            kind: benilla_formats::BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: Vec::new(),
        };
        let mut card = crate::billboard::BillboardCard::following(&info, Entity::PLACEHOLDER);
        card.stamp_gseq_for_test(10_000);
        card.resume_clock(11_000, 15_000);
        assert_eq!(card.gseq_attach_for_test(), Some(14_000));
        // Stamped while it stood, at the standing time: it opens now.
        card.stamp_gseq_for_test(11_000);
        card.resume_clock(11_000, 15_000);
        assert_eq!(card.gseq_attach_for_test(), Some(15_000));
    }

    /// A blend in flight when the scene stops is still in flight when it goes on: the standing
    /// scene's players get no time advance (`0x81c9c0`, `0x832450`), so none expires its outgoing
    /// sequence (`0x82f636`-`0x82f644`) while it stands.
    #[test]
    fn a_blend_in_flight_stands_with_its_scene() {
        use crate::rig_anim::step_anim_players;
        let mut app = App::new();
        app.add_plugins(bevy::app::TaskPoolPlugin::default());
        app.init_resource::<Time>()
            .init_resource::<AnimClock>()
            .add_systems(
                Update,
                (crate::rig_anim::advance_anim_clock, step_anim_players).chain(),
            );
        let at = |app: &mut App, ms: u64| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_to(Duration::from_millis(ms));
            app.update();
        };
        at(&mut app, 10_000);
        let mut slow = clip(2.0);
        slow.blend_time = 1.0;
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &clip(2.0),
            ArmParams::default(),
            &AnimClock::in_walk(10_000, 10_000),
        );
        player.arm_bone(
            0,
            1,
            &slow,
            ArmParams {
                blend: true,
                ..ArmParams::default()
            },
            &AnimClock::in_walk(10_000, 10_000),
        );
        let e = app.world_mut().spawn(player).id();
        at(&mut app, 10_300);
        let weight = |app: &App, now: i64| {
            app.world()
                .get::<AnimPlayer>(e)
                .and_then(|p| p.bone(0).copied())
                .filter(|b| b.outgoing.clip.is_some())
                .map(|b| b.raw_blend_weight(now))
        };
        let stood = weight(&app, 10_300).expect("the blend is in flight");
        stop_scene(app.world_mut(), &[e]);
        at(&mut app, 12_000);
        at(&mut app, 15_000);
        resume_scene(app.world_mut(), &[e]);
        at(&mut app, 15_000);
        assert_eq!(
            weight(&app, 15_000),
            Some(stood),
            "the blend went on from where it stood"
        );
    }
}
