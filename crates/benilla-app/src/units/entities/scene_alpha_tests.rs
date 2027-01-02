//! A model batch's animated alpha is sampled, composed and culled in the scene render's animate
//! (`0x821a20` at `0x79ac13`), after the time advance and its key handlers (`0x81c9c0` at
//! `0x79ac08`): the batch draws or hides on the sequence and time this frame left.

use bevy::app::AnimationSystems;
use bevy::mesh::MeshTag;
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;

use benilla_assets::{AnimClip, ModelAnimations};
use benilla_formats::{AlphaAnim, AlphaSeq, ModelBlend, ScalarAnim};
use benilla_world::doodad_anim::MatAnim;
use benilla_world::model_render::{ModelKind, ModelPart};
use benilla_world::rig_anim::{advance_anim_clock, AnimClock, AnimPlayer, ArmParams};

/// The world crate's alpha lane as the game registers it, the animation clock advance, the rig
/// evaluator, the units' key handlers and the unit-lane writer, over a fixed `step_ms` clock.
fn scene_app(step_ms: u64) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<benilla_assets::materials::WowModelMaterial>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(step_ms),
        ))
        .init_resource::<AnimClock>()
        .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
        .init_resource::<benilla_world::rig_palette::RigPalettes>()
        .init_resource::<benilla_world::dev_state::DebugState>()
        .init_resource::<benilla_world::view::ProjectedTextures>()
        .init_resource::<benilla_world::view::Viewer>()
        .init_resource::<benilla_world::art_scope::ArtScopeState>()
        .init_resource::<benilla_world::art_scope::ArtCensus>()
        .init_resource::<benilla_world::straddle::WaterClips>()
        .init_resource::<crate::units::entities::PendingMissiles>()
        .add_message::<benilla_world::world_map::MapChange>()
        .add_message::<crate::units::creature_anim::AnimSoundEvent>();
    benilla_world::particles::add_particle_sim(&mut app);
    app.add_plugins(benilla_world::doodad_anim::DoodadAnimPlugin);
    benilla_world::model_fade::plugin(&mut app);
    benilla_world::model_render::plugin(&mut app);
    benilla_scene::model_visibility::plugin(&mut app);
    app.add_systems(
        PostUpdate,
        (
            advance_anim_clock,
            benilla_world::rig_anim::evaluate_rig_poses,
        )
            .chain()
            .in_set(AnimationSystems),
    );
    // The key handlers inside the advance's walk, as the game's scene sets place them.
    app.configure_sets(
        PostUpdate,
        crate::units::creature_anim::UnitKeyHandlers
            .after(advance_anim_clock)
            .before(benilla_world::rig_anim::evaluate_rig_poses),
    );
    app.add_systems(
        PostUpdate,
        (
            crate::units::ranged_flex::flex_ranged_props
                .in_set(crate::units::creature_anim::UnitKeyHandlers),
            super::apply_unit_mat_alpha
                .in_set(benilla_world::schedule::ModelAlphaSet)
                .after(benilla_world::model_render::ModelVisSet),
        ),
    );
    app
}

fn clip(anim_id: u16, seq_index: usize, duration: f32) -> AnimClip {
    AnimClip {
        anim_id,
        seq_index,
        looping: true,
        duration,
        move_speed: 0.0,
        blend_time: 0.0,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        frequency: 0,
        replay: (0, 0),
        poses_bones: true,
        outgoing_clamps: false,
    }
}

fn track(period: f32, step: bool, keys: Vec<(f32, f32)>) -> ScalarAnim {
    ScalarAnim {
        period,
        step,
        wrap: true,
        gseq: false,
        keys,
    }
}

fn part(kind: ModelKind) -> impl Bundle {
    (
        ModelPart {
            kind,
            blend: ModelBlend::Opaque,
        },
        GlobalTransform::IDENTITY,
        Visibility::Inherited,
        MeshTag(0),
        MeshMaterial3d::<benilla_assets::materials::WowModelMaterial>(Handle::default()),
    )
}

/// A gun's `$BWR` arms its BowRelease (161) blast (`0x732f28`), whose colour track shows the
/// batch: the animate samples that sequence and draws the batch on it in the frame the key fired.
#[test]
fn a_release_key_arms_the_blast_and_the_prop_batch_draws_its_alpha_that_frame() {
    use crate::units::entities::attach_id::BULLET;
    let mut app = scene_app(50);
    let wearer = app
        .world_mut()
        .spawn((
            crate::units::ranged_flex::torso_playing(110), // HoldRifle
            crate::units::entities::BoneAttach {
                points: [(BULLET, (0u16, Vec3::ZERO))].into(),
                markers: Default::default(),
            },
        ))
        .id();
    let stand = clip(0, 0, 1.0);
    let blast = clip(161, 1, 0.5);
    let mut player = AnimPlayer::default();
    player.arm_bone(
        0,
        0,
        &stand,
        ArmParams::default(),
        &AnimClock::in_walk(0, 0),
    );
    let prop = app
        .world_mut()
        .spawn((
            player,
            ModelAnimations {
                clips: vec![stand, blast],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            crate::units::ranged_flex::RangedProp { owner: wearer },
        ))
        .id();
    // Stand draws the muzzle flash batch at 0; the blast sequence authors it at 0.8 then 0.
    let flash = std::sync::Arc::new(
        AlphaAnim::new(vec![
            AlphaSeq {
                color: Some(track(1.0, true, vec![(0.0, 0.0)])),
                weight: None,
            },
            AlphaSeq {
                color: Some(track(0.5, true, vec![(0.0, 0.8), (0.25, 0.0)])),
                weight: None,
            },
        ])
        .expect("an animated batch"),
    );
    let batch = app
        .world_mut()
        .spawn((part(ModelKind::Creature), MatAnim::following(flash, prop)))
        .id();

    app.update();
    let vis = |app: &App| *app.world().entity(batch).get::<Visibility>().unwrap();
    let alpha = |app: &App| app.world().entity(batch).get::<MatAnim>().unwrap().current;
    assert_eq!(vis(&app), Visibility::Hidden, "Stand's flash is skipped");

    crate::units::entities::PendingMissiles::queue_a_shot(&mut app, wearer);
    app.world_mut()
        .write_message(crate::units::creature_anim::AnimSoundEvent {
            entity: wearer,
            ident: *b"$BWR",
            data: 0,
            anim_id: 110,
            pos: None,
            effect: None,
        });
    app.update();
    let tag = app.world().entity(batch).get::<MeshTag>().unwrap().0;
    assert_eq!(
        alpha(&app),
        0.8,
        "the blast's alpha, sampled the frame its key armed it"
    );
    assert_eq!(vis(&app), Visibility::Inherited, "A > 0 draws that frame");
    assert!(
        (benilla_world::mesh_tag::alpha_of(tag) - 0.8).abs() < 0.02,
        "the unit lane writes the blast's alpha that frame: {tag:#x}"
    );
}

/// A unit's one-bone rig playing a looping clip of `duration`, with `alpha` on its batch.
fn unit_on_clip(app: &mut App, duration: f32, alpha: &std::sync::Arc<AlphaAnim>) -> Entity {
    let mut pose = benilla_assets::PoseSource {
        bone_parents: vec![-1],
        bone_key_ids: vec![-1],
        ..Default::default()
    };
    let mut pose_clip = benilla_assets::PoseClip::default();
    pose_clip.push(benilla_assets::PoseBone {
        bone: 0,
        translation: benilla_assets::PoseTrack::new(&[
            (0.0, Vec3::ZERO),
            (duration, Vec3::splat(duration)),
        ]),
        rotation: benilla_assets::PoseTrack::default(),
        scale: benilla_assets::PoseTrack::default(),
    });
    pose.clips.push(pose_clip);
    let c = clip(0, 0, duration);
    let mut player = AnimPlayer::default();
    player.arm_bone(0, 0, &c, ArmParams::default(), &AnimClock::in_walk(0, 0));
    let unit = app
        .world_mut()
        .spawn((
            Transform::default(),
            part(ModelKind::Creature),
            player,
            ModelAnimations {
                clips: vec![c],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: std::sync::Arc::new(pose),
            },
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
    app.world_mut().entity_mut(unit).insert((
        benilla_world::rig_anim::RigPose::new(unit, &skeleton),
        MatAnim::following(alpha.clone(), unit),
    ));
    unit
}

/// The clip's seek and the bone's posed x after an update.
fn seek_and_pose(app: &App, unit: Entity) -> (f32, f32) {
    let now_ms = app.world().resource::<AnimClock>().now_ms;
    let e = app.world().entity(unit);
    let seek = e
        .get::<AnimPlayer>()
        .unwrap()
        .root()
        .expect("the clip plays")
        .current
        .sample_time_secs(now_ms);
    let x = e.get::<benilla_world::rig_anim::RigPose>().unwrap().locals[0]
        .translation
        .x;
    (seek, x)
}

/// A unit batch authored visible for half its sequence and at 0 for the other half draws and is
/// skipped (`0x821ef0`-`0x821efd`) on the frame its pose crosses each half.
#[test]
fn a_unit_batch_is_skipped_and_drawn_on_the_frame_its_pose_crosses_its_alpha_keys() {
    let mut app = scene_app(150);
    let alpha = std::sync::Arc::new(
        AlphaAnim::new(vec![AlphaSeq {
            color: Some(track(1.0, true, vec![(0.0, 0.6), (0.5, 0.0)])),
            weight: None,
        }])
        .expect("an animated batch"),
    );
    let unit = unit_on_clip(&mut app, 1.0, &alpha);
    let (mut drawn, mut skipped) = (0, 0);
    for frame in 0..14 {
        app.update();
        let (seek, x) = seek_and_pose(&app, unit);
        assert!(
            (x - seek).abs() < 1e-3,
            "frame {frame}: posed at {seek}: {x}"
        );
        let want = alpha.sample(Some(0), seek, 0.0);
        let e = app.world().entity(unit);
        let vis = *e.get::<Visibility>().unwrap();
        if want > 0.0 {
            drawn += 1;
            assert_eq!(vis, Visibility::Inherited, "frame {frame}: drawn at {seek}");
            let tag = e.get::<MeshTag>().unwrap().0;
            assert!(
                (benilla_world::mesh_tag::alpha_of(tag) - want).abs() < 0.02,
                "frame {frame}: the batch's alpha at {seek}: {tag:#x}"
            );
        } else {
            skipped += 1;
            assert_eq!(vis, Visibility::Hidden, "frame {frame}: skipped at {seek}");
        }
    }
    assert!(
        drawn > 2 && skipped > 2,
        "both halves seen: {drawn} {skipped}"
    );
}

/// A unit batch under its despawn teardown takes the ramp times its colour alpha at this frame's
/// seek (`A = fade x colourAlpha x weight`, `0x821a20`).
#[test]
fn a_fading_unit_batch_composes_the_ramp_with_this_frames_sampled_alpha() {
    let mut app = scene_app(200);
    let alpha = std::sync::Arc::new(
        AlphaAnim::new(vec![AlphaSeq {
            color: Some(track(2.0, false, vec![(0.0, 1.0), (2.0, 0.0)])),
            weight: None,
        }])
        .expect("an animated batch"),
    );
    let unit = unit_on_clip(&mut app, 2.0, &alpha);
    app.world_mut()
        .entity_mut(unit)
        .insert(benilla_world::model_fade::RenderFade {
            started: 0.0,
            duration: 2.0,
            from: 1.0,
            to: 0.0,
            curve: benilla_world::model_fade::FadeCurve::Smoothstep,
        });
    for frame in 0..6 {
        app.update();
        let now = app.world().resource::<Time>().elapsed_secs();
        let (seek, x) = seek_and_pose(&app, unit);
        assert!(
            (x - seek).abs() < 1e-3,
            "frame {frame}: posed at {seek}: {x}"
        );
        let want = benilla_world::model_fade::teardown_fade_alpha(1.0, now / 2.0)
            * alpha.sample(Some(0), seek, 0.0);
        let tag = app.world().entity(unit).get::<MeshTag>().unwrap().0;
        assert!(
            (benilla_world::mesh_tag::alpha_of(tag) - want).abs() < 0.02,
            "frame {frame}: ramp x alpha at {seek}: {} vs {want}",
            benilla_world::mesh_tag::alpha_of(tag)
        );
    }
}

/// The extraction stand-in's record of the material store's published `Added` events.
#[derive(Resource, Default)]
struct SeenAdded(Vec<bevy::asset::AssetId<benilla_assets::materials::WowModelMaterial>>);

fn note_added_materials(
    mut events: MessageReader<bevy::asset::AssetEvent<benilla_assets::materials::WowModelMaterial>>,
    mut seen: ResMut<SeenAdded>,
) {
    for event in events.read() {
        if let bevy::asset::AssetEvent::Added { id } = event {
            seen.0.push(*id);
        }
    }
}

/// A blend twin first bound by the scene animate's fade writer is realized in that animate,
/// before the store publishes its `Added`: a part whose ramp starts just under 1 draws on the
/// frame it moves onto the twin.
#[test]
fn a_twin_bound_in_the_scene_animate_is_realized_before_the_asset_publish() {
    use benilla_assets::materials::{WowModelExt, WowModelMaterial};
    use benilla_world::model_fade::{FadeCurve, FadeMaterials, RenderFade};
    use benilla_world::model_render::lazy;
    use bevy::camera::visibility::SetViewVisibility;

    // A noop device backs the parked values, which this test only realizes, never draws.
    let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    let material = || WowModelMaterial {
        base: StandardMaterial::default(),
        extension: WowModelExt {
            clutter_fade: Vec4::ZERO,
            model_flags: Vec4::ZERO,
            sun_scale: Vec4::ZERO,
            tint: Vec4::ZERO,
            sidn: Vec4::ZERO,
            anim_slots: Vec4::ZERO,
            wmo_unified: Vec4::ZERO,
            combiner: Vec4::ZERO,
            stage1: Vec4::ZERO,
            texture2: None,
            light_buf: bevy::render::render_resource::Buffer::from(device.create_buffer(
                &wgpu::BufferDescriptor {
                    label: None,
                    size: 64,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                },
            )),
        },
    };

    let mut app = scene_app(100);
    // The game's post-update order: the world update, the scene, then the asset publish.
    benilla_world::schedule::order_stages(&mut app);
    app.configure_sets(
        PostUpdate,
        benilla_world::schedule::WorldWork::Scene.before(bevy::asset::AssetEventSystems),
    );
    app.init_resource::<SeenAdded>();
    app.add_systems(Last, note_added_materials);

    let cutout: Handle<WowModelMaterial> =
        bevy::asset::uuid_handle!("c0000000-0000-4000-8000-00000000c1a9");
    let blend: Handle<WowModelMaterial> =
        bevy::asset::uuid_handle!("b1000000-0000-4000-8000-00000000c1a9");
    lazy::defer_handle(cutout.clone(), material());
    lazy::defer_handle(blend.clone(), material());
    assert!(
        !app.world()
            .resource::<Assets<WowModelMaterial>>()
            .contains(blend.id()),
        "the blend twin is parked until a binding draws"
    );
    let part = app
        .world_mut()
        .spawn((
            ModelPart {
                kind: ModelKind::Creature,
                blend: ModelBlend::Opaque,
            },
            GlobalTransform::IDENTITY,
            Visibility::Inherited,
            MeshTag(0),
            MeshMaterial3d(cutout.clone()),
            FadeMaterials {
                cutout: cutout.clone(),
                blend: blend.clone(),
                bake_blend: None,
                zfill: None,
                always_transparent: false,
                instance_alpha: 1.0,
            },
            RenderFade {
                started: -1.0,
                duration: 10.0,
                from: 1.0,
                to: 0.0,
                curve: FadeCurve::Smoothstep,
            },
        ))
        .id();
    // Visible last frame, as on screen; the minimal app runs no visibility pass this frame.
    app.world_mut()
        .get_mut::<bevy::camera::visibility::ViewVisibility>(part)
        .expect("Visibility requires ViewVisibility")
        .set_visible();

    app.update();
    assert_eq!(
        app.world()
            .entity(part)
            .get::<MeshMaterial3d<WowModelMaterial>>()
            .unwrap()
            .0,
        blend,
        "the fade writer swaps the part onto its blend twin in the scene animate"
    );
    assert!(
        app.world()
            .resource::<Assets<WowModelMaterial>>()
            .contains(blend.id()),
        "the twin is realized in the frame the animate binds it"
    );
    assert!(
        app.world().resource::<SeenAdded>().0.contains(&blend.id()),
        "the store's `Added` is published the same frame, before the draw"
    );
    // Leave no parked value behind in the process-wide table.
    let mut assets = app.world_mut().resource_mut::<Assets<WowModelMaterial>>();
    lazy::realize(&mut assets, cutout.id());
}
