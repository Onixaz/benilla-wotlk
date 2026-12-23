//! The bubble's world step (`0x56c500`): what fades it, what holds it, what hides it and the point
//! it stores.

use std::time::Duration;

use benilla_assets::{ModelJoint, ModelSkeleton};
use benilla_world::rig_anim::RigPose;
use benilla_world::scene_list::SceneKept;

use super::*;
use crate::entities::BoneAttach;
use crate::net::GuidIndex;
use crate::transport::TransportRider;
use crate::vehicle::{RodeBefore, Vehicle, VehicleTables, SEATED};

const SPEAKER: u64 = 7;

/// The step alone at 50 ms a frame, our player at the origin and a drawn speaker 5 yd off.
fn step_app() -> (App, Entity) {
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<BubbleConfig>()
        .init_resource::<Bubbles>()
        .init_resource::<BubblesActive>()
        .init_resource::<VPlates>()
        .init_resource::<GuidIndex>()
        .init_resource::<VehicleTables>()
        .init_resource::<Time<Real>>()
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
            SceneKept(true),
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

/// The point the last step stored, in thousandths.
fn point(app: &App) -> Option<Vec3> {
    let point = app.world().resource::<Bubbles>().live[&SPEAKER].point?;
    Some((point * 1000.0).round() / 1000.0)
}

fn place(app: &mut App, entity: Entity, at: Vec3) {
    let mut frame = app.world_mut().get_mut::<Transform>(entity);
    frame.as_mut().expect("a unit").translation = at;
}

fn keep(app: &mut App, speaker: Entity, kept: bool) {
    app.world_mut().entity_mut(speaker).insert(SceneKept(kept));
}

/// A speaker the last render drew has its bubble faded in, one it left out faded out over 250 ms
/// (`0x56c5d4`, `0x56c6ab`), and a line of one never drawn never shows (`0x56c5fd`).
#[test]
fn a_bubble_fades_with_its_speakers_draw() {
    let (mut app, speaker) = step_app();
    keep(&mut app, speaker, false);
    say(&mut app);
    assert_eq!(alpha(&mut app, 8), Some(0.0), "never drawn");
    keep(&mut app, speaker, true);
    let part = alpha(&mut app, 2).expect("a bubble");
    assert!((part - 0.4).abs() < 1e-3, "{part}, in over 250 ms");
    assert_eq!(alpha(&mut app, 4), Some(1.0));
    keep(&mut app, speaker, false);
    let part = alpha(&mut app, 2).expect("a bubble");
    assert!((part - 0.6).abs() < 1e-3, "{part}, out over 250 ms");
    assert_eq!(alpha(&mut app, 4), Some(0.0), "and out, live still");
    keep(&mut app, speaker, true);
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
    keep(&mut app, speaker, false);
    assert_eq!(alpha(&mut app, 6), Some(1.0), "drawn when one was");
    draw(&mut app, true);
    assert_eq!(alpha(&mut app, 6), Some(0.0), "the next render's verdict");
    draw(&mut app, false);
    keep(&mut app, speaker, true);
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
/// gives it no point (`0x56c546` jumps the whole step); one whose model goes, as a display swap
/// takes it, holds the point the bubble had, wherever it walks (`0x56c74a`, `0x56c75c`, `0x56c775`).
#[test]
fn a_loading_model_holds_the_bubble() {
    let (mut app, speaker) = step_app();
    app.world_mut()
        .entity_mut(speaker)
        .remove::<VisualAttached>();
    say(&mut app);
    // Four words last 5 s.
    assert_eq!(alpha(&mut app, 120), Some(0.0));
    assert_eq!(point(&app), None);
    assert!(app.world().resource::<BubblesActive>().0.contains(&speaker));
    app.world_mut().entity_mut(speaker).insert(VisualAttached);
    assert_eq!(alpha(&mut app, 1), None, "its time ran meanwhile");
    say(&mut app);
    assert_eq!(alpha(&mut app, 6), Some(1.0));
    let was = Some(Vec3::new(5.0, 2.5 + LIFT, 0.0));
    assert_eq!(point(&app), was);
    app.world_mut()
        .entity_mut(speaker)
        .remove::<VisualAttached>();
    for x in [6.0, 9.0, 30.0] {
        place(&mut app, speaker, Vec3::new(x, 1.0, x));
        assert_eq!(alpha(&mut app, 1), Some(1.0), "out of range too");
        assert_eq!(point(&app), was, "the speaker at {x}");
    }
    app.world_mut().entity_mut(speaker).insert(VisualAttached);
    place(&mut app, speaker, Vec3::new(9.0, 1.0, 0.0));
    alpha(&mut app, 1).expect("a bubble");
    assert_eq!(point(&app), Some(Vec3::new(9.0, 3.5 + LIFT, 0.0)));
}

/// `SetUIVisibility` hides and shows the bubble's frame at each step (`0x56c559`): hidden, its fade
/// runs on, its point follows and it goes at its time's end; a loading model keeps the last answer,
/// its test being ahead (`0x56c546`).
#[test]
fn a_hidden_interface_hides_the_bubble_and_its_fade_runs_on() {
    let (mut app, speaker) = step_app();
    let script = benilla_ui::script::UiScript::new().expect("a VM");
    app.insert_non_send_resource(script);
    let visible = |app: &mut App, on: bool| {
        let world = app.world_mut();
        world
            .non_send_resource_mut::<benilla_ui::script::UiScript>()
            .run(&format!("SetUIVisibility({on})"))
            .expect("the verb");
    };
    let shown = |app: &App| app.world().resource::<Bubbles>().live[&SPEAKER].shown;
    say(&mut app);
    assert_eq!(alpha(&mut app, 2), Some(0.4));
    assert!(shown(&app));
    visible(&mut app, false);
    place(&mut app, speaker, Vec3::X * 7.0);
    assert_eq!(alpha(&mut app, 4), Some(1.0), "in, hidden");
    assert!(!shown(&app));
    assert_eq!(point(&app).map(|p| p.x), Some(7.0));

    app.world_mut()
        .entity_mut(speaker)
        .remove::<VisualAttached>();
    visible(&mut app, true);
    alpha(&mut app, 2).expect("a bubble");
    assert!(!shown(&app), "a loading model keeps it");
    app.world_mut().entity_mut(speaker).insert(VisualAttached);
    alpha(&mut app, 1).expect("a bubble");
    assert!(shown(&app));

    visible(&mut app, false);
    // Four words last 5 s, then 250 ms out.
    assert_eq!(alpha(&mut app, 120), None, "its time ran hidden");
}

/// A seated speaker's own frame follows its vehicle only in the world update, behind this step: the
/// point is on the vehicle where that is now (`0x7483bc`), as high over it as the head is over the
/// model on its seat (`0x56c738`), not over the ground.
#[test]
fn a_seated_speakers_point_is_on_its_vehicle_now() {
    const CART: u64 = 0xF150_0000_0000_0001;
    let (mut app, speaker) = step_app();
    let world = app.world_mut();
    let vehicle = Vehicle {
        id: 36,
        raw_facing: 0.0,
    };
    let cart = world
        .spawn((vehicle, Transform::from_xyz(5.0, 0.0, 0.0)))
        .id();
    world.resource_mut::<GuidIndex>().0.insert(CART, cart);
    // The seat is 4 yd over the cart, and the head 2 over the seat.
    let seat = Transform::from_xyz(5.0, 4.0, 0.0);
    let seat = world.spawn(GlobalTransform::from(seat)).id();
    let head = HashMap::from([(ATTACH_OVERHEAD, (0, Vec3::Y * 2.0))]);
    world.entity_mut(speaker).insert((
        Passenger {
            vehicle: CART,
            seat: 0,
            state: SEATED,
        },
        TransportRider {
            transport_guid: CART,
            local_pos: [0.0, 0.0, 1.0],
            local_orientation: 0.0,
            seat: 0,
        },
        RigPose::new(seat, &one_joint()),
        BoneAttach {
            points: head,
            markers: HashMap::new(),
        },
    ));
    // The poll's seat tracking has taken the ride.
    world.entity_mut(speaker).remove::<RodeBefore>();
    say(&mut app);
    for x in [5.0, 8.0, 11.0] {
        place(&mut app, cart, Vec3::X * x);
        alpha(&mut app, 1).expect("a bubble");
        assert_eq!(point(&app), Some(Vec3::new(x, 1.0 + 2.0 + LIFT, 0.0)));
    }
}

/// A skeleton of one joint at its root.
fn one_joint() -> ModelSkeleton {
    ModelSkeleton {
        joints: vec![ModelJoint {
            parent: -1,
            local_translation: Vec3::ZERO,
            billboard: None,
            parent_arm: None,
        }],
        ..Default::default()
    }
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
        let point = point(app).expect("a point");
        ((point.y - 40.0 - LIFT) * 1000.0).round() / 1000.0
    };
    assert_eq!(lift(&mut app), 2.5, "no attachment 18");
    let mount = app.world_mut().spawn_empty().id();
    app.world_mut()
        .entity_mut(speaker)
        .insert(MountChild(mount));
    assert_eq!(lift(&mut app), 3.0, "no attachment 29");

    let skeleton = one_joint();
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
