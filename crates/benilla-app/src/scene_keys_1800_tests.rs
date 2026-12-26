//! Pins for #1800: a model's emitters tick with the scene animate list's membership
//! (`0x821bfd` -> `0x828a00` -> `0x8309c0` -> `0x97eb10`) and draw by the draw set.

use super::*;
use crate::creature_anim::AnimDriver;
use benilla_world::rig_anim::AnimParked;
use benilla_world::scene_list::SceneAnimLinked;
use bevy::ecs::system::RunSystemOnce;

/// An app running the scene gate, the clip clock advance and the pose evaluator over a manual
/// 100 ms clock.
fn attached_pose_app() -> App {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;
    use bevy::time::TimeUpdateStrategy;

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<AnimationClip>()
        .init_asset::<AnimationGraph>()
        .init_asset::<benilla_assets::WmoModel>()
        .init_resource::<ViewDistance>();
    app.add_message::<AnimSoundEvent>();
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
            .in_set(AnimationSystems),
    );
    app.add_systems(
        PostUpdate,
        benilla_world::rig_anim::evaluate_rig_poses
            .in_set(AnimationSystems)
            .after(bevy::animation::transition::expire_completed_transitions),
    );
    app
}

/// A constant attachment visibility track for attachment id 0.
fn slot_track(shown: bool) -> benilla_formats::AttachmentVisibility {
    let anim = benilla_formats::KeyAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, f32::from(u8::from(shown)))],
    };
    let loops = benilla_formats::SeqLoops::new(vec![Some(anim)]).expect("a loop");
    benilla_formats::AttachmentVisibility::new(vec![Some(loops)])
}

/// A child model under `parent` at attachment slot `slot`, its looping 4 s clip posing bone 0 at
/// `translation.x = t` and its own pose buffer.
fn spawn_animated_child(app: &mut App, parent: Entity, slot: u16) -> Entity {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    let mut pose = benilla_assets::PoseSource::default();
    let mut pose_clip = benilla_assets::PoseClip::default();
    pose_clip.push(benilla_assets::PoseBone {
        bone: 0,
        translation: benilla_assets::PoseTrack::new(&[(0.0, Vec3::ZERO), (4.0, Vec3::splat(4.0))]),
        rotation: benilla_assets::PoseTrack::default(),
        scale: benilla_assets::PoseTrack::default(),
    });
    pose.clips.push(pose_clip);
    let mut clip = AnimationClip::default();
    clip.set_duration(4.0);
    let clip_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationClip>>()
        .add(clip);
    let (graph, node) = AnimationGraph::from_clip(clip_handle);
    pose.set_node(node, 0, 0);
    pose.set_node_seq(node, 0);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut player = AnimationPlayer::default();
    player.play(node).repeat();
    let anims = benilla_assets::ModelAnimations {
        graph: graph_handle.clone(),
        clips: vec![benilla_assets::AnimClip {
            anim_id: 0,
            seq_index: 0,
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
            poses_bones: true,
        }],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let skeleton = benilla_assets::ModelSkeleton {
        joints: vec![benilla_assets::ModelJoint {
            parent: -1,
            local_translation: Vec3::ZERO,
            billboard: None,
            parent_arm: None,
        }],
        spine_bone: None,
        head_bone: None,
        wheel_bones: [None; 8],
    };
    let root = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            benilla_world::model_fade::ParentModel(parent),
            benilla_world::scene_list::AttachedSlot(slot),
            player,
            AnimationGraphHandle(graph_handle),
            anims,
        ))
        .id();
    app.world_mut()
        .entity_mut(root)
        .insert(benilla_world::rig_anim::RigPose::new(root, &skeleton));
    root
}

/// An attached child model's pose, keys and draw follow its parent's animate decision and the
/// parent's attachment record byte (`0x82e5f4` -> `0x82e608` skips the child, its key walk
/// `0x8324b0`, and its draw pass `0x828f50` -> `0x828f5e` -> `0x828a00`), while its clock stays the
/// scene clock (`0x82f467`, `0x82f47c`-`0x82f4ab`): hidden or unlinked, the pose holds and the
/// root is not drawn; on the next shown link the pose is at the current phase.
#[test]
fn an_attached_childs_pose_holds_on_a_hidden_slot_and_while_its_parent_unlinks() {
    let mut app = attached_pose_app();
    let parent = app
        .world_mut()
        .spawn((
            SceneAnimLinked(true),
            benilla_world::scene_list::AttachmentVisibility(std::sync::Arc::new(slot_track(true))),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let child = spawn_animated_child(&mut app, parent, 0);
    let clock = |app: &App| -> f32 {
        let player = app.world().get::<AnimationPlayer>(child).expect("player");
        let (_, anim) = player.playing_animations().next().expect("clip");
        anim.seek_time()
    };
    let bone = |app: &App| -> f32 {
        app.world()
            .entity(child)
            .get::<benilla_world::rig_anim::RigPose>()
            .expect("pose")
            .locals[0]
            .translation
            .x
    };
    let parked = |app: &App| app.world().entity(child).contains::<AnimParked>();
    let hidden =
        |app: &App| app.world().entity(child).get::<Visibility>() == Some(&Visibility::Hidden);
    for _ in 0..3 {
        app.update();
    }
    let linked_at = clock(&app);
    let linked_bone = bone(&app);
    assert!(linked_at > 0.0, "the clip clock runs");
    assert!(
        (linked_bone - linked_at).abs() < 1e-3,
        "a linked shown child poses at its clock ({linked_at}): {linked_bone}"
    );
    assert!(!parked(&app) && !hidden(&app), "linked and shown: live");
    // Parent's attachment record byte reads 0: the pose holds, the root is hidden, the clock runs.
    app.world_mut()
        .entity_mut(parent)
        .insert(benilla_world::scene_list::AttachmentVisibility(
            std::sync::Arc::new(slot_track(false)),
        ));
    for frame in 1..=3 {
        app.update();
        let expected = linked_at + frame as f32 * 0.1;
        assert!(
            (clock(&app) - expected).abs() < 1e-3,
            "a hidden-slot child keeps the scene clock ({expected}): {}",
            clock(&app)
        );
        assert_eq!(bone(&app), linked_bone, "the hidden slot holds the pose");
        assert!(parked(&app), "the hidden slot parks the child");
        assert!(hidden(&app), "the hidden slot stops its draw");
    }
    // Slot shown again: the next animate poses at the scene-clock phase.
    app.world_mut()
        .entity_mut(parent)
        .insert(benilla_world::scene_list::AttachmentVisibility(
            std::sync::Arc::new(slot_track(true)),
        ));
    app.update();
    let shown_at = clock(&app);
    assert!(
        (bone(&app) - shown_at).abs() < 1e-3,
        "shown again, the pose samples the scene clock ({shown_at}): {}",
        bone(&app)
    );
    assert!(
        !parked(&app) && !hidden(&app),
        "shown again: live and drawn"
    );
    // Parent outside the animate list: the same hold and the same scene-clock resume.
    app.world_mut()
        .entity_mut(parent)
        .get_mut::<SceneAnimLinked>()
        .unwrap()
        .0 = false;
    let unlinked_at = clock(&app);
    let unlinked_bone = bone(&app);
    for frame in 1..=3 {
        app.update();
        let expected = unlinked_at + frame as f32 * 0.1;
        assert!(
            (clock(&app) - expected).abs() < 1e-3,
            "an unlinked parent's child keeps the scene clock ({expected}): {}",
            clock(&app)
        );
        assert_eq!(
            bone(&app),
            unlinked_bone,
            "the unlinked parent holds the pose"
        );
        assert!(parked(&app), "the unlinked parent parks the child");
        assert!(hidden(&app), "the unlinked parent stops its draw");
    }
    app.world_mut()
        .entity_mut(parent)
        .get_mut::<SceneAnimLinked>()
        .unwrap()
        .0 = true;
    app.update();
    let relinked_at = clock(&app);
    assert!(
        (bone(&app) - relinked_at).abs() < 1e-3,
        "re-linked, the pose samples the scene clock ({relinked_at}): {}",
        bone(&app)
    );
    assert!(!parked(&app) && !hidden(&app), "re-linked: live and drawn");
}

/// The key app's 90° square projection and camera facing WoW +X.
fn test_projection() -> Projection {
    Projection::Perspective(bevy::camera::PerspectiveProjection {
        fov: std::f32::consts::FRAC_PI_2,
        aspect_ratio: 1.0,
        near: 0.1,
        far: 1000.0,
        ..default()
    })
}

/// A minimal app running the scene culls, the doodad gate, the key walk and the particle sim,
/// over a camera at the origin facing WoW +X.
fn effects_app() -> App {
    use bevy::time::TimeUpdateStrategy;
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<benilla_assets::WmoModel>();
    app.init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();
    app.init_resource::<ViewDistance>();
    app.init_resource::<AnimateList>();
    app.init_resource::<benilla_world::scene_list::GroupCulls>();
    app.init_resource::<benilla_world::scene_doodads::SceneDoodads>();
    app.init_resource::<benilla_world::ext_shadow::EntityCasts>();
    app.init_resource::<benilla_world::occlusion::OcclusionQueries>();
    app.init_resource::<benilla_world::wmo_portal::SortPortalView>();
    app.init_resource::<benilla_world::wmo_portal::ExteriorWindows>();
    app.init_resource::<benilla_world::wmo_portal::CameraInteriorClaim>();
    app.init_resource::<benilla_world::rig_palette::RigPalettes>();
    app.init_resource::<benilla_world::rig_anim::MovedModels>();
    app.add_message::<AnimSoundEvent>();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(200),
    ));
    benilla_world::particles::add_particle_sim(&mut app);
    app.add_systems(
        PostUpdate,
        cull_scene_anim_list.before(benilla_world::doodad_anim::DoodadGateSet),
    );
    benilla_world::doodad_anim::add_doodad_gate(&mut app);
    app.add_systems(
        PostUpdate,
        fire_scene_anim_keys.after(benilla_world::doodad_anim::DoodadGateSet),
    );
    app.configure_sets(
        PostUpdate,
        benilla_world::doodad_anim::DoodadGateSet
            .before(benilla_world::schedule::SceneStep::Effects),
    );
    let looking = Transform::from_translation(Vec3::ZERO).looking_to(
        benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
        Vec3::Y,
    );
    let projection = test_projection();
    let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
        &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
    );
    app.world_mut().spawn((
        WorldCamera,
        looking,
        GlobalTransform::from(looking),
        frustum,
        Camera::default(),
        projection,
    ));
    app
}

/// Turns the world camera to look along a WoW direction from the origin.
fn look_along(app: &mut App, dir: [f32; 3]) {
    let mut state = app
        .world_mut()
        .query_filtered::<Entity, With<WorldCamera>>();
    let camera = state.single(app.world()).expect("one world camera");
    let transform = Transform::from_translation(Vec3::ZERO)
        .looking_to(benilla_assets::coords::wow_to_bevy(dir), Vec3::Y);
    let projection = test_projection();
    let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
        &(projection.get_clip_from_view() * GlobalTransform::from(transform).affine().inverse()),
    );
    *app.world_mut().get_mut::<Transform>(camera).unwrap() = transform;
    *app.world_mut().get_mut::<GlobalTransform>(camera).unwrap() = GlobalTransform::from(transform);
    *app.world_mut()
        .get_mut::<bevy::camera::primitives::Frustum>(camera)
        .unwrap() = frustum;
}

/// One looping 1 s clip with a `$TST` key at 0.5 s on graph node 0.
fn clip_anims() -> benilla_assets::ModelAnimations {
    use bevy::animation::graph::AnimationNodeIndex;
    benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: vec![benilla_assets::AnimClip {
            anim_id: 7,
            seq_index: 0,
            node: AnimationNodeIndex::new(0),
            looping: true,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: vec![benilla_assets::ClipEvent {
                time: 0.5,
                ident: *b"$TST",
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
        pose: Default::default(),
    }
}

/// Spawns a plain looping emitter through the real spawn path, its cloud anchored at `anchor`.
fn spawn_test_emitter(
    app: &mut App,
    anchor: Entity,
    fade: Option<benilla_world::particles::EmitterFade>,
) -> Entity {
    use benilla_world::particles::{spawn_emitter, EmitClock, EmitterFrames};
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let emitter = benilla_assets::ModelEmitter {
        def: benilla_world::testing::plain_particle_def(),
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let e = app
        .world_mut()
        .run_system_once(move |mut commands: Commands| -> Option<Entity> {
            spawn_emitter(
                &mut commands,
                &emitter,
                Transform::IDENTITY,
                EmitterFrames {
                    anchor: Some(anchor),
                    ..default()
                },
                EmitClock::Pinned,
            )
        })
        .expect("the spawn system runs")
        .expect("the emitter spawns");
    let mut entity = app.world_mut().entity_mut(e);
    entity.insert(GlobalTransform::IDENTITY);
    if let Some(fade) = fade {
        entity.insert(fade);
    }
    e
}

/// An emitter on a doodad rejected within 10 yd keeps simulating while outside the draw set
/// (`0x821bfd` -> `0x828a00` -> `0x8309c0` -> `0x97eb10`, linked at `0x799a79` -> `0x799aab`);
/// one rejected beyond 10 yd is unlinked and its pool freezes.
#[test]
fn a_doodad_emitter_ticks_behind_the_camera_within_ten_yards_and_freezes_beyond() {
    let mut app = effects_app();
    let near_center = benilla_assets::coords::wow_to_bevy([5.0, 0.5, 0.0]);
    let far_center = benilla_assets::coords::wow_to_bevy([15.0, 0.5, 0.0]);
    let near = app
        .world_mut()
        .spawn((
            DoodadAnimHost::staged_map(0.5, near_center, None, 0.0, false).with_box_size(2.0),
            GlobalTransform::from_translation(near_center),
        ))
        .id();
    let far = app
        .world_mut()
        .spawn((
            DoodadAnimHost::staged_map(0.5, far_center, None, 0.0, false).with_box_size(2.0),
            GlobalTransform::from_translation(far_center),
        ))
        .id();
    let near_em = spawn_test_emitter(
        &mut app,
        near,
        Some(benilla_world::particles::EmitterFade::test_sphere(
            0.5,
            2.0,
            near_center,
        )),
    );
    let far_em = spawn_test_emitter(
        &mut app,
        far,
        Some(benilla_world::particles::EmitterFade::test_sphere(
            0.5, 2.0, far_center,
        )),
    );
    for _ in 0..4 {
        app.update();
    }
    let near_start = app
        .world()
        .get::<benilla_world::particles::ParticleEmitter>(near_em)
        .unwrap()
        .live();
    let far_start = app
        .world()
        .get::<benilla_world::particles::ParticleEmitter>(far_em)
        .unwrap()
        .live();
    assert!(near_start > 0 && far_start > 0, "both clouds spawn in view");
    // Turn to face +Y: both are rejected by the frustum, 5 yd and 15 yd from the camera.
    look_along(&mut app, [0.0, 1.0, 0.0]);
    {
        let mut stream = app
            .world_mut()
            .resource_mut::<benilla_world::particles::buffer::EffectQuads>();
        stream.verts.clear();
        stream.draws.clear();
        stream.pools.clear();
        stream.particles.clear();
    }
    for _ in 0..4 {
        app.update();
    }
    let near_now = app
        .world()
        .get::<benilla_world::particles::ParticleEmitter>(near_em)
        .unwrap();
    let far_now = app
        .world()
        .get::<benilla_world::particles::ParticleEmitter>(far_em)
        .unwrap();
    assert!(
        near_now.live() > near_start,
        "5 yd behind stays linked and keeps emitting ({} -> {})",
        near_start,
        near_now.live()
    );
    assert!(
        !near_now.drawn(),
        "outside the draw set it still does not draw"
    );
    let stream = app
        .world()
        .resource::<benilla_world::particles::buffer::EffectQuads>();
    assert_eq!(
        stream.verts.len() + stream.particles.len() + stream.draws.len(),
        0,
        "the linked cloud outside the draw set pushes no quads"
    );
    assert_eq!(
        far_now.live(),
        far_start,
        "15 yd behind is unlinked and its pool freezes"
    );
    assert!(!far_now.drawn());
}

/// A unit's and a GameObject's emitters follow the scene animate list membership the culls
/// write: linked they tick, stopped beyond the sorted-models reach they freeze.
#[test]
fn a_unit_and_gameobject_emitter_follow_the_animate_list() {
    let mut app = effects_app();
    let mut player = AnimationPlayer::default();
    player
        .play(bevy::animation::graph::AnimationNodeIndex::new(0))
        .repeat();
    let at = benilla_assets::coords::wow_to_bevy([40.0, 0.0, 0.0]);
    let bounds = SceneBounds {
        bbox: [Vec3::splat(-0.5), Vec3::splat(0.5)],
        radius: 0.5,
    };
    let go = app
        .world_mut()
        .spawn((
            crate::go_anim::GoAnim::seen_in(crate::go_anim::GO_STATE_READY),
            clip_anims(),
            player,
            Transform::from_translation(at),
            GlobalTransform::from_translation(at),
            bounds,
            MapLinkOrder(0),
            SceneAnimLinked::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player
        .play(bevy::animation::graph::AnimationNodeIndex::new(0))
        .repeat();
    let unit = app
        .world_mut()
        .spawn((
            clip_anims(),
            player,
            AnimDriver::default(),
            Transform::from_translation(at),
            GlobalTransform::from_translation(at),
            bounds,
            MapLinkOrder(0),
            SceneAnimLinked::default(),
        ))
        .id();
    let go_em = spawn_test_emitter(&mut app, go, None);
    let unit_em = spawn_test_emitter(&mut app, unit, None);
    for _ in 0..4 {
        app.update();
    }
    let go_linked = app.world().entity(go).get::<SceneAnimLinked>().unwrap().0;
    let unit_linked = app.world().entity(unit).get::<SceneAnimLinked>().unwrap().0;
    assert!(go_linked && unit_linked, "in view: both linked");
    let go_start = app
        .world()
        .get::<benilla_world::particles::ParticleEmitter>(go_em)
        .unwrap()
        .live();
    let unit_start = app
        .world()
        .get::<benilla_world::particles::ParticleEmitter>(unit_em)
        .unwrap()
        .live();
    assert!(go_start > 0 && unit_start > 0);
    // Move both behind the camera past the sorted-models reach: the culls stop them.
    let away = benilla_assets::coords::wow_to_bevy([-40.0, 0.0, 0.0]);
    for e in [go, unit] {
        *app.world_mut().get_mut::<Transform>(e).unwrap() = Transform::from_translation(away);
        *app.world_mut().get_mut::<GlobalTransform>(e).unwrap() =
            GlobalTransform::from_translation(away);
    }
    for _ in 0..4 {
        app.update();
    }
    assert!(!app.world().entity(go).get::<SceneAnimLinked>().unwrap().0);
    assert!(!app.world().entity(unit).get::<SceneAnimLinked>().unwrap().0);
    assert_eq!(
        app.world()
            .get::<benilla_world::particles::ParticleEmitter>(go_em)
            .unwrap()
            .live(),
        go_start,
        "an unlinked GameObject emitter freezes"
    );
    assert_eq!(
        app.world()
            .get::<benilla_world::particles::ParticleEmitter>(unit_em)
            .unwrap()
            .live(),
        unit_start,
        "an unlinked unit emitter freezes"
    );
}
