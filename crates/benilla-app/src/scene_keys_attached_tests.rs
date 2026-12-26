//! Pins for #1800: the attached-child gate walks the whole parent chain, as the parent's
//! attachment pass reaches a child only through every model above it (`0x82e550` -> `0x82e608`
//! -> `0x82e680`/`0x82e6fd`, the top walk skipping any model with a `+0x48` parent at `0x821b79`).

use super::*;
use benilla_world::model_fade::ParentModel;
use benilla_world::rig_anim::AnimParked;
use benilla_world::scene_list::{AttachedSlot, AttachmentVisibility, SceneAnimLinked};

/// [`clip_app`] with the pose evaluator.
fn chain_app() -> App {
    let mut app = clip_app();
    app.add_systems(
        PostUpdate,
        benilla_world::rig_anim::evaluate_rig_poses
            .after(bevy::animation::transition::expire_completed_transitions)
            .in_set(AnimationSystems),
    );
    app
}

/// The scene gate and the clip advance over a manual 100 ms clock.
pub(super) fn clip_app() -> App {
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
    app
}

/// Attachment id 0's record byte held at `shown` (a single key, read as a byte).
fn slot0(shown: bool) -> AttachmentVisibility {
    let anim = benilla_formats::KeyAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, if shown { 1.0 } else { 0.0 })],
    };
    let loops = benilla_formats::SeqLoops::new(vec![Some(anim)]).expect("a loop");
    AttachmentVisibility(std::sync::Arc::new(
        benilla_formats::AttachmentVisibility::new(vec![Some(loops)]),
    ))
}

/// A model with a looping 8 s clip moving bone 0 along +X at 1 yd/s, under `parent`.
pub(super) fn posed_model(app: &mut App, parent: Entity) -> Entity {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    let mut clip = AnimationClip::default();
    clip.set_duration(8.0);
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
    let mut bones = benilla_assets::PoseClip::default();
    bones.push(benilla_assets::PoseBone {
        bone: 0,
        translation: benilla_assets::PoseTrack::new(&[(0.0, Vec3::ZERO), (8.0, Vec3::X * 8.0)]),
        rotation: benilla_assets::PoseTrack::default(),
        scale: benilla_assets::PoseTrack::default(),
    });
    pose.clips.push(bones);
    pose.set_node(node, 0, 0);
    pose.set_node_seq(node, 0);
    let mut player = AnimationPlayer::default();
    player.play(node).repeat();
    let anims = benilla_assets::ModelAnimations {
        graph: graph.clone(),
        clips: vec![benilla_assets::AnimClip {
            anim_id: 0,
            seq_index: 0,
            node,
            looping: true,
            duration: 8.0,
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
    let model = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            ParentModel(parent),
            AttachedSlot(0),
            player,
            AnimationGraphHandle(graph),
            anims,
        ))
        .id();
    app.world_mut()
        .entity_mut(model)
        .insert(benilla_world::rig_anim::RigPose::new(model, &skeleton));
    model
}

/// A drawn model under `parent` at attachment slot 0 with no clip of its own.
fn mount_point(app: &mut App, parent: Entity) -> Entity {
    app.world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            ParentModel(parent),
            AttachedSlot(0),
        ))
        .id()
}

/// A child model under `parent` at attachment slot 0 with an empty player, so the gate can park it.
fn spawn_child(app: &mut App, parent: Entity) -> Entity {
    app.world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            ParentModel(parent),
            AttachedSlot(0),
            AnimationPlayer::default(),
        ))
        .id()
}

fn clock(app: &App, e: Entity) -> f32 {
    let player = app.world().get::<AnimationPlayer>(e).expect("a player");
    player
        .playing_animations()
        .next()
        .expect("a clip")
        .1
        .seek_time()
}

fn bone_x(app: &App, e: Entity) -> f32 {
    app.world()
        .get::<benilla_world::rig_anim::RigPose>(e)
        .expect("a pose")
        .locals[0]
        .translation
        .x
}

pub(super) fn parked(app: &App, e: Entity) -> bool {
    app.world().entity(e).contains::<AnimParked>()
}

fn hidden(app: &App, e: Entity) -> bool {
    app.world().get::<Visibility>(e) == Some(&Visibility::Hidden)
}

/// A grandchild whose middle model's slot byte reads zero on the root is never reached: the
/// root's pass skips the middle at `0x82e608` (`0x82e60d` -> `0x82e705`), so the middle's own pass
/// (`0x82e525`-`0x82e533` -> `0x82e550`) never runs, even though the middle shows the grandchild's
/// slot. The grandchild's pose holds and it is not drawn; its clock stays the scene clock
/// (`0x82f467`), and once the root's byte shows it poses at that phase.
#[test]
fn a_grandchild_holds_while_the_roots_byte_hides_its_middle_model() {
    let mut app = chain_app();
    let root = app
        .world_mut()
        .spawn((
            SceneAnimLinked(true),
            slot0(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let middle = mount_point(&mut app, root);
    app.world_mut().entity_mut(middle).insert(slot0(true));
    let leaf = posed_model(&mut app, middle);
    for _ in 0..3 {
        app.update();
    }
    assert!(
        !parked(&app, leaf) && !hidden(&app, leaf),
        "every byte shows"
    );
    assert!(
        (bone_x(&app, leaf) - clock(&app, leaf)).abs() < 1e-3,
        "posed at its clock"
    );
    // The root's byte for the middle's slot reads zero; the middle's own byte still shows.
    app.world_mut().entity_mut(root).insert(slot0(false));
    let held_at = clock(&app, leaf);
    let held_bone = bone_x(&app, leaf);
    for frame in 1..=4 {
        app.update();
        assert!(hidden(&app, middle), "the middle is not drawn");
        assert!(
            parked(&app, leaf),
            "the root's zero byte parks the grandchild"
        );
        assert!(hidden(&app, leaf), "and keeps it out of the draw");
        assert_eq!(bone_x(&app, leaf), held_bone, "its pose holds");
        let want = held_at + frame as f32 * 0.1;
        assert!(
            (clock(&app, leaf) - want).abs() < 1e-3,
            "its clock keeps the scene time ({want}): {}",
            clock(&app, leaf)
        );
    }
    app.world_mut().entity_mut(root).insert(slot0(true));
    app.update();
    let now = clock(&app, leaf);
    assert!(
        (now - held_at - 0.5).abs() < 1e-3,
        "the scene clock ran on: {now}"
    );
    assert!(!parked(&app, leaf) && !hidden(&app, leaf), "reached again");
    assert!(
        (bone_x(&app, leaf) - now).abs() < 1e-3,
        "posed at the scene-clock phase ({now}), not the held one: {}",
        bone_x(&app, leaf)
    );
    // The root shows the middle, the middle's own byte hides the grandchild: a zero byte on any
    // edge of the chain parks it, whatever the edges above read.
    app.world_mut().entity_mut(middle).insert(slot0(false));
    for _ in 0..2 {
        app.update();
        assert!(!hidden(&app, middle), "the root still draws the middle");
        assert!(
            parked(&app, leaf),
            "the middle's zero byte parks the grandchild"
        );
        assert!(hidden(&app, leaf), "and keeps it out of the draw");
    }
}

/// A grandchild of an unlinked root is parked even though its middle model carries no verdict of
/// its own: only the root is in the top walk (`0x821b75`/`0x821b79`), and its pass is what reaches
/// the middle and, through it, the grandchild.
#[test]
fn a_grandchild_holds_while_the_root_is_out_of_the_animate_list() {
    let mut app = chain_app();
    let root = app
        .world_mut()
        .spawn((
            SceneAnimLinked(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let middle = mount_point(&mut app, root);
    let leaf = posed_model(&mut app, middle);
    for _ in 0..2 {
        app.update();
    }
    assert!(!parked(&app, leaf) && !hidden(&app, leaf), "linked: live");
    app.world_mut().get_mut::<SceneAnimLinked>(root).unwrap().0 = false;
    let held_bone = bone_x(&app, leaf);
    for _ in 0..3 {
        app.update();
        assert!(parked(&app, leaf), "an unlinked root parks the grandchild");
        assert!(hidden(&app, leaf), "and stops its draw");
        assert!(hidden(&app, middle), "and the middle's");
        assert_eq!(bone_x(&app, leaf), held_bone, "the pose holds");
    }
    app.world_mut().get_mut::<SceneAnimLinked>(root).unwrap().0 = true;
    app.update();
    assert!(
        !parked(&app, leaf) && !hidden(&app, leaf),
        "re-linked: live"
    );
}

/// A model detached from its owner (`0x8274f0` clears `+0x48` at `0x82751e`) is walked by the top
/// walk as its own model, so a child hanging off it keeps animating and drawing while the old
/// owner is out of the animate list.
#[test]
fn a_child_of_a_detached_model_runs_while_the_old_owner_unlinks() {
    let mut app = chain_app();
    let owner = app
        .world_mut()
        .spawn((
            SceneAnimLinked(false),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let plant = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            ParentModel(owner),
            benilla_world::scene_list::DetachedModel,
        ))
        .id();
    let leaf = posed_model(&mut app, plant);
    let start = bone_x(&app, leaf);
    for _ in 0..3 {
        app.update();
        assert!(
            !parked(&app, leaf),
            "the detached model's child is animated"
        );
        assert!(!hidden(&app, leaf), "and drawn");
    }
    assert!(bone_x(&app, leaf) > start, "its pose advanced");
}

/// The ammo's body-seat hide is benilla's own draw state, composed with the parent's verdict: a
/// linked, shown parent never shows a seat-hidden root, but still poses it (`0x82e608` reads the
/// record byte, not the seat).
#[test]
fn a_seat_hidden_root_stays_hidden_under_a_linked_shown_parent() {
    let mut app = chain_app();
    let wearer = app
        .world_mut()
        .spawn((
            SceneAnimLinked(true),
            slot0(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let ammo = posed_model(&mut app, wearer);
    app.world_mut()
        .entity_mut(ammo)
        .insert((SeatHidden, Visibility::Hidden));
    for _ in 0..3 {
        app.update();
        assert!(hidden(&app, ammo), "the seat hide holds");
        assert!(!parked(&app, ammo), "the seat hide does not park the pose");
    }
    app.world_mut().entity_mut(ammo).remove::<SeatHidden>();
    app.update();
    assert!(!hidden(&app, ammo), "off the seat, the root draws");
}

/// A clip record for graph node `node` and file sequence slot `seq_index`.
fn plain_clip(
    node: bevy::animation::graph::AnimationNodeIndex,
    seq_index: usize,
) -> benilla_assets::AnimClip {
    benilla_assets::AnimClip {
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
    }
}

/// Attachment id 0 on record bone `bone`: set 0 holds `base_shown`, set 1 samples the keyed
/// overlay track at the clip time (0.4 s period, step).
fn slot_track_on_bone(
    bone: u16,
    base_shown: bool,
    overlay_keys: Vec<(f32, f32)>,
) -> AttachmentVisibility {
    let constant = |v: f32| benilla_formats::KeyAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, v)],
    };
    let overlay = benilla_formats::KeyAnim {
        period: 0.4,
        step: true,
        wrap: true,
        gseq: false,
        keys: overlay_keys,
    };
    let loops = benilla_formats::SeqLoops::new(vec![
        Some(constant(f32::from(u8::from(base_shown)))),
        Some(overlay),
    ])
    .expect("a loop");
    AttachmentVisibility(std::sync::Arc::new(
        benilla_formats::AttachmentVisibility::with_bones(vec![Some((bone, loops))]),
    ))
}

/// Attachment id 0 on record bone 1: set 0 holds `base_shown`, set 1 samples the keyed overlay
/// track at the clip time (0.4 s period, step).
fn overlay_slot_track(base_shown: bool, overlay_keys: Vec<(f32, f32)>) -> AttachmentVisibility {
    slot_track_on_bone(1, base_shown, overlay_keys)
}

/// The attachment record's byte is sampled at its own bone's sequence (`0x82e5a1`-`0x82e5ab`
/// indexes the bone state array by the record's bone; `0x82b270` reads that state's sequence at
/// `0x82b280` and time), so an upper-body overlay's node on bone 1 wins over a heavier base on
/// bone 0, with the overlay clip's time.
#[test]
fn the_attachment_byte_samples_the_record_bones_overlay_node() {
    use bevy::animation::graph::AnimationGraph;

    let mut app = chain_app();
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    let clip = bevy::animation::AnimationClip::default();
    let clip_handle = app
        .world_mut()
        .resource_mut::<Assets<bevy::animation::AnimationClip>>()
        .add(clip);
    let base = graph.add_clip(clip_handle.clone(), 1.0, root);
    let upper = graph.add_clip_with_mask(clip_handle, 1 << 2, 1.0, root);
    // Bone 0 is the leg outside the upper subtree (mask group 2); bone 1 is in it.
    let mut pose = benilla_assets::PoseSource {
        bone_masks: vec![1 << 2, 0],
        ..Default::default()
    };
    pose.set_node(base, 0, 0);
    pose.set_node(upper, 1, 1 << 2);
    pose.set_node_seq(base, 0);
    let anims = benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: vec![plain_clip(base, 0), plain_clip(upper, 1)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimationPlayer::default();
    player.play(base).set_weight(8.0);
    player.animation_mut(base).unwrap().seek_to(0.1);
    player.play(upper).set_weight(1.0);
    player.animation_mut(upper).unwrap().seek_to(0.3);
    let parent = app
        .world_mut()
        .spawn((
            SceneAnimLinked(true),
            overlay_slot_track(true, vec![(0.0, 1.0), (0.2, 0.0)]),
            player,
            anims.clone(),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let child = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            ParentModel(parent),
            AttachedSlot(0),
            AnimationPlayer::default(),
        ))
        .id();
    app.update();
    // The base sequence (slot 0) shows; the overlay sequence (slot 1) hides at 0.3 s.
    assert!(
        parked(&app, child) && hidden(&app, child),
        "the record bone's overlay sequence hides the slot"
    );
    // The overlay shows at 0.1 s while the base sequence (slot 0) hides.
    app.world_mut()
        .entity_mut(parent)
        .insert(overlay_slot_track(false, vec![(0.0, 1.0), (0.2, 0.0)]));
    app.world_mut()
        .get_mut::<AnimationPlayer>(parent)
        .unwrap()
        .animation_mut(upper)
        .unwrap()
        .seek_to(0.1);
    app.update();
    assert!(
        !parked(&app, child) && !hidden(&app, child),
        "the record bone's overlay sequence at 0.1 s shows the slot"
    );
}

/// A vehicle key-bone play (`0x756f80`) is a primary sequence on its key bone's subtree, so the
/// attachment record's byte on a bone inside that subtree samples the key-bone clip, not the base.
#[test]
fn the_attachment_byte_samples_a_key_bone_plays_sequence() {
    use benilla_world::rig_anim::{KeyBoneAnim, KeyBoneAnims};

    let base = bevy::animation::graph::AnimationNodeIndex::new(0);
    // Bone 1 descends from bone 0; the key bone play sits on bone 1.
    let mut pose = benilla_assets::PoseSource {
        bone_masks: vec![0, 0],
        key_bones: vec![(0, 1)],
        ..Default::default()
    };
    pose.set_node(base, 0, 0);
    pose.set_node_seq(base, 0);
    let old = plain_clip(base, 0);
    let anims = benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: vec![old.clone(), plain_clip(base, 1)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimationPlayer::default();
    player.play(base).set_weight(8.0);
    let skeleton = benilla_assets::ModelSkeleton {
        joints: vec![
            benilla_assets::ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            },
            benilla_assets::ModelJoint {
                parent: 0,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            },
        ],
        spine_bone: Some(1),
        head_bone: None,
        wheel_bones: [None; 8],
    };
    let mut app = chain_app();
    let parent = app
        .world_mut()
        .spawn((
            SceneAnimLinked(true),
            overlay_slot_track(false, vec![(0.0, 1.0)]),
            player,
            anims,
            Transform::default(),
            GlobalTransform::default(),
            KeyBoneAnims {
                slots: vec![KeyBoneAnim {
                    key_bone: 0,
                    clip: 1,
                    elapsed: 0.0,
                    prev_elapsed: 0.0,
                    duration: 4.0,
                    looping: true,
                    finished: false,
                }],
            },
        ))
        .id();
    app.world_mut()
        .entity_mut(parent)
        .insert(benilla_world::rig_anim::RigPose::new(parent, &skeleton));
    let child = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            ParentModel(parent),
            AttachedSlot(0),
            AnimationPlayer::default(),
        ))
        .id();
    app.update();
    assert!(
        !parked(&app, child) && !hidden(&app, child),
        "the key-bone play's sequence shows the slot over the base's hide"
    );
}

/// The transition's main base node is the bone state's primary sequence (`0x82b280` reads the
/// primary sequence word at `+0x44`), so it wins over a heavier unmasked base node.
#[test]
fn the_attachment_byte_prefers_the_transitions_main_base_over_a_heavier_base() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::transition::AnimationTransitions;
    use std::time::Duration;

    let mut app = chain_app();
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    let clip = bevy::animation::AnimationClip::default();
    let clip_handle = app
        .world_mut()
        .resource_mut::<Assets<bevy::animation::AnimationClip>>()
        .add(clip);
    let main_node = graph.add_clip(clip_handle.clone(), 1.0, root);
    let heavy_node = graph.add_clip(clip_handle, 1.0, root);
    let mut pose = benilla_assets::PoseSource {
        bone_masks: vec![0, 0],
        ..Default::default()
    };
    pose.set_node(main_node, 0, 0);
    pose.set_node(heavy_node, 1, 0);
    pose.set_node_seq(main_node, 0);
    let anims = benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: vec![plain_clip(main_node, 0), plain_clip(heavy_node, 1)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimationPlayer::default();
    let mut transitions = AnimationTransitions::new();
    transitions.play(&mut player, main_node, Duration::ZERO);
    player.play(heavy_node).set_weight(8.0);
    let parent = app
        .world_mut()
        .spawn((
            SceneAnimLinked(true),
            overlay_slot_track(true, vec![(0.0, 0.0)]),
            player,
            transitions,
            anims,
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let child = spawn_child(&mut app, parent);
    app.update();
    assert!(
        !parked(&app, child) && !hidden(&app, child),
        "the main base sequence (slot 0) shows over the heavier base's slot 1"
    );
}

/// A record bone a masked node's mask skips keeps the base sequence (`0x82b280` reads the bone
/// state's primary sequence word), though the masked node covers another subtree at a higher
/// weight.
#[test]
fn the_attachment_byte_keeps_the_base_for_a_bone_a_masked_node_skips() {
    use bevy::animation::graph::AnimationGraph;

    let mut app = chain_app();
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    let clip = bevy::animation::AnimationClip::default();
    let clip_handle = app
        .world_mut()
        .resource_mut::<Assets<bevy::animation::AnimationClip>>()
        .add(clip);
    let base = graph.add_clip(clip_handle.clone(), 1.0, root);
    let upper = graph.add_clip_with_mask(clip_handle, 1 << 2, 1.0, root);
    // Record bone 0 is outside the upper subtree (mask group 2); the masked node skips it.
    let mut pose = benilla_assets::PoseSource {
        bone_masks: vec![1 << 2],
        ..Default::default()
    };
    pose.set_node(base, 0, 0);
    pose.set_node(upper, 1, 1 << 2);
    pose.set_node_seq(base, 0);
    let anims = benilla_assets::ModelAnimations {
        graph: Handle::default(),
        clips: vec![plain_clip(base, 0), plain_clip(upper, 1)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut player = AnimationPlayer::default();
    player.play(base).set_weight(1.0);
    player.play(upper).set_weight(8.0);
    let parent = app
        .world_mut()
        .spawn((
            SceneAnimLinked(true),
            slot_track_on_bone(0, true, vec![(0.0, 0.0)]),
            player,
            anims,
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let child = spawn_child(&mut app, parent);
    app.update();
    assert!(
        !parked(&app, child) && !hidden(&app, child),
        "the skipped bone keeps the base sequence (slot 0), which shows"
    );
}
