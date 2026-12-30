//! Pins for #1800: an effect attached to a parent model follows the parent's scene animate list
//! membership (`0x8316bd` sets the child's parent, `0x821bf5` skips it in the list walk, and the
//! parent's `0x828a00` child walk reaches it at `0x828f5e`).

use super::*;
use bevy::asset::AssetPlugin;
use bevy::ecs::system::RunSystemOnce;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::time::TimeUpdateStrategy;

/// The minimal app running the effect spawn lane and both effect sims over a camera at the origin
/// facing WoW +X, 100 ms a frame.
fn fx_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<benilla_assets::WmoModel>();
    app.init_asset::<SkinnedMeshInverseBindposes>();
    app.init_asset::<WowModelMaterial>();
    app.init_resource::<FxTintAnims>();
    app.init_resource::<benilla_world::doodad_anim::UvAnimMaterials>();
    app.init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
    app.init_resource::<benilla_world::rig_palette::RigPalettes>();
    app.init_resource::<crate::entities::MapLinks>();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(100),
    ));
    benilla_world::particles::add_particle_sim(&mut app);
    app.add_plugins(benilla_world::ribbons::RibbonPlugin);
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
    let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
        &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
    );
    app.world_mut().spawn((
        benilla_world::view::WorldCamera,
        looking,
        GlobalTransform::from(looking),
        frustum,
        Camera::default(),
        projection,
    ));
    app
}

/// A trail that commits ten edges a second, each living half a second.
fn ribbon_def() -> benilla_formats::RibbonEmitterDef {
    let track = |v: f32| benilla_formats::RibbonTrack::constant(v);
    benilla_formats::RibbonEmitterDef {
        bone: 0,
        priority_plane: 0,
        position: [0.0; 3],
        texture: None,
        blend: benilla_formats::ParticleBlend::Add,
        blend_mode: None,
        fogged: true,
        color: benilla_formats::RibbonTrack::constant([1.0, 1.0, 1.0]),
        alpha: track(1.0),
        height_above: track(1.0),
        height_below: track(1.0),
        edges_per_second: 10.0,
        edge_lifetime: 0.5,
        gravity: 0.0,
        tile_rows: 1,
        tile_cols: 1,
        tex_slot: track(0.0),
        visible: None,
    }
}

/// One emitter and one ribbon sharing a fresh texture, for an effect model's visuals.
fn fx_visuals(app: &mut App) -> (benilla_assets::ModelEmitter, benilla_assets::ModelRibbon) {
    let texture = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let emitter = benilla_assets::ModelEmitter {
        def: benilla_world::testing::plain_particle_def(),
        texture: Some(texture.clone()),
        bone_pivot: [0.0; 3],
        billboard: None,
        recursion: None,
        geometry: None,
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
        idle_seq: 0,
    };
    let ribbon = benilla_assets::ModelRibbon {
        def: ribbon_def(),
        texture: Some(texture),
        bone_pivot: [0.0; 3],
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
    };
    (emitter, ribbon)
}

/// Attach one effect model with an emitter and a ribbon to `root` through the shared visual lane.
fn attach_fx(app: &mut App, root: Entity, host: EffectHost) {
    let (emitter, ribbon) = fx_visuals(app);
    app.world_mut()
        .run_system_once(
            move |mut commands: Commands,
                  mut mats: ResMut<Assets<WowModelMaterial>>,
                  mut tint: ResMut<FxTintAnims>,
                  mut uv: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
                  mut table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
                  ibps: Res<Assets<SkinnedMeshInverseBindposes>>,
                  mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>| {
                let mut dm = crate::entities::display::empty_shell();
                dm.parts = Some(Vec::new());
                dm.emitters = vec![emitter.clone()];
                dm.ribbons = vec![ribbon.clone()];
                let attached = attach_effect_visuals(
                    &mut commands,
                    root,
                    &dm,
                    0.0,
                    false,
                    host,
                    None,
                    &mut FxMaterials {
                        store: &mut mats,
                        tint: &mut tint,
                        uv: &mut uv,
                        table: &mut table,
                    },
                    &ibps,
                    &mut palettes,
                    None,
                );
                assert!(attached, "the effect model's parts are ready");
            },
        )
        .expect("the attach system runs");
}

fn only_component<T: Component>(app: &mut App) -> Entity {
    let mut q = app.world_mut().query_filtered::<Entity, With<T>>();
    q.single(app.world()).expect("one entity")
}

fn live(app: &App, emitter: Entity) -> usize {
    app.world()
        .get::<benilla_world::particles::ParticleEmitter>(emitter)
        .expect("the emitter")
        .live()
}

fn edges(app: &App, trail: Entity) -> usize {
    app.world()
        .get::<benilla_world::ribbons::RibbonTrail>(trail)
        .expect("the trail")
        .shape()
        .1
}

/// Spawn one effect root under `parent`, run it linked through `link`, then unlinked and linked
/// again, asserting its emitter pool and trail edges hold while unlinked and resume after.
fn assert_freezes_with_parent(app: &mut App, parent: Entity, link: Entity) {
    let root = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
        ))
        .id();
    attach_fx(
        app,
        root,
        EffectHost {
            parent: Some(parent),
            ..Default::default()
        },
    );
    let emitter = only_component::<benilla_world::particles::ParticleEmitter>(app);
    let trail = only_component::<benilla_world::ribbons::RibbonTrail>(app);
    for _ in 0..4 {
        app.update();
    }
    let held_live = live(app, emitter);
    let held_edges = edges(app, trail);
    assert!(held_live > 0, "linked, the emitter births ({held_live})");
    assert!(held_edges > 0, "linked, the trail commits ({held_edges})");
    app.world_mut()
        .get_mut::<benilla_world::scene_list::SceneAnimLinked>(link)
        .unwrap()
        .0 = false;
    for _ in 0..4 {
        app.update();
        assert_eq!(live(app, emitter), held_live, "unlinked, the pool holds");
        assert_eq!(edges(app, trail), held_edges, "unlinked, the trail holds");
    }
    app.world_mut()
        .get_mut::<benilla_world::scene_list::SceneAnimLinked>(link)
        .unwrap()
        .0 = true;
    app.update();
    assert!(
        live(app, emitter) > held_live,
        "linked again, the emitter resumes"
    );
    assert!(
        edges(app, trail) > held_edges,
        "linked again, the trail resumes"
    );
}

/// A unit's attached aura effect frees only while its unit is in the animate list; an unlinked
/// unit (past the sorted-models reach) freezes its cloud and trail (`0x8316bd`, `0x821bf5`).
#[test]
fn an_attached_units_effect_freezes_when_the_unit_unlinks() {
    let mut app = fx_app();
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    assert_freezes_with_parent(&mut app, unit, unit);
}

/// A GameObject's art-kit effect hangs on the object model (`0x713ea6`) and freezes with the
/// object's animate list membership.
#[test]
fn a_gameobjects_art_kit_effect_freezes_when_the_object_unlinks() {
    let mut app = fx_app();
    let object = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    assert_freezes_with_parent(&mut app, object, object);
}

/// An item glow hangs on the item model (`0x4ea9ab`) under the wearer: it follows the wearer's
/// animate list membership through the item root's parent chain.
#[test]
fn an_item_glow_effect_freezes_when_its_wearer_unlinks() {
    let mut app = fx_app();
    let wearer = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let item = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            benilla_world::model_fade::ParentModel(wearer),
        ))
        .id();
    assert_freezes_with_parent(&mut app, item, wearer);
}

/// A world-planted kit effect (kit column 14, attach id -1) is detached from its caster's model
/// (`0x6f8c59` -> `0x6f8c6b` -> `0x8274f0` clears `+0x48`), so an unlinked caster leaves the
/// plant's emitters and trail ticking as its own model (`0x821bf5`).
#[test]
fn a_planted_world_effect_keeps_ticking_when_its_caster_unlinks() {
    const PATH: &str = "Spells\\WorldPlant.mdx";
    let mut app = fx_app();
    let (emitter_def, ribbon_def) = fx_visuals(&mut app);
    let mut dm = crate::entities::display::empty_shell();
    dm.parts = Some(Vec::new());
    dm.emitters = vec![emitter_def];
    dm.ribbons = vec![ribbon_def];
    app.insert_resource(SpellFx {
        models: HashMap::from([(PATH.to_string(), dm)]),
    });
    app.add_systems(Update, attach_spell_fx);
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            Transform::default(),
            GlobalTransform::default(),
            FxAttached {
                instances: vec![FxInstance {
                    id: 0,
                    spell_id: 1,
                    persistent: true,
                    class: FxClass::AuraState,
                    stage: FxStage::State,
                    tag: benilla_formats::WORLD_EFFECT_TAG,
                    effect: 1,
                    path: PATH.to_string(),
                    scale: 1.0,
                    attach: None,
                    own_alpha: false,
                    kit_id: 0,
                    kit_anim: None,
                    root: None,
                    expires: None,
                    decaying: false,
                    precast: None,
                }],
            },
        ))
        .id();
    app.update();
    let plant = only_component::<WorldPlantFx>(&mut app);
    // The minimal app runs no visibility propagation; the grown tree reports the plant visible.
    app.world_mut()
        .entity_mut(plant)
        .insert(Visibility::Inherited);
    for _ in 0..4 {
        app.update();
    }
    let emitter = only_component::<benilla_world::particles::ParticleEmitter>(&mut app);
    let trail = only_component::<benilla_world::ribbons::RibbonTrail>(&mut app);
    assert_eq!(
        app.world()
            .entity(plant)
            .get::<benilla_world::model_fade::ParentModel>()
            .map(|p| p.0),
        Some(unit),
        "the plant keeps its owner chain for the fade"
    );
    let held_live = live(&app, emitter);
    let held_edges = edges(&app, trail);
    assert!(held_live > 0, "linked, the emitter births ({held_live})");
    assert!(held_edges > 0, "linked, the trail commits ({held_edges})");
    app.world_mut()
        .get_mut::<benilla_world::scene_list::SceneAnimLinked>(unit)
        .unwrap()
        .0 = false;
    for _ in 0..4 {
        app.update();
    }
    assert!(
        live(&app, emitter) > held_live,
        "the detached plant keeps emitting while its caster is unlinked"
    );
    assert!(
        edges(&app, trail) > held_edges,
        "the detached plant's trail keeps committing while its caster is unlinked"
    );
}

/// An app running the scene gate and the effect key scanner over a manual 100 ms clock.
fn key_gate_app() -> App {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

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
    app.add_systems(Update, (fire_fx_anim_events, advance_fx_anim).chain());
    app
}

/// An attached effect model's event keys fire only while its parent is in the animate list and
/// the parent's attachment record byte reads nonzero (`0x8324a0`-`0x8324be`), while its clip clock
/// keeps the scene time: hidden or unlinked, no key fires; shown or re-linked, keys resume.
#[test]
fn an_attached_effects_keys_fire_only_while_its_parent_is_linked_and_shown() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    const KEY_PATH: &str = "Spells\\KeyGate.mdx";
    let mut app = key_gate_app();
    let mut clip = AnimationClip::default();
    clip.set_duration(1.0);
    let clip_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationClip>>()
        .add(clip);
    let (graph, node) = AnimationGraph::from_clip(clip_handle);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut pose = benilla_assets::PoseSource::default();
    pose.set_node_seq(node, 0);
    let anims = benilla_assets::ModelAnimations {
        graph: graph_handle.clone(),
        clips: vec![benilla_assets::AnimClip {
            anim_id: 7,
            seq_index: 0,
            node,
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
        models: HashMap::from([(KEY_PATH.to_string(), dm)]),
    });
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            attachment_track(true),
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
            AnimationGraphHandle(graph_handle),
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
            path: KEY_PATH.to_string(),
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
    let seek = |app: &App| -> f32 {
        let player = app.world().get::<AnimationPlayer>(root).expect("player");
        let (_, anim) = player.playing_animations().next().expect("clip");
        anim.seek_time()
    };
    let parked = |app: &App| {
        app.world()
            .entity(root)
            .contains::<benilla_world::rig_anim::AnimParked>()
    };
    let hidden =
        |app: &App| app.world().entity(root).get::<Visibility>() == Some(&Visibility::Hidden);
    let keys = |app: &mut App,
                frames: usize,
                cursor: &mut bevy::ecs::message::MessageCursor<AnimSoundEvent>| {
        let mut n = 0usize;
        for _ in 0..frames {
            app.update();
            let messages = app.world().resource::<Messages<AnimSoundEvent>>();
            n += cursor
                .read(messages)
                .filter(|ev| &ev.ident == b"$SND")
                .count();
        }
        n
    };
    // Linked and shown: the control fires its key.
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    assert!(
        keys(&mut app, 10, &mut cursor) > 0,
        "linked and shown, the effect fires its key"
    );
    assert!(!parked(&app) && !hidden(&app));
    // Attachment record byte 0: no key fires, the root is parked and hidden, the clock runs.
    app.world_mut()
        .entity_mut(unit)
        .insert(attachment_track(false));
    app.update();
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut moved = false;
    let mut last = seek(&app);
    for _ in 0..10 {
        assert_eq!(keys(&mut app, 1, &mut cursor), 0, "hidden slot: no key");
        let now = seek(&app);
        moved |= now != last;
        last = now;
        assert!(parked(&app), "the hidden slot parks the effect child");
        assert!(hidden(&app), "the hidden slot stops its draw");
    }
    assert!(moved, "the hidden-slot child's clock keeps the scene time");
    // Shown again: keys resume.
    app.world_mut()
        .entity_mut(unit)
        .insert(attachment_track(true));
    app.update();
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    assert!(
        keys(&mut app, 10, &mut cursor) > 0,
        "shown again, the effect fires its key"
    );
    assert!(!parked(&app) && !hidden(&app));
    // Parent unlinked: no key fires, the root is parked and hidden, the clock runs.
    app.world_mut()
        .entity_mut(unit)
        .get_mut::<benilla_world::scene_list::SceneAnimLinked>()
        .unwrap()
        .0 = false;
    app.update();
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut moved = false;
    let mut last = seek(&app);
    for _ in 0..10 {
        assert_eq!(keys(&mut app, 1, &mut cursor), 0, "unlinked: no key");
        let now = seek(&app);
        moved |= now != last;
        last = now;
        assert!(parked(&app), "the unlinked parent parks the effect child");
        assert!(hidden(&app), "the unlinked parent stops its draw");
    }
    assert!(moved, "the unlinked child's clock keeps the scene time");
    // Re-linked: keys resume.
    app.world_mut()
        .entity_mut(unit)
        .get_mut::<benilla_world::scene_list::SceneAnimLinked>()
        .unwrap()
        .0 = true;
    app.update();
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    assert!(
        keys(&mut app, 10, &mut cursor) > 0,
        "re-linked, the effect fires its key"
    );
    assert!(!parked(&app) && !hidden(&app));
}

/// A baked attachment visibility table whose id 0 holds a constant `shown` byte.
fn attachment_track(shown: bool) -> benilla_world::scene_list::AttachmentVisibility {
    let anim = benilla_formats::KeyAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, f32::from(u8::from(shown)))],
    };
    let loops = benilla_formats::SeqLoops::new(vec![Some(anim)]).expect("a loop");
    benilla_world::scene_list::AttachmentVisibility(std::sync::Arc::new(
        benilla_formats::AttachmentVisibility::new(vec![Some(loops)]),
    ))
}

/// An attachment visibility track keying the host's slot hidden freezes the attached effects
/// until the track shows (`0x82e550` -> `0x82e5b8`, read at `0x828f50`).
#[test]
fn an_attachment_track_hiding_the_slot_freezes_the_effects_until_shown() {
    let mut app = fx_app();
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            attachment_track(false),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let root = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
        ))
        .id();
    attach_fx(
        &mut app,
        root,
        EffectHost {
            parent: Some(unit),
            slot: Some(0),
            ..Default::default()
        },
    );
    let emitter = only_component::<benilla_world::particles::ParticleEmitter>(&mut app);
    let trail = only_component::<benilla_world::ribbons::RibbonTrail>(&mut app);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(
        live(&app, emitter),
        0,
        "the hidden slot freezes the emitter"
    );
    assert_eq!(edges(&app, trail), 0, "the hidden slot freezes the trail");
    app.world_mut()
        .entity_mut(unit)
        .insert(attachment_track(true));
    for _ in 0..4 {
        app.update();
    }
    let shown_live = live(&app, emitter);
    let shown_edges = edges(&app, trail);
    assert!(shown_live > 0, "shown, the emitter ticks ({shown_live})");
    assert!(shown_edges > 0, "shown, the trail commits ({shown_edges})");
    app.world_mut()
        .entity_mut(unit)
        .insert(attachment_track(false));
    for _ in 0..4 {
        app.update();
        assert_eq!(
            live(&app, emitter),
            shown_live,
            "hidden again, the pool holds"
        );
        assert_eq!(
            edges(&app, trail),
            shown_edges,
            "hidden again, the trail holds"
        );
    }
}

/// A parked attached effect's birth completion waits for its parent's attachment pass: 12340's
/// callback walk skips the child the parent's pass skips (`0x8324b0` at `0x8324c2`) and reaches it
/// only from the animate list (`0x81c9c0` at `0x81c9f4`), so the Hold handover arms on the first
/// reached animate after the clip's end, not while hidden.
#[test]
fn a_parked_effects_hold_handover_waits_for_its_parent_to_reach_it() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;
    use bevy::animation::RepeatAnimation;

    let mut app = key_gate_app();
    let clip_handle = |app: &mut App| {
        let mut c = AnimationClip::default();
        c.set_duration(0.4);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let birth_clip = clip_handle(&mut app);
    let hold_clip = clip_handle(&mut app);
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    let birth_node = graph.add_clip(birth_clip, 1.0, root);
    let hold_node = graph.add_clip(hold_clip, 1.0, root);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let fx_clip = |anim_id: u16, node, looping: bool| benilla_assets::AnimClip {
        anim_id,
        seq_index: 0,
        node,
        looping,
        duration: 0.4,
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
        graph: graph.clone(),
        clips: vec![
            fx_clip(0, birth_node, false),
            fx_clip(super::lifecycle::ANIM_HOLD, hold_node, true),
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            attachment_track(false),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(birth_node).set_repeat(RepeatAnimation::Never);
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
            FxAnimLife::Birth(birth_node),
        ))
        .id();
    // Hidden: the birth clip reaches its end, but the callback walk never reaches this child.
    for _ in 0..12 {
        app.update();
    }
    assert!(
        matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Birth(_))
        ),
        "a parked root keeps its birth: no Hold handover while hidden"
    );
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .is_some_and(|p| p.animation(hold_node).is_none()),
        "Hold is not armed while the root is parked"
    );
    let completed = app
        .world()
        .get::<AnimationPlayer>(root)
        .and_then(|p| p.animation(birth_node))
        .is_some_and(|a| a.completions() >= 1);
    assert!(completed, "the parked birth clip ran to its end");
    // Shown: the first reached animate arms Hold, starting at that moment.
    app.world_mut()
        .entity_mut(unit)
        .insert(attachment_track(true));
    for _ in 0..2 {
        app.update();
    }
    assert!(
        matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Settled(n)) if *n == hold_node
        ),
        "reached again, the completion hands over to Hold"
    );
    let hold_at = app
        .world()
        .get::<AnimationPlayer>(root)
        .and_then(|p| p.animation(hold_node))
        .map(|a| a.seek_time())
        .expect("Hold is playing");
    assert!(
        hold_at < 0.4,
        "Hold starts at the handover, not advanced by the hidden interval: {hold_at}"
    );
}

/// A looping parked birth keeps its clock phase while hidden and hands over to `Hold` only at
/// its next loop end after the parent's attachment pass reaches it: 12340's completion test fires
/// a looping sequence only when a loop end falls in the last frame window (`0x83238a`-`0x832397`),
/// not on the return frame.
#[test]
fn a_parked_looping_birth_waits_for_a_loop_end_after_it_returns() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    let mut app = key_gate_app();
    let clip_handle = |app: &mut App| {
        let mut c = AnimationClip::default();
        c.set_duration(1.0);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let birth_clip = clip_handle(&mut app);
    let hold_clip = clip_handle(&mut app);
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    let birth_node = graph.add_clip(birth_clip, 1.0, root);
    let hold_node = graph.add_clip(hold_clip, 1.0, root);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let fx_clip = |anim_id: u16, node, looping: bool| benilla_assets::AnimClip {
        anim_id,
        seq_index: 0,
        node,
        looping,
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
    let anims = benilla_assets::ModelAnimations {
        graph: graph.clone(),
        clips: vec![
            fx_clip(0, birth_node, true),
            fx_clip(super::lifecycle::ANIM_HOLD, hold_node, true),
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            attachment_track(false),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(birth_node).repeat();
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
            FxAnimLife::Birth(birth_node),
        ))
        .id();
    // Hidden across the birth's first loop end and more: the clip wraps, the callback walk skips.
    for _ in 0..15 {
        app.update();
    }
    assert!(
        matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Birth(_))
        ),
        "a parked looping root keeps its birth"
    );
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .is_some_and(|p| p.animation(hold_node).is_none()),
        "Hold is not armed while the root is parked"
    );
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .and_then(|p| p.animation(birth_node))
            .is_some_and(|a| a.completions() >= 1),
        "the parked looping birth wrapped while hidden"
    );
    // Shown: the first reached animate has no loop end in its last frame window, so Hold waits.
    app.world_mut()
        .entity_mut(unit)
        .insert(attachment_track(true));
    for _ in 0..2 {
        app.update();
    }
    assert!(
        matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Birth(_))
        ),
        "a looping birth does not hand over on its return frame without a loop end"
    );
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .is_some_and(|p| p.animation(hold_node).is_none()),
        "Hold is not armed on the return frame"
    );
    // Its next loop end hands over, with Hold starting at that moment.
    for _ in 0..12 {
        app.update();
        if matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Settled(_))
        ) {
            break;
        }
    }
    assert!(
        matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Settled(n)) if *n == hold_node
        ),
        "the next loop end hands over to Hold"
    );
    let hold_at = app
        .world()
        .get::<AnimationPlayer>(root)
        .and_then(|p| p.animation(hold_node))
        .map(|a| a.seek_time())
        .expect("Hold is playing");
    assert!(
        hold_at < 0.5,
        "Hold starts at the handover, not advanced by the hidden interval: {hold_at}"
    );
}

/// A zero-length `State` birth never hands over to `Hold`: 12340's callback test skips a bone
/// state whose speed-scaled sequence duration rounds to zero (`0x8322f0`-`0x832343`, jump
/// `0x832343` to `0x8323e8`), so the birth stays armed even though its clock runs out.
#[test]
fn a_zero_length_state_birth_stays_on_its_birth_and_never_arms_hold() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;
    use bevy::animation::RepeatAnimation;

    let mut app = key_gate_app();
    let clip_handle = |app: &mut App, secs: f32| {
        let mut c = AnimationClip::default();
        c.set_duration(secs);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    // `build_animation_clip` floors a zero authored duration at 1 ms, so the Bevy clock still
    // runs out; the authored `AnimClip` duration is 0 ms.
    let birth_clip = clip_handle(&mut app, 1e-3);
    let hold_clip = clip_handle(&mut app, 1.0);
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    let birth_node = graph.add_clip(birth_clip, 1.0, root);
    let hold_node = graph.add_clip(hold_clip, 1.0, root);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let fx_clip = |anim_id: u16, node, looping: bool, duration: f32| benilla_assets::AnimClip {
        anim_id,
        seq_index: 0,
        node,
        looping,
        duration,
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
        graph: graph.clone(),
        clips: vec![
            fx_clip(0, birth_node, false, 0.0),
            fx_clip(super::lifecycle::ANIM_HOLD, hold_node, true, 1.0),
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            attachment_track(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(birth_node).set_repeat(RepeatAnimation::Never);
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
            FxAnimLife::Birth(birth_node),
        ))
        .id();
    for _ in 0..12 {
        app.update();
    }
    assert!(
        matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Birth(_))
        ),
        "a zero-length birth never hands over to Hold"
    );
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .is_some_and(|p| p.animation(hold_node).is_none()),
        "Hold is never armed"
    );
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .and_then(|p| p.animation(birth_node))
            .is_some_and(|a| a.completions() >= 1),
        "the birth clock ran out, so without the zero-duration skip it would have handed over"
    );
}

/// A looping birth whose authored duration rounds to zero after the inverse playback speed
/// scaling (`0x8322f0`-`0x83233e`) also never hands over: 1 ms at speed 2 is 0.5 ms, a tie that
/// rounds to even 0 ms at `0x83233b`.
#[test]
fn a_speed_scaled_zero_duration_birth_stays_on_its_birth() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    let mut app = key_gate_app();
    let clip_handle = |app: &mut App, secs: f32| {
        let mut c = AnimationClip::default();
        c.set_duration(secs);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let birth_clip = clip_handle(&mut app, 1e-3);
    let hold_clip = clip_handle(&mut app, 1.0);
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    let birth_node = graph.add_clip(birth_clip, 1.0, root);
    let hold_node = graph.add_clip(hold_clip, 1.0, root);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let fx_clip = |anim_id: u16, node, looping: bool, duration: f32| benilla_assets::AnimClip {
        anim_id,
        seq_index: 0,
        node,
        looping,
        duration,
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
        graph: graph.clone(),
        clips: vec![
            fx_clip(0, birth_node, true, 0.001),
            fx_clip(super::lifecycle::ANIM_HOLD, hold_node, true, 1.0),
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            attachment_track(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(birth_node).set_speed(2.0).repeat();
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
            FxAnimLife::Birth(birth_node),
        ))
        .id();
    for _ in 0..12 {
        app.update();
    }
    assert!(
        matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Birth(_))
        ),
        "a birth whose scaled duration rounds to 0 ms never hands over"
    );
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .and_then(|p| p.animation(hold_node))
            .is_none(),
        "Hold is never armed"
    );
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .and_then(|p| p.animation(birth_node))
            .is_some_and(|a| a.completions() >= 1),
        "the looping birth wrapped, so without the zero-duration skip it would have handed over"
    );
}

/// A birth whose speed-scaled duration lies between 0.5 and 1 ms rounds to 1 ms at `0x83233b`
/// (round to nearest, ties to even, the default control word), so `0x832341` falls through to
/// the completion at `0x8323dc` and hands over to `Hold`: 1 ms at rate 1.5 is 0.667 ms.
#[test]
fn a_speed_scaled_sub_millisecond_birth_rounds_to_one_ms_and_hands_over() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    let mut app = key_gate_app();
    let clip_handle = |app: &mut App, secs: f32| {
        let mut c = AnimationClip::default();
        c.set_duration(secs);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let birth_clip = clip_handle(&mut app, 1e-3);
    let hold_clip = clip_handle(&mut app, 1.0);
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    let birth_node = graph.add_clip(birth_clip, 1.0, root);
    let hold_node = graph.add_clip(hold_clip, 1.0, root);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let fx_clip = |anim_id: u16, node, looping: bool, duration: f32| benilla_assets::AnimClip {
        anim_id,
        seq_index: 0,
        node,
        looping,
        duration,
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
        graph: graph.clone(),
        clips: vec![
            fx_clip(0, birth_node, true, 0.001),
            fx_clip(super::lifecycle::ANIM_HOLD, hold_node, true, 1.0),
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            attachment_track(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(birth_node).set_speed(1.5).repeat();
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
            FxAnimLife::Birth(birth_node),
        ))
        .id();
    for _ in 0..12 {
        app.update();
    }
    assert!(
        matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Settled(n)) if *n == hold_node
        ),
        "a 0.667 ms birth rounds to 1 ms and hands over to Hold"
    );
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .and_then(|p| p.animation(hold_node))
            .is_some(),
        "Hold is armed"
    );
}

/// A zero-length birth fires none of its event keys: the skips around the callback test cover
/// the event pass too (`0x8323bf` is inside the `duration` guard at `0x832341`-`0x832343`).
#[test]
fn a_zero_length_birth_fires_no_event_keys() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    const PATH: &str = "Spells\\ZeroKey.mdx";
    let mut app = key_gate_app();
    let mut clip = AnimationClip::default();
    clip.set_duration(1e-3);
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
            duration: 0.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: vec![benilla_assets::ClipEvent {
                time: 0.0,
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
            attachment_track(true),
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
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut fired = 0usize;
    for _ in 0..10 {
        app.update();
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        fired += cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$SND")
            .count();
    }
    assert_eq!(fired, 0, "a zero-length birth fires no event keys");
    assert!(
        app.world()
            .get::<AnimationPlayer>(root)
            .and_then(|p| p.animation(node))
            .is_some_and(|a| a.completions() >= 1),
        "the zero-length clip wrapped, so without the skip it would have fired its key"
    );
}

/// A looping birth whose speed-scaled duration lies between 0.5 and 1 ms still runs its event
/// pass: `0x83233b` stores the product rounded to nearest, so 3 ms at rate 4 (0.75 ms) is 1 ms,
/// passes the guard at `0x832341`-`0x832343` and reaches the event walk at `0x8323bf`.
#[test]
fn a_sub_millisecond_speed_scaled_birth_still_fires_its_event_keys() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    const PATH: &str = "Spells\\QuarterKey.mdx";
    let mut app = key_gate_app();
    let mut clip = AnimationClip::default();
    clip.set_duration(3e-3);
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
            duration: 3e-3,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: vec![benilla_assets::ClipEvent {
                time: 0.0,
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
            attachment_track(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(node).set_speed(4.0).repeat();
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
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut fired = 0usize;
    for _ in 0..10 {
        app.update();
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        fired += cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$SND")
            .count();
    }
    assert!(
        fired >= 1,
        "a 0.75 ms scaled birth rounds to 1 ms and fires its key"
    );
}

/// A looping birth's completion divides the scene clock by the rounded integer-ms scaled period
/// (`0x83233b` rounds `0.1 s / 3` to 33 ms, `0x832364`-`0x832384` divides elapsed ms by it): the
/// float clip wraps at 33.333 ms, so the first loop ends a frame later without the integer period.
#[test]
fn a_looping_birth_hands_over_on_its_rounded_ms_period() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    let mut app = key_gate_app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(33),
    ));
    let clip_handle = |app: &mut App, secs: f32| {
        let mut c = AnimationClip::default();
        c.set_duration(secs);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let birth_clip = clip_handle(&mut app, 0.1);
    let hold_clip = clip_handle(&mut app, 1.0);
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    let birth_node = graph.add_clip(birth_clip, 1.0, root);
    let hold_node = graph.add_clip(hold_clip, 1.0, root);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let fx_clip = |anim_id: u16, node, looping: bool, duration: f32| benilla_assets::AnimClip {
        anim_id,
        seq_index: 0,
        node,
        looping,
        duration,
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
        graph: graph.clone(),
        clips: vec![
            fx_clip(0, birth_node, true, 0.1),
            fx_clip(super::lifecycle::ANIM_HOLD, hold_node, true, 1.0),
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            attachment_track(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(birth_node).set_speed(3.0).repeat();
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
            FxAnimLife::Birth(birth_node),
        ))
        .id();
    let mut handover_ms = None;
    for _ in 0..10 {
        app.update();
        if matches!(
            app.world().get::<FxAnimLife>(root),
            Some(FxAnimLife::Settled(_))
        ) {
            let t = app.world().resource::<Time>();
            handover_ms = Some(t.elapsed().saturating_sub(t.delta()).as_millis());
            break;
        }
    }
    assert_eq!(
        handover_ms,
        Some(33),
        "0.1 s at rate 3 loops every 33 ms: the handover lands on the first 33 ms frame"
    );
}

/// A looping effect's event walk advances its keys by the rounded integer-ms period
/// (`0x83233b`, passed to the walk at `0x8323b3`): a key at 0 fires every 33 ms for a 0.1 s clip
/// at rate 3, not every 33.333 ms as the float clip wraps.
#[test]
fn a_looping_effects_keys_follow_the_rounded_ms_period() {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    const PATH: &str = "Spells\\PeriodKey.mdx";
    let mut app = key_gate_app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(33),
    ));
    let mut clip = AnimationClip::default();
    clip.set_duration(0.1);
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
            duration: 0.1,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: vec![benilla_assets::ClipEvent {
                time: 0.0,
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
            attachment_track(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(node).set_speed(3.0).repeat();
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
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut fires = Vec::new();
    for _ in 0..8 {
        app.update();
        let n = cursor
            .read(app.world().resource::<Messages<AnimSoundEvent>>())
            .filter(|ev| &ev.ident == b"$SND")
            .count();
        if n > 0 {
            let t = app.world().resource::<Time>();
            fires.push(t.elapsed().saturating_sub(t.delta()).as_millis());
        }
    }
    assert!(fires.len() >= 2, "the 0 s key fires once a loop: {fires:?}");
    assert_eq!(fires[0], 33, "the first loop end is at 33 ms: {fires:?}");
    assert_eq!(
        fires[1] - fires[0],
        33,
        "the next loop end is 33 ms later, not 33.333: {fires:?}"
    );
}

/// A looping effect on a unit with its event keys and, when `hold`, a `Hold` clip to hand over
/// to: the birth clip of `secs` plays at `rate`, frames step `frame_ms`. Returns the app and the
/// effect root.
fn period_fx_app(
    secs: f32,
    rate: f32,
    frame_ms: u64,
    keys: &[(f32, [u8; 4])],
    hold: bool,
) -> (App, Entity) {
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    const PATH: &str = "Spells\\PeriodWalk.mdx";
    let mut app = key_gate_app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(frame_ms),
    ));
    let clip_handle = |app: &mut App, secs: f32| {
        let mut c = AnimationClip::default();
        c.set_duration(secs);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let birth_clip = clip_handle(&mut app, secs);
    let hold_clip = clip_handle(&mut app, 1.0);
    let mut graph = AnimationGraph::new();
    let graph_root = graph.root;
    let birth_node = graph.add_clip(birth_clip, 1.0, graph_root);
    let hold_node = graph.add_clip(hold_clip, 1.0, graph_root);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let fx_clip = |anim_id: u16, node, duration: f32, events: Vec<benilla_assets::ClipEvent>| {
        benilla_assets::AnimClip {
            anim_id,
            seq_index: 0,
            node,
            looping: true,
            duration,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: events.into(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0,
            replay: (0, 0),
            poses_bones: false,
        }
    };
    let events = keys
        .iter()
        .map(|&(time, name)| key_at(time, name))
        .collect();
    let mut clips = vec![fx_clip(0, birth_node, secs, events)];
    if hold {
        clips.push(fx_clip(
            super::lifecycle::ANIM_HOLD,
            hold_node,
            1.0,
            Vec::new(),
        ));
    }
    let mut pose = benilla_assets::PoseSource::default();
    pose.set_node_seq(birth_node, 0);
    let anims = benilla_assets::ModelAnimations {
        graph: graph.clone(),
        clips,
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
            attachment_track(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let mut player = AnimationPlayer::default();
    player.play(birth_node).set_speed(rate).repeat();
    let mut root = app.world_mut().spawn((
        Transform::default(),
        GlobalTransform::default(),
        Visibility::default(),
        benilla_world::model_fade::ParentModel(unit),
        benilla_world::scene_list::AttachedSlot(0),
        player,
        AnimationGraphHandle(graph),
        anims,
    ));
    if hold {
        root.insert(FxAnimLife::Birth(birth_node));
    }
    let root = root.id();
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
    (app, root)
}

/// The scene ms of each frame in `frames` that fired each of the keys `names`, and of the first frame the
/// root's birth handed over (`None` if it never did).
fn period_fires(
    app: &mut App,
    root: Entity,
    frames: usize,
    names: &[[u8; 4]],
) -> (Vec<Vec<u128>>, Option<u128>) {
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut fires = vec![Vec::new(); names.len()];
    let mut handover = None;
    for _ in 0..frames {
        app.update();
        let t = app.world().resource::<Time>();
        let ms = t.elapsed().saturating_sub(t.delta()).as_millis();
        for ev in cursor.read(app.world().resource::<Messages<AnimSoundEvent>>()) {
            if let Some(i) = names.iter().position(|name| *name == ev.data.to_le_bytes()) {
                fires[i].push(ms);
            }
        }
        if handover.is_none()
            && matches!(
                app.world().get::<FxAnimLife>(root),
                Some(FxAnimLife::Settled(_))
            )
        {
            handover = Some(ms);
        }
    }
    (fires, handover)
}

/// A looping effect's key sits at `trunc(track ms × inverse rate)` past each loop start
/// (`0x8310b5`-`0x8310cd` multiply by the inverse rate under a truncating control word): a 20 ms
/// key at rate 3 fires 6 ms (not 6.667 rounded to 7) after the clip's 0 ms key, every 33 ms.
#[test]
fn a_looping_effects_scaled_key_truncates_to_whole_ms_past_each_loop_start() {
    let (mut app, root) = period_fx_app(0.1, 3.0, 1, &[(0.0, *b"$K00"), (0.02, *b"$K20")], false);
    let (fires, _) = period_fires(&mut app, root, 140, &[*b"$K00", *b"$K20"]);
    let (k00, k20) = (&fires[0], &fires[1]);
    assert!(k00.len() >= 3 && k20.len() >= 3, "{k00:?} {k20:?}");
    for w in k20.windows(2) {
        assert_eq!(
            w[1] - w[0],
            33,
            "the scaled key repeats on the 33 ms period: {k20:?}"
        );
    }
    // Loop starts are where the 0 ms key fires, a 33 ms period apart.
    for &t in k20 {
        assert_eq!(
            (t + 33 - 6 - k00[0] % 33) % 33,
            0,
            "the 20 ms key fires 6 ms past a loop start: k00 {k00:?} k20 {k20:?}"
        );
    }
}

/// A looping birth's loop end comes from the rounded integer-ms period (`0x83233b` rounds the
/// 0.1 s birth at rate 3 to 33 ms, `0x832364`-`0x832384` place the end on it): on 3 ms frames it
/// hands over in the frame ending at 33 ms, not the one past the float clip's 33.333 ms wrap.
#[test]
fn a_looping_birth_ends_its_loop_on_the_rounded_period_not_the_float_wrap() {
    let (mut app, root) = period_fx_app(0.1, 3.0, 3, &[], true);
    let (_, handover) = period_fires(&mut app, root, 30, &[]);
    assert_eq!(
        handover,
        Some(33),
        "the 33 ms loop end lands in the (30, 33] ms frame"
    );
}

/// A looping birth's loop end is one ms before its next loop start (`0x832384` subtracts 1 from
/// the loop boundary): a 100 ms birth at rate 1 hands over at 99 ms on 1 ms frames, not at 100.
#[test]
fn a_looping_birth_hands_over_one_ms_before_its_next_loop_start() {
    let (mut app, root) = period_fx_app(0.1, 1.0, 1, &[(0.05, *b"$KEY")], true);
    let (fires, handover) = period_fires(&mut app, root, 150, &[*b"$KEY"]);
    assert_eq!(handover, Some(99), "the first loop ends at 99 ms");
    assert_eq!(
        fires[0].first().copied(),
        Some(50),
        "the 50 ms key fires first"
    );
}

/// Every loop end drops the keys queued before it and re-walks from the end: `0x82e790`
/// (called at `0x8323dc`) clears the queue and moves the top to the end (`0x82e7c8`-`0x82e7e8`),
/// so a 30 ms loop keyed at 5 ms and 15 ms fires only the 5 ms key after each end on one 100 ms frame.
#[test]
fn a_loop_end_drops_the_keys_queued_before_it() {
    let (mut app, _root) = period_fx_app(
        0.03,
        1.0,
        100,
        &[(0.005, *b"$EA5"), (0.015, *b"$EB5")],
        false,
    );
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut fired = Vec::new();
    for _ in 0..3 {
        app.update();
        for ev in cursor.read(app.world().resource::<Messages<AnimSoundEvent>>()) {
            if ev.data.to_le_bytes() == *b"$EA5" {
                fired.push(b'A');
            } else if ev.data.to_le_bytes() == *b"$EB5" {
                fired.push(b'B');
            }
        }
    }
    assert_eq!(
        fired,
        b"AAA".to_vec(),
        "each loop end drops the queued keys and only the 5 ms key fires after it"
    );
}

/// An app running the effect key walk and lifecycle over a manual `frame_ms` clock, with one
/// effect root armed by `arm_effect_rig` from `clips` and attached to a linked unit at slot 0.
/// Each clip is `(anim_id, duration, looping, events)`.
fn armed_walk_app(
    frame_ms: u64,
    clips: &[(u16, f32, bool, Vec<benilla_assets::ClipEvent>)],
    preferred: Option<u16>,
    stage: Option<FxStage>,
) -> (App, Entity, Entity) {
    use benilla_assets::{AnimClip, ModelAnimations, ModelJoint, ModelSkeleton, PoseSource};
    use bevy::animation::graph::AnimationGraph;
    use bevy::animation::AnimationClip;

    const PATH: &str = "Spells\\WalkEffect.mdx";
    let mut app = key_gate_app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_millis(frame_ms),
    ));
    let handles: Vec<_> = clips
        .iter()
        .map(|(_, duration, _, _)| {
            let mut clip = AnimationClip::default();
            clip.set_duration(*duration);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(clip)
        })
        .collect();
    let mut graph = AnimationGraph::new();
    let graph_root = graph.root;
    let nodes: Vec<_> = handles
        .into_iter()
        .map(|h| graph.add_clip(h, 1.0, graph_root))
        .collect();
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut pose = PoseSource::default();
    for (i, &node) in nodes.iter().enumerate() {
        pose.set_node_seq(node, i);
    }
    let anim_clips: Vec<AnimClip> = clips
        .iter()
        .enumerate()
        .map(|(i, (anim_id, duration, looping, events))| AnimClip {
            anim_id: *anim_id,
            seq_index: i,
            node: nodes[i],
            looping: *looping,
            duration: *duration,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: events.clone().into(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0,
            replay: (0, 0),
            poses_bones: false,
        })
        .collect();
    let anims = ModelAnimations {
        graph: graph.clone(),
        clips: anim_clips,
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let mut fxdm = crate::entities::display::empty_shell();
    fxdm.parts = Some(Vec::new());
    fxdm.animations = Some(anims.clone());
    app.insert_resource(SpellFx {
        models: HashMap::from([(PATH.to_string(), fxdm)]),
    });
    let mut dm = crate::entities::display::empty_shell();
    dm.skeleton = ModelSkeleton {
        joints: vec![ModelJoint {
            parent: -1,
            local_translation: Vec3::ZERO,
            billboard: None,
            parent_arm: None,
        }],
        head_bone: None,
        spine_bone: None,
        wheel_bones: [None; 8],
    };
    dm.animations = Some(anims);
    let unit = app
        .world_mut()
        .spawn((
            benilla_world::scene_list::SceneAnimLinked(true),
            attachment_track(true),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let root = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            benilla_world::model_fade::ParentModel(unit),
            benilla_world::scene_list::AttachedSlot(0),
        ))
        .id();
    {
        let mut commands = app.world_mut().commands();
        let (_pose, armed) = arm_effect_rig(&mut commands, root, &dm, preferred, stage);
        assert!(armed, "a preferred clip is armed");
    }
    app.world_mut().flush();
    app.world_mut().entity_mut(unit).insert(FxAttached {
        instances: vec![FxInstance {
            id: 0,
            spell_id: 1,
            persistent: true,
            class: FxClass::AuraState,
            stage: stage.unwrap_or(FxStage::State),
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
    (app, root, unit)
}

/// A sound key, one of the two an effect's event callback handles (`0x6f7b37`), `name` its data.
fn key_at(time: f32, name: [u8; 4]) -> benilla_assets::ClipEvent {
    benilla_assets::ClipEvent {
        time,
        ident: *b"$SND",
        data: u32::from_le_bytes(name),
        bone: 0,
        offset: Vec3::ZERO,
        point: Vec3::ZERO,
    }
}

/// The scaled key time multiplies the integer key by the inverse rate at x87's 53-bit precision
/// and truncates (`0x8310b5`-`0x8310cd`), not as an f32 product: a 6 ms key at rate 1.2 is
/// 4.9999999 ms and truncates to 4, not the 5 an f32 product rounds to.
#[test]
fn a_scaled_key_truncates_the_x87_product_not_a_rounded_f32() {
    let (mut app, root) = period_fx_app(1.0, 1.2, 1, &[(0.006, *b"$K06")], false);
    let (fires, _) = period_fires(&mut app, root, 12, &[*b"$K06"]);
    assert_eq!(
        fires[0],
        vec![4],
        "the 6 ms key fires at 4 ms: {:?}",
        fires[0]
    );
}

/// A Relive-stage clamped sequence re-arms the completed id with a new start on each completion
/// (`0x7435a0` calls `0x832ab0`, which sets the sequence up at `0x826b00`): the key fires on every
/// pass, its anchor moving to the completion frame rather than staying at the spawn.
#[test]
fn a_relive_clamping_sequence_moves_its_anchor_and_fires_its_key_each_pass() {
    let (mut app, root, _unit) = armed_walk_app(
        50,
        &[(0, 0.1, false, vec![key_at(0.05, *b"$RPR")])],
        None,
        Some(FxStage::Relive),
    );
    let (fires, _) = period_fires(&mut app, root, 7, &[*b"$RPR"]);
    assert_eq!(
        fires[0],
        vec![50, 150, 250],
        "the 50 ms key fires every 100 ms pass: {:?}",
        fires[0]
    );
}

/// In a looping birth's completion frame (`0x83238a`-`0x83239e`) the completion reset (`0x82e790`)
/// drops the keys the event walk queued before the end and re-walks from the end time on the
/// handover state: a 30 ms birth keyed at 20 and 50 ms hands over to a 1 s Hold keyed at 0 and
/// 20 ms when the 100 ms frame covers the loop end (window 0..100], so only Hold's 0 ms key fires
/// in that frame, and its 20 ms key the next.
#[test]
fn a_completion_reset_drops_the_queued_keys_and_walks_the_handover_state() {
    let (mut app, root, _unit) = armed_walk_app(
        100,
        &[
            (
                0,
                0.03,
                true,
                vec![key_at(0.02, *b"$BEF"), key_at(0.05, *b"$AFT")],
            ),
            (
                super::lifecycle::ANIM_HOLD,
                1.0,
                true,
                vec![key_at(0.0, *b"$HL0"), key_at(0.02, *b"$HL2")],
            ),
        ],
        None,
        Some(FxStage::State),
    );
    let (fires, _) = period_fires(&mut app, root, 4, &[*b"$BEF", *b"$AFT", *b"$HL0", *b"$HL2"]);
    assert!(
        fires[0].is_empty() && fires[1].is_empty(),
        "the birth's queued keys are dropped in the completion frame: {:?}",
        &fires[..2]
    );
    assert_eq!(
        fires[2],
        vec![100],
        "the handover state's 0 ms key fires in the re-walk from the end: {:?}",
        fires[2]
    );
    assert_eq!(
        fires[3],
        vec![200],
        "the handover state's 20 ms key fires on the next frame: {:?}",
        fires[3]
    );
}

/// An effect armed on a preferred sequence other than the first walks the sequence its bone state
/// is playing (`0x8322f3` reads the sequence word at state `+0x48`, pushed at `0x8323b8`), so the
/// InFlight clip's key fires and the unplayed first clip's key never does.
#[test]
fn an_effect_armed_on_a_later_sequence_walks_that_clip() {
    let (mut app, root, _unit) = armed_walk_app(
        50,
        &[
            (1, 1.0, true, vec![key_at(0.05, *b"$BAD")]),
            (7, 1.0, true, vec![key_at(0.05, *b"$PRF")]),
        ],
        Some(7),
        None,
    );
    let (fires, _) = period_fires(&mut app, root, 5, &[*b"$BAD", *b"$PRF"]);
    assert!(fires[0].is_empty(), "the unplayed clip's key never fires");
    assert_eq!(
        fires[1],
        vec![50],
        "the playing clip's key fires: {:?}",
        fires[1]
    );
}

/// A no-Hold looping State birth keyed at 97 ms in a 100 ms loop on 16 ms frames: the loop end
/// lands in every frame window with the key before it, and the completion reset (`0x82e790`
/// clears the queued keys at `0x82e7c8`-`0x82e7e8`, called from `0x8323c4`-`0x8323dc` without
/// looking at the callback pointer) drops the key in every pass, not only the first.
#[test]
fn a_no_hold_looping_birth_drops_keys_before_every_loop_end() {
    let (mut app, root, _unit) = armed_walk_app(
        16,
        &[(0, 0.1, true, vec![key_at(0.097, *b"$DRP")])],
        None,
        Some(FxStage::State),
    );
    let (fires, _) = period_fires(&mut app, root, 30, &[*b"$DRP"]);
    assert!(
        fires[0].is_empty(),
        "every pass drops the key before its loop end: {:?}",
        fires[0]
    );
}

/// A looping effect with no lifecycle stage (`0x832053`-`0x832058` only skips the callback, not
/// the `0x82e790` reset) keyed at 97 ms in a 100 ms loop on 16 ms frames: every pass drops the
/// key before its loop end, like the no-Hold birth.
#[test]
fn a_stageless_looping_effect_drops_keys_before_every_loop_end() {
    let (mut app, _root) = period_fx_app(0.1, 1.0, 16, &[(0.097, *b"$NST")], false);
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut fired = Vec::new();
    for _ in 0..30 {
        app.update();
        fired.extend(
            cursor
                .read(app.world().resource::<Messages<AnimSoundEvent>>())
                .filter(|ev| ev.data.to_le_bytes() == *b"$NST")
                .map(|_| 1),
        );
    }
    assert!(
        fired.is_empty(),
        "every pass drops the key before its loop end: {} fired",
        fired.len()
    );
}

/// A 30 ms looping State birth with no Hold keyed at 20 and 25 ms on one 100 ms frame: the
/// re-walk from the first loop end re-runs the completion at each later loop end with the walk
/// start at the last key time (`0x83241f`-`0x832424`, `0x832364`-`0x832384`), so 12340 delivers
/// only the 20 ms key at 50 and 80 ms; the 25 ms key at 55 and 85 ms is cleared at 59 and 89.
#[test]
fn a_looping_effects_later_loop_ends_in_the_same_frame_drop_keys() {
    let (mut app, _root, _unit) = armed_walk_app(
        100,
        &[(
            0,
            0.03,
            true,
            vec![key_at(0.02, *b"$K20"), key_at(0.025, *b"$K25")],
        )],
        None,
        Some(FxStage::State),
    );
    let mut cursor = app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    let mut fired = Vec::new();
    for _ in 0..3 {
        app.update();
        for ev in cursor.read(app.world().resource::<Messages<AnimSoundEvent>>()) {
            if ev.data.to_le_bytes() == *b"$K20" {
                fired.push(*b"$K20");
            } else if ev.data.to_le_bytes() == *b"$K25" {
                fired.push(*b"$K25");
            }
        }
    }
    assert_eq!(
        fired,
        vec![*b"$K20", *b"$K20"],
        "only the 20 ms key fires, at 50 and 80 ms: {:?}",
        fired
    );
}

/// A 1 ms State birth hands over to a 1 s looping Hold keyed at 0 ms on 16 ms frames: `0x7449c0`
/// installs `0x744920` as Hold's completion callback (`0x744a24`-`0x744a2c`), which re-arms the
/// completed id at time 0, speed 1, scene now (`0x74499d`-`0x7449b3`, `0x826b00`); each pass is
/// anchored on its completion frame, 16, 1024 and 2032 ms, not every 1000 ms from the handover.
#[test]
fn a_hold_sequence_rearms_at_each_loop_end_like_relive() {
    let (mut app, root, _unit) = armed_walk_app(
        16,
        &[
            (0, 0.001, false, Vec::new()),
            (
                super::lifecycle::ANIM_HOLD,
                1.0,
                true,
                vec![key_at(0.0, *b"$HLD")],
            ),
        ],
        None,
        Some(FxStage::State),
    );
    let (fires, _) = period_fires(&mut app, root, 135, &[*b"$HLD"]);
    assert_eq!(
        fires[0],
        vec![16, 1024, 2032],
        "Hold re-arms on each completion frame: {:?}",
        fires[0]
    );
}

/// A 1 s clamped State birth at rate 0.1 on 9999 ms frames: `0x826b00` keeps the inverse speed
/// in the x87 register (`0x826ba2`-`0x826ba4`) and truncates the product (`0x826bed`-`0x826c1a`),
/// so 1/0.1f = 9.99999985 gives a 9999 ms end and the handover lands on the 9999 ms frame, not
/// the 10000 ms an f32 reciprocal produces (the next frame, 19998 ms).
#[test]
fn a_clamped_sequence_ends_on_the_x87_inverse_rate_not_a_rounded_f32() {
    let (mut app, root, _unit) = armed_walk_app(
        9999,
        &[
            (0, 1.0, false, Vec::new()),
            (super::lifecycle::ANIM_HOLD, 1.0, true, Vec::new()),
        ],
        None,
        Some(FxStage::State),
    );
    app.world_mut()
        .resource_mut::<bevy::time::Time<bevy::time::Virtual>>()
        .set_max_delta(std::time::Duration::from_secs(20));
    let node = app
        .world()
        .get::<benilla_assets::ModelAnimations>(root)
        .expect("anims")
        .clips[0]
        .node;
    app.world_mut()
        .get_mut::<AnimationPlayer>(root)
        .expect("player")
        .animation_mut(node)
        .expect("armed")
        .set_speed(0.1);
    let (_, handover) = period_fires(&mut app, root, 4, &[]);
    assert_eq!(handover, Some(9999), "the 0.1-rate clamped end is 9999 ms");
}

/// A 0.5 s clamped Relive sequence with replay range (2, 2) on 50 ms frames: `0x826b1e`-
/// `0x826b56` repeats the sequence twice and `0x826bed`-`0x826c1a` multiplies the inverse rate by
/// repeats times duration, so each pass ends at 1000 ms, not 500: the key at 100 ms fires at 100
/// and 1100 ms, not also at 600 ms.
#[test]
fn a_clamped_replayed_sequence_ends_at_the_repeated_duration() {
    let (mut app, root, _unit) = armed_walk_app(
        50,
        &[(0, 0.5, false, vec![key_at(0.1, *b"$RPL")])],
        None,
        Some(FxStage::Relive),
    );
    app.world_mut()
        .get_mut::<benilla_assets::ModelAnimations>(root)
        .expect("anims")
        .clips[0]
        .replay = (2, 2);
    app.world_mut()
        .resource_mut::<SpellFx>()
        .models
        .get_mut("Spells\\WalkEffect.mdx")
        .expect("model")
        .animations
        .as_mut()
        .expect("anims")
        .clips[0]
        .replay = (2, 2);
    let (fires, _) = period_fires(&mut app, root, 30, &[*b"$RPL"]);
    assert_eq!(
        fires[0],
        vec![100, 1100],
        "the replayed clamped sequence ends every 1000 ms: {:?}",
        fires[0]
    );
}

/// An ended effect's trail goes with its model, on a unit as at a point: the end takes the model out
/// of the mesh pass (`0x6f8905`, `0x6f890e`, read at `0x828eda`). A missile's runs out in place
/// (`0x7038bc` -> `0x8241d0`). The particles drain by their own rule.
#[test]
fn an_ended_effects_trail_goes_and_a_missiles_runs_out() {
    for (attached, missile) in [(true, false), (false, false), (false, true)] {
        let mut app = fx_app();
        let place = (
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
        );
        let unit = app.world_mut().spawn(place).id();
        let root = app.world_mut().spawn(place).id();
        let host = EffectHost {
            parent: attached.then_some(unit),
            missile,
            ..Default::default()
        };
        attach_fx(&mut app, root, host);
        let trail = only_component::<benilla_world::ribbons::RibbonTrail>(&mut app);
        for _ in 0..4 {
            app.update();
        }
        assert!(edges(&app, trail) > 0, "the trail commits");
        app.world_mut().entity_mut(root).despawn();
        app.update();
        let left = app.world().get_entity(trail).is_ok();
        assert_eq!(left, missile, "attached {attached}, missile {missile}");
        for _ in 0..7 {
            app.update();
        }
        assert!(app.world().get_entity(trail).is_err(), "it has run out");
    }
}
