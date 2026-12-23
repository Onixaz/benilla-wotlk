//! The bubble's world step (`0x56c500`): what fades it, what holds it and where it takes its height.

use std::time::Duration;

use benilla_assets::{ModelJoint, ModelSkeleton};
use benilla_world::rig_anim::RigPose;

use super::*;
use crate::entities::BoneAttach;

const SPEAKER: u64 = 7;

/// The step alone at 50 ms a frame, our player at the origin and a drawn speaker 5 yd off.
fn step_app() -> (App, Entity) {
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<BubbleConfig>()
        .init_resource::<Bubbles>()
        .init_resource::<BubblesActive>()
        .init_resource::<VPlates>()
        .insert_resource(SelfGuid(Some(1)))
        .add_systems(Update, update_bubbles);
    app.world_mut().spawn((SelfPlayer, Transform::default()));
    let at = Transform::from_xyz(5.0, 0.0, 0.0);
    let speaker = app
        .world_mut()
        .spawn((
            NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            },
            Guid(SPEAKER),
            at,
            GlobalTransform::from(at),
            Visibility::Inherited,
            VisualAttached,
        ))
        .id();
    (app, speaker)
}

/// `frames` steps, and the bubble's alpha behind the last; `None` with no bubble.
fn alpha(app: &mut App, frames: usize) -> Option<f32> {
    for _ in 0..frames {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(50));
        app.update();
    }
    let bubbles = app.world().resource::<Bubbles>();
    bubbles.live.get(&SPEAKER).map(|b| b.alpha)
}

fn say(app: &mut App) {
    let line = "one two three four";
    spawn_bubble(app.world_mut(), SPEAKER, ChatEventKind::Say, line);
}

fn set_vis(app: &mut App, speaker: Entity, vis: Visibility) {
    app.world_mut().entity_mut(speaker).insert(vis);
}

/// A speaker the last render drew has its bubble faded in, one it left out faded out over 250 ms
/// (`0x56c5d4`, `0x56c6ab`), and a line of one never drawn never shows (`0x56c5fd`).
#[test]
fn a_bubble_fades_with_its_speakers_draw() {
    let (mut app, speaker) = step_app();
    set_vis(&mut app, speaker, Visibility::Hidden);
    say(&mut app);
    assert_eq!(alpha(&mut app, 8), Some(0.0), "never drawn");
    set_vis(&mut app, speaker, Visibility::Inherited);
    let part = alpha(&mut app, 2).expect("a bubble");
    assert!((part - 0.4).abs() < 1e-3, "{part}, in over 250 ms");
    assert_eq!(alpha(&mut app, 4), Some(1.0));
    set_vis(&mut app, speaker, Visibility::Hidden);
    let part = alpha(&mut app, 2).expect("a bubble");
    assert!((part - 0.6).abs() < 1e-3, "{part}, out over 250 ms");
    assert_eq!(alpha(&mut app, 4), Some(0.0), "and out, live still");
    set_vis(&mut app, speaker, Visibility::Inherited);
    assert_eq!(alpha(&mut app, 6), Some(1.0), "drawn again");
}

/// A frame that draws no world runs no cull (`0x4f8f0d`, `0x4f8f1e`): the last verdict stands.
#[test]
fn the_verdict_stands_while_no_world_is_drawn() {
    let (mut app, speaker) = step_app();
    let camera = app
        .world_mut()
        .spawn((WorldCamera, Transform::default(), Camera::default()))
        .id();
    let draw = |app: &mut App, on: bool| {
        app.world_mut()
            .get_mut::<Camera>(camera)
            .expect("a camera")
            .is_active = on;
    };
    say(&mut app);
    assert_eq!(alpha(&mut app, 6), Some(1.0));
    draw(&mut app, false);
    set_vis(&mut app, speaker, Visibility::Hidden);
    assert_eq!(alpha(&mut app, 6), Some(1.0), "drawn when one was");
    draw(&mut app, true);
    assert_eq!(alpha(&mut app, 6), Some(0.0), "the next render's verdict");
    draw(&mut app, false);
    set_vis(&mut app, speaker, Visibility::Inherited);
    assert_eq!(alpha(&mut app, 6), Some(0.0), "left out when one was");
}

/// Nearer than 25 yd, not at it, from our own player (`0x56c5f1`), and no bubble without one
/// (`0x56c506`).
#[test]
fn the_range_is_strict_and_from_our_player() {
    let (mut app, speaker) = step_app();
    say(&mut app);
    assert_eq!(alpha(&mut app, 6), Some(1.0));
    let place = |app: &mut App, x: f32| {
        app.world_mut()
            .get_mut::<Transform>(speaker)
            .expect("a speaker")
            .translation
            .x = x;
    };
    place(&mut app, 25.0);
    assert_eq!(alpha(&mut app, 6), Some(0.0), "at 25 yd");
    place(&mut app, 24.99);
    assert_eq!(alpha(&mut app, 6), Some(1.0), "within them");
    // The body the camera rides is not who listens.
    app.world_mut()
        .spawn((crate::net::Embodied, Transform::from_xyz(500.0, 0.0, 0.0)));
    assert_eq!(alpha(&mut app, 6), Some(1.0));
    let world = app.world_mut();
    let me = world
        .query_filtered::<Entity, With<SelfPlayer>>()
        .single(world)
        .expect("our player");
    world.despawn(me);
    assert_eq!(alpha(&mut app, 1), None, "no player, no bubble");
}

/// A speaker whose model is still loading holds its bubble as it is, past its lifetime too, and
/// gives it no height (`0x56c546` jumps the whole step).
#[test]
fn a_loading_model_holds_the_bubble() {
    let (mut app, speaker) = step_app();
    app.world_mut()
        .entity_mut(speaker)
        .remove::<VisualAttached>();
    say(&mut app);
    // Four words last 5 s.
    assert_eq!(alpha(&mut app, 120), Some(0.0));
    let lift = |app: &App| app.world().resource::<Bubbles>().live[&SPEAKER].lift;
    assert_eq!(lift(&app), None);
    assert!(app.world().resource::<BubblesActive>().0.contains(&speaker));
    app.world_mut().entity_mut(speaker).insert(VisualAttached);
    assert_eq!(alpha(&mut app, 1), None, "its time ran meanwhile");
    say(&mut app);
    assert!(alpha(&mut app, 1).is_some());
    assert!(lift(&app).is_some());
}

/// The height is the posed attachment's over the model (`0x56c736`), 18 or 29 on a mount
/// (`0x56c705`, `0x56c71b`), taken again each step, and the id's fixed height, unscaled, for a model
/// without it (`0x746c92`).
#[test]
fn the_height_is_the_posed_overhead_attachments() {
    let (mut app, speaker) = step_app();
    let at = Transform::from_xyz(5.0, 40.0, 0.0).with_scale(Vec3::splat(2.0));
    app.world_mut()
        .entity_mut(speaker)
        .insert((at, GlobalTransform::from(at)));
    let me = Transform::from_xyz(0.0, 40.0, 0.0);
    let world = app.world_mut();
    let mut players = world.query_filtered::<&mut Transform, With<SelfPlayer>>();
    *players.single_mut(world).expect("our player") = me;
    say(&mut app);
    let lift = |app: &mut App| {
        alpha(app, 1).expect("a bubble");
        let lift = app.world().resource::<Bubbles>().live[&SPEAKER].lift;
        (lift.expect("a height") * 1000.0).round() / 1000.0
    };
    assert_eq!(lift(&mut app), 2.5, "no attachment 18");
    let mount = app.world_mut().spawn_empty().id();
    app.world_mut()
        .entity_mut(speaker)
        .insert(MountChild(mount));
    assert_eq!(lift(&mut app), 3.0, "no attachment 29");

    let skeleton = ModelSkeleton {
        joints: vec![ModelJoint {
            parent: -1,
            local_translation: Vec3::ZERO,
            billboard: None,
            parent_arm: None,
        }],
        ..Default::default()
    };
    let points = HashMap::from([
        (ATTACH_OVERHEAD, (0, Vec3::Y * 1.5)),
        (ATTACH_OVERHEAD_MOUNTED, (0, Vec3::Y * 2.0)),
    ]);
    app.world_mut().entity_mut(speaker).insert((
        RigPose::new(speaker, &skeleton),
        BoneAttach {
            points,
            markers: HashMap::new(),
        },
    ));
    assert_eq!(lift(&mut app), 4.0, "attachment 29, scaled");
    app.world_mut().entity_mut(speaker).remove::<MountChild>();
    assert_eq!(lift(&mut app), 3.0, "attachment 18, scaled");
    // The rig moved up: the bubble with it, the line being the same.
    let moved = Transform::from_xyz(5.0, 40.5, 0.0).with_scale(Vec3::splat(2.0));
    let root = app.world_mut().spawn(GlobalTransform::from(moved)).id();
    app.world_mut()
        .entity_mut(speaker)
        .insert(RigPose::new(root, &skeleton));
    assert_eq!(lift(&mut app), 3.5, "the pose's, at each step");
}
