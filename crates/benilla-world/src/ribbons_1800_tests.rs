//! Pins for #1800: ribbons tick with the scene animate list's membership (`0x821bfd` ->
//! `0x828a00` -> `0x980090` at `0x828e8a`) and draw by the draw set.

use super::*;
use bevy::camera::primitives::Frustum;

/// A minimal app running the real ribbon sim over a camera at the origin facing WoW +X.
fn ribbon_test_app() -> App {
    use bevy::time::TimeUpdateStrategy;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.insert_resource(Assets::<Image>::default());
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    app.init_resource::<crate::particles::buffer::EffectQuads>()
        .init_resource::<crate::view::ViewDistance>()
        .init_resource::<crate::wmo_portal::ExteriorWindows>()
        .init_resource::<crate::wmo_portal::CameraInteriorClaim>()
        .init_resource::<crate::liquid::Underwater>()
        .init_resource::<crate::liquid::WaterIndex>()
        .init_resource::<RibbonVerdict>()
        .add_systems(PostUpdate, simulate_ribbons);
    let looking = Transform::from_translation(Vec3::ZERO).looking_to(
        benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
        Vec3::Y,
    );
    let projection = Projection::Perspective(bevy::camera::PerspectiveProjection {
        fov: std::f32::consts::FRAC_PI_2,
        aspect_ratio: 1.0,
        near: 0.1,
        far: 1000.0,
        ..default()
    });
    let frustum = Frustum::from_clip_from_world(
        &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
    );
    app.world_mut().spawn((
        WorldCamera,
        GlobalTransform::from(looking),
        frustum,
        projection,
    ));
    app
}

/// A ribbon model that emits ten edges a second for ten seconds, with its texture resident.
fn test_ribbon_model(texture: Handle<Image>) -> ModelRibbon {
    let track = |v: f32| benilla_formats::RibbonTrack::constant(v);
    ModelRibbon {
        def: benilla_formats::RibbonEmitterDef {
            bone: 0,
            priority_plane: 0,
            position: [0.0; 3],
            texture: None,
            blend: ParticleBlend::Add,
            blend_mode: None,
            fogged: true,
            color: benilla_formats::RibbonTrack::constant([1.0, 1.0, 1.0]),
            alpha: track(1.0),
            height_above: track(1.0),
            height_below: track(1.0),
            edges_per_second: 10.0,
            edge_lifetime: 10.0,
            gravity: 0.0,
            tile_rows: 1,
            tile_cols: 1,
            tex_slot: track(0.0),
            visible: None,
        },
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
    }
}

/// An owner entity at a WoW point carrying `linked` and its world frame.
fn spawn_ribbon_owner(app: &mut App, at: [f32; 3], linked: bool) -> Entity {
    let at = benilla_assets::coords::wow_to_bevy(at);
    app.world_mut()
        .spawn((
            GlobalTransform::from_translation(at),
            crate::scene_list::SceneAnimLinked(linked),
        ))
        .id()
}

/// Spawns a trail through the real spawn path, its edges stored at `owner`.
fn spawn_test_ribbon(app: &mut App, owner: Entity) -> Entity {
    use bevy::ecs::system::RunSystemOnce;
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let ribbon = test_ribbon_model(texture);
    let e = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon(
                &mut commands,
                &ribbon,
                owner,
                false,
                1.0,
                RibbonSeq::Fixed(0),
                None,
                false,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(e)
        .insert(GlobalTransform::IDENTITY);
    e
}

/// Edges a trail holds.
fn edges(app: &App, trail: Entity) -> usize {
    app.world().get::<RibbonTrail>(trail).unwrap().shape().1
}

/// A trail ticks on its owner model's animate list membership (`0x821bfd` -> `0x828a00` ->
/// `0x980090` at `0x828e8a`) and only draws inside the draw set: linked beyond the far wall it
/// commits edges and draws nothing, unlinked inside it freezes.
#[test]
fn ribbons_tick_when_linked_and_draw_only_in_the_draw_set() {
    let mut app = ribbon_test_app();
    let beyond = spawn_ribbon_owner(&mut app, [2000.0, 0.0, 0.0], true);
    let in_view = spawn_ribbon_owner(&mut app, [10.0, 0.0, 0.0], true);
    let stopped = spawn_ribbon_owner(&mut app, [10.0, 0.0, 0.0], false);
    let beyond_trail = spawn_test_ribbon(&mut app, beyond);
    let live_trail = spawn_test_ribbon(&mut app, in_view);
    let frozen_trail = spawn_test_ribbon(&mut app, stopped);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        app.world().resource::<RibbonVerdict>().drawn,
        1,
        "only the linked trail inside the draw set writes its strip"
    );
    assert!(
        !app.world()
            .resource::<crate::particles::buffer::EffectQuads>()
            .verts
            .is_empty(),
        "the strip's quads are in the effect stream"
    );
    assert!(
        edges(&app, beyond_trail) > 0,
        "linked beyond the far wall, the edge commits still tick"
    );
    assert!(
        edges(&app, live_trail) > 0,
        "a linked trail in view ticks and commits"
    );
    assert_eq!(
        edges(&app, frozen_trail),
        0,
        "an unlinked trail inside the draw set freezes"
    );
}

/// A host-driven ribbon's enable track samples the ribbon's own bone state (`0x830785` indexes
/// the bone-state array by the ribbon's bone; `0x82b270` reads that state's sequence at
/// `0x82b280` and time), so an upper-body overlay on bone 1 wins over a heavier base on bone 0,
/// with the overlay clip's time.
#[test]
fn a_ribbons_enable_track_samples_the_overlay_on_its_own_bone() {
    use bevy::animation::graph::AnimationNodeIndex;
    use bevy::ecs::system::RunSystemOnce;

    let base = AnimationNodeIndex::new(0);
    let upper = AnimationNodeIndex::new(1);
    // Bone 0 is the leg outside the upper subtree (mask group 2); bone 1 is in it.
    let mut pose = benilla_assets::PoseSource {
        bone_masks: vec![1 << 2, 0],
        ..Default::default()
    };
    pose.set_node(base, 0, 0);
    pose.set_node(upper, 1, 1 << 2);
    pose.set_node_seq(base, 0);
    pose.set_node_seq(upper, 1);
    let clip = |anim_id: u16, node, seq_index| benilla_assets::AnimClip {
        anim_id,
        seq_index,
        node,
        looping: true,
        duration: 4.0,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        arm_nodes: None,
        upper_node: None,
        frequency: 0,
        replay: (0, 0),
        poses_bones: false,
    };
    let anims = benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(0, base, 0), clip(1, upper, 1)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimationPlayer::default();
    player.play(base).set_weight(8.0);
    player.animation_mut(base).unwrap().seek_to(0.5);
    player.play(upper).set_weight(1.0);
    player.animation_mut(upper).unwrap().seek_to(0.1);

    let mut app = ribbon_test_app();
    let host = app.world_mut().spawn((player, anims)).id();
    let owner = spawn_ribbon_owner(&mut app, [10.0, 0.0, 0.0], true);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut ribbon = test_ribbon_model(texture);
    ribbon.def.bone = 1;
    // Slot 0's animation (id 0) is dark; the overlay's (id 1) lights only in [0.05, 0.2) s,
    // so the overlay clip's 0.1 s time is required.
    ribbon.def.visible = Some(benilla_formats::RibbonVisibility::new(
        std::collections::HashMap::from([
            (0u16, vec![(0.0, false)]),
            (1u16, vec![(0.0, false), (0.05, true), (0.2, false)]),
        ]),
    ));
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon_linked(
                &mut commands,
                &ribbon,
                owner,
                false,
                1.0,
                RibbonSeq::Host(host),
                None,
                false,
                None,
                None,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(trail)
        .insert(GlobalTransform::IDENTITY);
    for _ in 0..3 {
        app.update();
    }
    assert!(
        edges(&app, trail) >= 2,
        "the ribbon's bone 1 reads the overlay's slot and 0.1 s time, not the heavier base's"
    );
}

/// A host-driven ribbon on a bone outside an upper-body overlay's mask samples its enable track
/// at the gait's sequence and clip time, even with the overlay heavier: `0x830785`-`0x83078f`
/// picks the ribbon bone's state and `0x8307a0` samples the track at it.
#[test]
fn a_ribbon_outside_the_overlay_samples_the_gaits_sequence_and_time() {
    use bevy::animation::graph::AnimationNodeIndex;
    use bevy::ecs::system::RunSystemOnce;

    let gait = AnimationNodeIndex::new(0);
    let overlay = AnimationNodeIndex::new(1);
    // Bone 0 is the hip, in the overlay's subtree (mask group 3); bone 1 is a foot outside it.
    let mut pose = benilla_assets::PoseSource {
        bone_masks: vec![0, 1 << 3],
        ..Default::default()
    };
    pose.set_node(gait, 0, 0);
    pose.set_node(overlay, 1, 1 << 3);
    pose.set_node_seq(gait, 0);
    pose.set_node_seq(overlay, 1);
    let clip = |anim_id: u16, node, seq_index| benilla_assets::AnimClip {
        anim_id,
        seq_index,
        node,
        looping: true,
        duration: 2.0,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        arm_nodes: None,
        upper_node: None,
        frequency: 0,
        replay: (0, 0),
        poses_bones: false,
    };
    let anims = benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(4, gait, 0), clip(5, overlay, 1)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimationPlayer::default();
    player.play(gait).set_weight(1.0);
    player.animation_mut(gait).unwrap().seek_to(0.5);
    player.play(overlay).set_weight(5.0);
    player.animation_mut(overlay).unwrap().seek_to(0.1);

    let mut app = ribbon_test_app();
    let host = app.world_mut().spawn((player, anims)).id();
    let owner = spawn_ribbon_owner(&mut app, [12.0, 0.0, 0.0], true);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut ribbon = test_ribbon_model(texture);
    ribbon.def.bone = 1;
    // The gait (slot 0) shows only in [0.4, 0.6) s; the overlay (slot 1) stays dark, so only the
    // gait's slot at the gait's own time lights the trail.
    ribbon.def.visible = Some(benilla_formats::RibbonVisibility::new(
        std::collections::HashMap::from([
            (0u16, vec![(0.0, false), (0.4, true), (0.6, false)]),
            (1u16, vec![(0.0, false)]),
        ]),
    ));
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon_linked(
                &mut commands,
                &ribbon,
                owner,
                false,
                1.0,
                RibbonSeq::Host(host),
                None,
                false,
                None,
                None,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(trail)
        .insert(GlobalTransform::IDENTITY);
    for _ in 0..3 {
        app.update();
    }
    assert!(
        edges(&app, trail) >= 2,
        "the foot bone reads the gait's slot at the gait's 0.5 s, not the heavier overlay's"
    );
}

/// The ribbon value tracks sample at the ribbon bone's own sequence and clip time
/// (`0x8307c4`-`0x8307e5` indexes the bone-state array by the ribbon's bone, and the height,
/// alpha, colour and texture-slot blocks after it do the same), not on the trail's spawn age.
#[test]
fn a_ribbons_height_samples_its_bones_clip_time_not_the_trails_age() {
    use bevy::animation::graph::AnimationNodeIndex;
    use bevy::ecs::system::RunSystemOnce;

    let base = AnimationNodeIndex::new(0);
    let upper = AnimationNodeIndex::new(1);
    let mut pose = benilla_assets::PoseSource {
        bone_masks: vec![1 << 2, 0],
        ..Default::default()
    };
    pose.set_node(base, 0, 0);
    pose.set_node(upper, 1, 1 << 2);
    pose.set_node_seq(base, 0);
    pose.set_node_seq(upper, 1);
    let clip = |anim_id: u16, node, seq_index| benilla_assets::AnimClip {
        anim_id,
        seq_index,
        node,
        looping: true,
        duration: 4.0,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        arm_nodes: None,
        upper_node: None,
        frequency: 0,
        replay: (0, 0),
        poses_bones: false,
    };
    let anims = benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(0, base, 0), clip(1, upper, 1)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimationPlayer::default();
    player.play(base).set_weight(8.0);
    player.animation_mut(base).unwrap().seek_to(0.0);
    player.play(upper).set_weight(1.0);
    player.animation_mut(upper).unwrap().seek_to(0.9);
    let mut app = ribbon_test_app();
    let host = app.world_mut().spawn((player, anims)).id();
    let owner = spawn_ribbon_owner(&mut app, [10.0, 0.0, 0.0], true);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut ribbon = test_ribbon_model(texture);
    ribbon.def.bone = 1;
    // Old age sampling reads 0.2-0.6 of the ramp over the first 0.3 s; the bone's 0.9 s reads 1.8.
    ribbon.def.height_above =
        benilla_formats::RibbonTrack::one_slot(vec![(0.0, 0.0), (1.0, 2.0)], 4.0, false, true);
    ribbon.def.height_below = benilla_formats::RibbonTrack::constant(0.0);
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon_linked(
                &mut commands,
                &ribbon,
                owner,
                false,
                1.0,
                RibbonSeq::Host(host),
                None,
                false,
                None,
                None,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(trail)
        .insert(GlobalTransform::IDENTITY);
    for _ in 0..3 {
        app.update();
    }
    let widest = app
        .world()
        .get::<RibbonTrail>(trail)
        .unwrap()
        .edges
        .iter()
        .map(|e| (e.top - e.bottom).length())
        .fold(0.0, f32::max);
    assert!(
        widest > 1.5,
        "the bone's 0.9 s clip time gives a 1.8-yd cross-section, got {widest}"
    );
}

/// The enable track is keyed by the bone state's file sequence slot itself
/// (`0x82b280`-`0x82b28e`), so a second variation of the same animation id reads its own keys.
#[test]
fn a_ribbons_enable_track_reads_its_own_sequence_slot() {
    use bevy::animation::graph::AnimationNodeIndex;
    use bevy::ecs::system::RunSystemOnce;

    let first = AnimationNodeIndex::new(0);
    let second = AnimationNodeIndex::new(1);
    let mut pose = benilla_assets::PoseSource {
        bone_masks: vec![0],
        ..Default::default()
    };
    pose.set_node(first, 0, 0);
    pose.set_node(second, 1, 0);
    pose.set_node_seq(first, 0);
    pose.set_node_seq(second, 1);
    let clip = |node, seq_index| benilla_assets::AnimClip {
        anim_id: 0,
        seq_index,
        node,
        looping: true,
        duration: 4.0,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        arm_nodes: None,
        upper_node: None,
        frequency: 0,
        replay: (0, 0),
        poses_bones: false,
    };
    let anims = benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(first, 0), clip(second, 1)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimationPlayer::default();
    player.play(second).set_weight(1.0);
    player.animation_mut(second).unwrap().seek_to(0.1);
    let mut app = ribbon_test_app();
    let host = app.world_mut().spawn((player, anims)).id();
    let owner = spawn_ribbon_owner(&mut app, [10.0, 0.0, 0.0], true);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut ribbon = test_ribbon_model(texture);
    ribbon.def.visible = Some(benilla_formats::RibbonVisibility::new(
        std::collections::HashMap::from([
            (0u16, vec![(0.0, false)]),
            (1u16, vec![(0.0, false), (0.05, true), (0.2, false)]),
        ]),
    ));
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon_linked(
                &mut commands,
                &ribbon,
                owner,
                false,
                1.0,
                RibbonSeq::Host(host),
                None,
                false,
                None,
                None,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(trail)
        .insert(GlobalTransform::IDENTITY);
    for _ in 0..3 {
        app.update();
    }
    assert!(
        edges(&app, trail) >= 2,
        "the second variation's slot 1 reads its own lit window at 0.1 s"
    );
}

/// A fixed-slot trail (a worn item or a placed doodad) keeps advancing its clip time
/// (`0x8307a0`, `0x8307aa`-`0x830905` sample at the ribbon bone's live clip time), so a height
/// ramp and an enable window closing at t = 0 never freeze it: they read the trail's age,
/// wrapped by the slot's loop.
#[test]
fn a_fixed_slot_ribbon_samples_its_tracks_on_the_trails_age() {
    use bevy::ecs::system::RunSystemOnce;

    let mut app = ribbon_test_app();
    let owner = spawn_ribbon_owner(&mut app, [10.0, 0.0, 0.0], true);
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let mut ribbon = test_ribbon_model(texture);
    ribbon.def.height_above =
        benilla_formats::RibbonTrack::one_slot(vec![(0.0, 0.0), (1.0, 2.0)], 2.0, false, true);
    ribbon.def.height_below = benilla_formats::RibbonTrack::constant(0.0);
    ribbon.def.visible = Some(benilla_formats::RibbonVisibility::new(
        std::collections::HashMap::from([(0u16, vec![(0.0, false), (0.2, true)])]),
    ));
    let trail = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| {
            spawn_ribbon(
                &mut commands,
                &ribbon,
                owner,
                false,
                1.0,
                RibbonSeq::Fixed(0),
                None,
                false,
            )
        })
        .unwrap()
        .expect("the trail spawns");
    app.world_mut()
        .entity_mut(trail)
        .insert(GlobalTransform::IDENTITY);
    for _ in 0..4 {
        app.update();
    }
    let widest = app
        .world()
        .get::<RibbonTrail>(trail)
        .unwrap()
        .edges
        .iter()
        .map(|e| (e.top - e.bottom).length())
        .fold(0.0, f32::max);
    assert!(
        edges(&app, trail) >= 2,
        "the enable window opens at 0.2 s of the trail's age"
    );
    assert!(
        widest > 0.4,
        "the height ramp reaches about 0.6 yd at 0.3 s, got {widest}"
    );
}
