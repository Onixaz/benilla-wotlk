//! The bubble's world step (`0x56c500`): what fades it.

use std::time::Duration;

use super::*;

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
    app.world_mut().spawn((Embodied, Transform::default()));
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
