//! Pins for #1800: an attached effect's key window on its next animate is the scene's last frame
//! (`0x832288`-`0x83228d`: scene now minus the frame delta), not the span since it was last reached.

use super::*;
use bevy::animation::graph::AnimationGraph;
use bevy::animation::AnimationClip;
use bevy::asset::AssetPlugin;
use bevy::time::TimeUpdateStrategy;

/// An effect model under a linked unit at slot 0, its 2 s loop keying `$TST` at 0.5 s.
fn keyed_effect(app: &mut App) -> (Entity, Entity) {
    const PATH: &str = "Spells\\KeyWindow.mdx";
    let mut clip = AnimationClip::default();
    clip.set_duration(2.0);
    let clip = app
        .world_mut()
        .resource_mut::<Assets<AnimationClip>>()
        .add(clip);
    let (graph, node) = AnimationGraph::from_clip(clip);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut pose = benilla_assets::PoseSource::default();
    pose.set_node_seq(node, 0);
    let anims = benilla_assets::ModelAnimations {
        graph: graph.clone(),
        clips: vec![benilla_assets::AnimClip {
            anim_id: 0,
            seq_index: 0,
            node,
            looping: true,
            duration: 2.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: vec![benilla_assets::ClipEvent {
                time: 0.5,
                ident: *b"$SND",
                data: 0,
                bone: 0,
                offset: Vec3::ZERO,
                point: Vec3::ZERO,
            }]
            .into(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0,
            replay: (0, 0),
            poses_bones: false,
        }],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut dm = crate::entities::display::empty_shell();
    dm.parts = Some(Vec::new());
    dm.animations = Some(anims.clone());
    app.insert_resource(SpellFx {
        models: HashMap::from([(PATH.to_string(), dm)]),
    });
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(node).repeat();
    let root = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            benilla_world::model_fade::ParentModel(unit),
            benilla_world::scene_list::AttachedSlot(0),
            player,
            AnimationGraphHandle(graph),
            anims,
        ))
        .id();
    app.world_mut().entity_mut(unit).insert(FxAttached {
        instances: vec![FxInstance {
            id: 0,
            spell_id: 1,
            persistent: true,
            class: FxClass::AuraState,
            stage: FxStage::State,
            tag: 0,
            effect: 1,
            path: PATH.to_string(),
            scale: 1.0,
            attach: None,
            own_alpha: false,
            kit_id: 0,
            kit_anim: None,
            root: Some(root),
            expires: None,
            decaying: false,
            precast: None,
        }],
    });
    (unit, root)
}

/// The scene gate, the clip advance and the effect key scanner over a manual 100 ms clock.
fn key_window_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<AnimationClip>()
        .init_asset::<AnimationGraph>()
        .init_asset::<benilla_assets::WmoModel>()
        .init_resource::<benilla_world::view::ViewDistance>()
        .init_resource::<benilla_assets::AnimRng>();
    app.add_message::<AnimSoundEvent>()
        .add_message::<crate::creature_anim::KeyWound>();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    crate::scene_keys::plugin(&mut app);
    app.add_systems(
        PostUpdate,
        (
            bevy::animation::transition::advance_transitions,
            bevy::animation::advance_animations,
            bevy::animation::transition::expire_completed_transitions,
        )
            .chain()
            .in_set(bevy::app::AnimationSystems),
    );
    app.add_systems(Update, fire_fx_anim_events);
    app
}

/// An effect whose parent drops out of the animate list across its 0.5 s key and comes back
/// before the next loop fires nothing on its return: the callback walk skips it while unreached
/// (`0x8324a0`-`0x8324be`), and on its next animate its key window is the scene's last frame
/// (`0x832288`-`0x83228d`), so a key passed while unreached is never fired late.
#[test]
fn an_effect_back_in_the_list_fires_no_key_it_passed_while_out() {
    let mut app = key_window_app();
    let (unit, root) = keyed_effect(&mut app);
    let seek = |app: &App| -> f32 {
        let player = app.world().get::<AnimationPlayer>(root).expect("a player");
        player
            .playing_animations()
            .next()
            .expect("a clip")
            .1
            .seek_time()
    };
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut fired = |app: &mut App| -> usize {
        app.update();
        cursor
            .read(app.world().resource::<Messages<AnimSoundEvent>>())
            .filter(|ev| &ev.ident == b"$SND")
            .count()
    };
    // Linked up to 0.2 s, short of the key.
    for _ in 0..2 {
        assert_eq!(fired(&mut app), 0, "linked before the key: nothing");
    }
    assert!(seek(&app) < 0.5, "short of the key: {}", seek(&app));
    app.world_mut()
        .get_mut::<benilla_world::scene_list::SceneAnimLinked>(unit)
        .unwrap()
        .0 = false;
    // Out of the list across the key, the clock running on the scene time well past it.
    for _ in 0..9 {
        assert_eq!(fired(&mut app), 0, "unreached: no key");
    }
    assert!(
        seek(&app) > 0.85,
        "the clock ran past the key: {}",
        seek(&app)
    );
    assert!(
        app.world()
            .entity(root)
            .contains::<benilla_world::rig_anim::AnimParked>(),
        "the unreached effect is parked"
    );
    app.world_mut()
        .get_mut::<benilla_world::scene_list::SceneAnimLinked>(unit)
        .unwrap()
        .0 = true;
    // Back in the list short of the next loop's key (2.5 s): one frame's window each animate.
    for _ in 0..7 {
        assert_eq!(
            fired(&mut app),
            0,
            "back in the list at {}: the key passed while out never fires",
            seek(&app)
        );
    }
    // The control: the next loop's key fires once, a second on.
    let later: usize = (0..10).map(|_| fired(&mut app)).sum();
    assert_eq!(later, 1, "the next loop's key fires");
}
