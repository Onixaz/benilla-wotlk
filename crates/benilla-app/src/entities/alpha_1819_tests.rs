//! Pins for #1819: a model batch's animated alpha is sampled, composed and culled in the scene's
//! animate after the time advance and the key handlers (`0x81c9c0` at `0x79ac08`, `0x821a20` at
//! `0x79ac13`).

use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle, AnimationNodeIndex};
use bevy::animation::{AnimationClip, AnimationPlayer};
use bevy::app::AnimationSystems;
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;

use benilla_assets::ModelAnimations;
use benilla_formats::ModelBlend;
use benilla_world::doodad_anim::MatAnim;
use benilla_world::model_render::{ModelKind, ModelPart};

/// A minimal app carrying the real batch-alpha systems of both crates plus the Bevy animation
/// advance and the rig pose evaluator, over a manual clock of `step_ms`.
fn scene_alpha_app(step_ms: u64) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<AnimationClip>()
        .init_asset::<AnimationGraph>()
        .init_asset::<benilla_assets::materials::WowModelMaterial>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(step_ms),
    ));
    app.init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
        .init_resource::<benilla_world::rig_palette::RigPalettes>()
        .init_resource::<benilla_world::dev_state::DebugState>()
        .init_resource::<benilla_world::view::ProjectedTextures>()
        .init_resource::<benilla_world::view::Viewer>()
        .init_resource::<benilla_world::art_scope::ArtScopeState>()
        .init_resource::<benilla_world::art_scope::ArtCensus>()
        .init_resource::<benilla_world::straddle::WaterClips>()
        .add_message::<benilla_world::world_map::MapChange>()
        .add_message::<crate::creature_anim::AnimSoundEvent>()
        .init_resource::<crate::entities::PendingMissiles>();
    benilla_world::particles::add_particle_sim(&mut app);
    app.add_plugins(benilla_world::doodad_anim::DoodadAnimPlugin);
    benilla_world::model_fade::plugin(&mut app);
    benilla_world::model_render::plugin(&mut app);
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
    app.configure_sets(
        PostUpdate,
        crate::creature_anim::UnitKeyHandlers
            .after(bevy::animation::transition::expire_completed_transitions)
            .before(benilla_world::rig_anim::evaluate_rig_poses),
    );
    app.add_systems(
        PostUpdate,
        crate::ranged_flex::flex_ranged_props.in_set(crate::creature_anim::UnitKeyHandlers),
    );
    // The unit lane's alpha writer, after the visibility authority that culls on the same value.
    app.add_systems(
        PostUpdate,
        super::apply_unit_mat_alpha.after(benilla_world::model_render::ModelVisSet),
    );
    app
}

/// A batch's per-sequence alpha: slot 0 hides it, slot 1 draws it whole.
fn two_sequence_alpha() -> std::sync::Arc<benilla_formats::AlphaAnim> {
    let hidden = benilla_formats::ScalarAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, 0.0)],
    };
    std::sync::Arc::new(
        benilla_formats::AlphaAnim::new(vec![
            benilla_formats::AlphaSeq {
                color: Some(hidden),
                weight: None,
            },
            benilla_formats::AlphaSeq::default(),
        ])
        .expect("a hiding sequence is worth carrying"),
    )
}

/// A prop's clip `$BWR` arms (161 BowRelease) shows its batch's alpha and visibility the same
/// update: the key handler arms the prop's player ahead of the animate, which samples and draws
/// on the sequence it left.
#[test]
fn a_bwr_armed_prop_shows_its_batch_alpha_and_visibility_the_same_update() {
    use crate::entities::attach_id::BULLET;
    use crate::entities::BoneAttach;
    use crate::ranged_flex::{torso_playing, RangedProp};
    let mut app = scene_alpha_app(100);
    let wearer = app
        .world_mut()
        .spawn((
            torso_playing(49),
            BoneAttach {
                points: [(BULLET, (0u16, Vec3::ZERO))].into(),
                markers: Default::default(),
            },
        ))
        .id();
    let stand = AnimationNodeIndex::new(1);
    let release = AnimationNodeIndex::new(2);
    let clip = |anim_id: u16, node, seq_index| benilla_assets::AnimClip {
        anim_id,
        seq_index,
        node,
        looping: true,
        duration: 1.0,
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
    let prop_anims = ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(0, stand, 0), clip(161, release, 1)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let prop = app
        .world_mut()
        .spawn((
            AnimationPlayer::default(),
            prop_anims,
            RangedProp { owner: wearer },
        ))
        .id();
    let part = app
        .world_mut()
        .spawn((
            ModelPart {
                kind: ModelKind::Creature,
                blend: ModelBlend::Opaque,
            },
            GlobalTransform::IDENTITY,
            Visibility::Inherited,
            bevy::mesh::MeshTag(0),
            MatAnim::following(two_sequence_alpha(), prop),
        ))
        .id();
    crate::entities::PendingMissiles::queue_a_shot(&mut app, wearer);
    app.world_mut()
        .write_message(crate::creature_anim::AnimSoundEvent {
            entity: wearer,
            ident: *b"$BWR",
            data: 0,
            anim_id: 49,
            pos: None,
            effect: None,
        });
    app.update();

    let current = app.world().entity(part).get::<MatAnim>().unwrap().current;
    let tag = app
        .world()
        .entity(part)
        .get::<bevy::mesh::MeshTag>()
        .unwrap()
        .0;
    let vis = *app.world().entity(part).get::<Visibility>().unwrap();
    assert_eq!(
        current, 1.0,
        "the $BWR clip's alpha is sampled on the update that armed it"
    );
    assert!(
        benilla_world::mesh_tag::alpha_of(tag) > 0.99,
        "the batch's tag carries the clip's alpha this update: {tag:#x}"
    );
    assert_eq!(
        vis,
        Visibility::Inherited,
        "A > 0 leaves the batch drawn on the update the key armed it"
    );
}

/// A unit batch whose alpha follows its clip time changes on the same update as its pose: both
/// read the clock this frame's advance left.
#[test]
fn a_unit_batchs_alpha_follows_its_sequence_on_the_pose_update() {
    let mut app = scene_alpha_app(500);
    let node = AnimationNodeIndex::new(1);
    let mut pose = benilla_assets::PoseSource::default();
    let mut pose_clip = benilla_assets::PoseClip::default();
    pose_clip.push(benilla_assets::PoseBone {
        bone: 0,
        translation: benilla_assets::PoseTrack::new(&[(0.0, Vec3::ZERO), (2.0, Vec3::splat(2.0))]),
        rotation: benilla_assets::PoseTrack::default(),
        scale: benilla_assets::PoseTrack::default(),
    });
    pose.clips.push(pose_clip);
    let mut clip = AnimationClip::default();
    clip.set_duration(2.0);
    let clip_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationClip>>()
        .add(clip);
    let (graph, graph_node) = AnimationGraph::from_clip(clip_handle);
    assert_eq!(graph_node, node);
    pose.set_node(node, 0, 0);
    pose.set_node_seq(node, 0);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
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
    let alpha = std::sync::Arc::new(
        benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
            color: Some(benilla_formats::ScalarAnim {
                period: 2.0,
                step: false,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, 0.0), (2.0, 1.0)],
            }),
            weight: None,
        }])
        .expect("an alpha track is worth carrying"),
    );
    let mut player = AnimationPlayer::default();
    player.play(node).repeat();
    let root = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::IDENTITY,
            Visibility::Inherited,
            ModelPart {
                kind: ModelKind::Creature,
                blend: ModelBlend::Opaque,
            },
            bevy::mesh::MeshTag(0),
            player,
            AnimationGraphHandle(graph_handle),
            anims,
        ))
        .id();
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
    app.world_mut()
        .entity_mut(root)
        .insert(benilla_world::rig_anim::RigPose::new(root, &skeleton));
    app.world_mut()
        .entity_mut(root)
        .insert(MatAnim::following(alpha.clone(), root));

    let mut moved = false;
    for frame in 0..3 {
        app.update();

        let seek = {
            let p = app.world().entity(root).get::<AnimationPlayer>().unwrap();
            p.animation(node).expect("clip still playing").seek_time()
        };
        let pose_x = app
            .world()
            .entity(root)
            .get::<benilla_world::rig_anim::RigPose>()
            .unwrap()
            .locals[0]
            .translation
            .x;
        let current = app.world().entity(root).get::<MatAnim>().unwrap().current;
        let tag = app
            .world()
            .entity(root)
            .get::<bevy::mesh::MeshTag>()
            .unwrap()
            .0;
        let vis = *app.world().entity(root).get::<Visibility>().unwrap();
        assert!(
            (pose_x - seek).abs() < 1e-3,
            "frame {frame}: the pose samples this frame's clip clock ({seek}): {pose_x}"
        );
        let expected = alpha.sample(Some(0), seek, 0.0);
        assert!(
            (current - expected).abs() < 1e-3,
            "frame {frame}: the batch alpha samples the same advanced clock: {current} vs \
             {expected} at {seek}"
        );
        assert!(
            (benilla_world::mesh_tag::alpha_of(tag) - expected.max(1.0 / 63.0)).abs() < 0.01,
            "frame {frame}: the batch's tag carries the advanced alpha: {tag:#x}"
        );
        if seek > 0.0 {
            moved = true;
            assert_eq!(
                vis,
                Visibility::Inherited,
                "A > 0 leaves the batch drawn on the pose's update"
            );
        }
    }
    assert!(moved, "the advance moved the clip clock");
}
