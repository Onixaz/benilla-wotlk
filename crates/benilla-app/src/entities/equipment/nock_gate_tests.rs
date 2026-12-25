//! Pins for #1800: the latch's fall keeps the ammo root off the body while the scene gate writes
//! the draw state of every attached child each frame.

use bevy::prelude::*;

use super::{HeldAttached, AMMO_SLOT};
use crate::creature_anim::NockLatch;

/// An archer in the animate list keeps its un-nocked arrow hidden through the attached-child
/// gate's frames: the gate shows a child whose parent is linked and whose slot byte reads nonzero
/// (`0x82e608`), while the `$BWR` detach (`0x732f66`) has taken the arrow off the body.
#[test]
fn an_unnocked_arrow_stays_off_a_linked_archer_through_the_scene_gate() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<bevy::animation::AnimationClip>()
        .init_asset::<bevy::animation::graph::AnimationGraph>()
        .init_asset::<benilla_assets::WmoModel>()
        .init_resource::<benilla_world::view::ViewDistance>();
    app.add_message::<crate::creature_anim::AnimSoundEvent>();
    crate::scene_keys::plugin(&mut app);
    let archer = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let arrow = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::Hidden,
            benilla_world::model_fade::ParentModel(archer),
        ))
        .id();
    let mut held = HeldAttached::default();
    held.spawned[AMMO_SLOT] = Some(arrow);
    app.world_mut().entity_mut(archer).insert(held);
    let vis = |app: &App| *app.world().get::<Visibility>(arrow).expect("the arrow");
    // `$BWP` nocks it: the linked archer's gate draws it.
    app.world_mut().entity_mut(archer).insert(NockLatch);
    for _ in 0..2 {
        app.update();
        assert_eq!(vis(&app), Visibility::Inherited, "nocked: on the string");
    }
    // `$BWR` takes it off: the gate's frames keep it off.
    app.world_mut().entity_mut(archer).remove::<NockLatch>();
    for _ in 0..3 {
        app.update();
        assert_eq!(vis(&app), Visibility::Hidden, "un-nocked: off the body");
    }
    // Nocked again, drawn again.
    app.world_mut().entity_mut(archer).insert(NockLatch);
    app.update();
    assert_eq!(vis(&app), Visibility::Inherited, "nocked again: drawn");
}
