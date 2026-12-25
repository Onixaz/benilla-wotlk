//! A placement's lamp through its sleep and its wake, over the real spawner: 12340 lights by a
//! model only in the frames its culls list it (`0x821bfd`, `0x828b9c`, `0x81e548`).

use super::super::Placement;
use super::*;
use crate::doodad_anim::DoodadAnimHost;
use crate::lighting::{mark_drawn_lights, LightDrawn, LightOwner};
use crate::view::WorldCamera;
use benilla_assets::{ModelLight, ModelRibbon, ModelSkeleton};
use benilla_formats::{M2Light, RibbonTrack};

/// Inside the 100 yd fade distance of the 2 yd [`campfire`], and past where it sleeps (112 yd).
const NEAR: f32 = 20.0;
const FAR: f32 = 200.0;

/// Where a placement's model stands: on the map, or in a building.
#[derive(Clone, Copy, Debug)]
enum Lane {
    Map,
    Prop,
}

/// A 2 yd model with a point light and no batch. `trail` gives it an entity phase beside the light.
fn campfire(trail: bool) -> M2Model {
    let track = RibbonTrack::constant;
    let ribbon = ModelRibbon {
        def: benilla_formats::RibbonEmitterDef {
            bone: 0,
            priority_plane: 0,
            position: [0.0; 3],
            texture: None,
            blend: benilla_formats::ParticleBlend::Add,
            blend_mode: None,
            color: RibbonTrack::constant([1.0; 3]),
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
        },
        texture: None,
        bone_pivot: [0.0; 3],
        owner_reach: 0.0,
        water_bound: (Vec3::ZERO, 0.0),
    };
    let light = ModelLight {
        def: M2Light {
            light_type: 1,
            bone: -1,
            position: [0.0; 3],
            ambient_color: [0.0; 3],
            ambient_intensity: 0.0,
            diffuse_color: [1.0, 0.5, 0.2],
            diffuse_intensity: 1.0,
            attenuation_start: 0.0,
            attenuation_end: 0.0,
            bone_z: [0.0, 0.0, 1.0],
            visibility_off: false,
        },
        bone_pivot: [0.0; 3],
        anim: None,
    };
    M2Model {
        submeshes: Vec::new(),
        bounds: Some(M2Bounds {
            sphere_radius: 1.0,
            bbox_min: [-1.0; 3],
            bbox_max: [1.0; 3],
            collision_box_min: [0.0; 3],
            collision_box_max: [0.0; 3],
            vert_max_from_origin: 1.0,
            pivot_z: None,
            stand_box_z: 2.0,
            swim_pivot_drop: 0.0,
            stand_state_pivot_drops: [0.0; 9],
            mount_pivot_drop: 0.0,
            seat_z: None,
            fly_seat_drop: 0.0,
        }),
        collision: None,
        hull: Default::default(),
        emitters: Vec::new(),
        ribbons: if trail { vec![ribbon] } else { Vec::new() },
        lights: vec![light],
        skeleton: ModelSkeleton {
            joints: Vec::new(),
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        },
        inverse_bindposes: Handle::default(),
        animations: None,
        first_seq_span: None,
        idle_seq_bounds: None,
        sequences: Vec::new(),
        attachments: Vec::new(),
        attachment_visibility: Default::default(),
        markers: Vec::new(),
        portrait_camera: None,
        portrait_camera_rejected: false,
        camera0: None,
        pane_camera: None,
        cameras: Vec::new(),
        string_anchors: None,
        cch_marker: None,
        global_flags: 0,
    }
}

/// The spawner and the lights' scene pass over one `model` at the origin, the camera `eye` yards
/// off.
fn app(model: M2Model, lane: Lane, eye: f32) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
    app.init_asset::<M2Model>()
        .init_asset::<WmoModel>()
        .init_asset::<AdtTile>()
        .insert_resource(Assets::<WowModelMaterial>::default())
        .insert_resource(Assets::<Mesh>::default())
        .init_resource::<Placements>()
        .init_resource::<TerrainStreamer>()
        .init_resource::<crate::doodad_anim::UvAnimMaterials>()
        .init_resource::<crate::doodad_anim::TintAnimMaterials>()
        .init_resource::<crate::mat_anim_table::MatAnimTable>()
        .init_resource::<PropProbes>()
        .init_resource::<crate::terrain_stream::StreamActivity>()
        .init_resource::<crate::terrain_stream::ViewFocus>()
        .init_resource::<ModelForms>()
        .init_resource::<HullWelds>()
        .init_resource::<StaticMerge>();
    // A device that draws nothing backs the shared light, which the spawner only binds.
    let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    app.insert_resource(crate::lighting::new_shared_light_buffer(
        &bevy::render::renderer::RenderDevice::from(device),
    ));
    let handle = app.world_mut().resource_mut::<Assets<M2Model>>().add(model);
    // The furnisher's part: the model has no batch, so its forms are built empty.
    let mut meshes = Assets::<Mesh>::default();
    app.world_mut()
        .resource_mut::<ModelForms>()
        .ensure_now_static(&handle, &[], &mut meshes);
    let (model, doodads) = match lane {
        Lane::Map => (ModelHandle::M2(handle), Vec::new()),
        Lane::Prop => (
            ModelHandle::Wmo(Handle::default()),
            vec![WmoDoodadInst {
                handle,
                transform: Transform::IDENTITY,
                groups: Arc::from([]),
                modr: Arc::from([]),
                light: PropLight::Exterior,
                spawned: false,
                sleeper: None,
            }],
        ),
    };
    let mut placements = app.world_mut().resource_mut::<Placements>();
    placements.pending_spawns = 1;
    placements.by_id.insert(
        1,
        Placement {
            model,
            transform: Transform::IDENTITY,
            entities: Vec::new(),
            // The building itself stands; its prop is what spawns.
            spawned: matches!(lane, Lane::Prop),
            doodad_set: 0,
            name_set: 0,
            mddf_flags: 0,
            placement_order: 0,
            doodads,
            portal_instance: None,
            refs: 1,
            owner: (0, 0),
            sleeper: None,
            probe_slots: Vec::new(),
        },
    );
    app.world_mut().spawn((WorldCamera, at(eye)));
    app.add_systems(Update, (spawn_loaded_placements, mark_drawn_lights).chain());
    app.update();
    app
}

fn at(eye: f32) -> GlobalTransform {
    GlobalTransform::from_translation(Vec3::X * eye)
}

/// Move the camera `eye` yards off and run a frame.
fn go(app: &mut App, eye: f32) {
    let mut cameras = app
        .world_mut()
        .query_filtered::<&mut GlobalTransform, With<WorldCamera>>();
    *cameras.single_mut(app.world_mut()).unwrap() = at(eye);
    app.update();
}

/// The model's live root, `None` while it sleeps.
fn root(app: &mut App) -> Option<Entity> {
    let mut roots = app
        .world_mut()
        .query_filtered::<Entity, With<DoodadAnimHost>>();
    roots.single(app.world()).ok()
}

/// The culls' verdict on the live root, as `leave_doodad` writes it, and a frame.
fn link(app: &mut App, linked: bool) {
    let root = root(app).expect("an awake model has a root");
    app.world_mut()
        .get_mut::<DoodadAnimHost>(root)
        .unwrap()
        .linked = linked;
    app.update();
}

/// Whether the one lamp is in the scene.
fn lit(app: &mut App) -> bool {
    let mut lamps = app
        .world_mut()
        .query_filtered::<&LightDrawn, With<LightOwner>>();
    lamps.single(app.world()).expect("one lamp").0
}

/// Slept and woken, a lamp follows its model's new root: out while the culls leave the model out,
/// and lit again once they list it.
#[test]
fn a_woken_lamp_follows_its_new_root() {
    for lane in [Lane::Map, Lane::Prop] {
        for trail in [true, false] {
            let app = &mut app(campfire(trail), lane, NEAR);
            let first = root(app).expect("spawned awake");
            link(app, true);
            assert!(lit(app), "{lane:?} {trail}: listed");
            go(app, FAR);
            assert_eq!(root(app), None, "{lane:?} {trail}: asleep");
            assert!(!lit(app), "{lane:?} {trail}: past its fade distance");
            go(app, NEAR);
            assert_ne!(root(app).expect("awake"), first);
            assert!(!lit(app), "{lane:?} {trail}: woken, and not listed yet");
            link(app, true);
            assert!(lit(app), "{lane:?} {trail}: listed again");
            link(app, false);
            assert!(!lit(app), "{lane:?} {trail}: left out by the culls");
        }
    }
}

/// Spawned past its fade distance, a lamp is out until its model wakes and the culls list it, also
/// where the light is all the model has.
#[test]
fn a_lamp_spawned_asleep_waits_for_its_model() {
    for lane in [Lane::Map, Lane::Prop] {
        for trail in [true, false] {
            let app = &mut app(campfire(trail), lane, FAR);
            assert_eq!(root(app), None, "{lane:?} {trail}: spawned asleep");
            assert!(!lit(app), "{lane:?} {trail}: past its fade distance");
            go(app, NEAR);
            assert!(!lit(app), "{lane:?} {trail}: woken, and not listed yet");
            link(app, true);
            assert!(lit(app), "{lane:?} {trail}: listed");
        }
    }
}

/// A listed lamp stays lit while the camera moves short of where its model sleeps, and one whose
/// model has no fade distance stays lit from anywhere.
#[test]
fn a_listed_lamp_that_never_slept_stays_lit() {
    for lane in [Lane::Map, Lane::Prop] {
        let app = &mut app(campfire(true), lane, NEAR);
        link(app, true);
        for eye in [90.0, 108.0, 111.0, 90.0, NEAR] {
            go(app, eye);
            assert!(lit(app), "{lane:?}: {eye} yd");
        }
    }
    let mut unbounded = campfire(true);
    unbounded.bounds = None;
    let app = &mut app(unbounded, Lane::Map, NEAR);
    link(app, true);
    for eye in [FAR, 5000.0, NEAR] {
        go(app, eye);
        assert!(lit(app), "no fade distance: {eye} yd");
    }
}
