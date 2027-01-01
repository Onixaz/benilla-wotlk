//! Integration tests for [`build_occlusion_queries`] running ahead of the scene cull.

use super::*;
use benilla_assets::coords::wow_to_bevy;
use benilla_world::doodad_anim::DoodadAnimHost;
use benilla_world::interact::WorldObject;
use benilla_world::scene_list::{SceneAnimLinked, SceneBounds};
use benilla_world::terrain_stream::FacetMap;
use bevy::camera::PerspectiveProjection;

use crate::scene_doodads::SceneDoodads;
use crate::testkit::{
    big_wall, chunk_mesh, high_map, set_tables, side_wall, small_wall, tall_map, NoHull,
};

fn app_at(eye: [f32; 3], look: [f32; 3], map_id: u32, facets: Option<FacetMap>) -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<WmoModel>();
    app.insert_resource(ViewDistance {
        farclip: 1000.0,
        setting: 1000.0,
        horizon_scale: 3.0,
    });
    app.insert_resource(CurrentMap(map_id));
    app.insert_resource(WorldLive(true));
    if let Some(facets) = facets {
        app.insert_resource(facets);
    }
    super::plugin(&mut app);
    app.world_mut()
        .resource_mut::<OcclusionQueries>()
        .set_tables(&[], &[]);
    crate::scene_cull::plugin(&mut app);
    let looking =
        Transform::from_translation(wow_to_bevy(eye)).looking_to(wow_to_bevy(look), Vec3::Y);
    let projection = Projection::Perspective(PerspectiveProjection {
        fov: std::f32::consts::FRAC_PI_2,
        aspect_ratio: 1.0,
        near: 0.1,
        far: 1000.0,
        ..default()
    });
    let camera = app
        .world_mut()
        .spawn((
            WorldCamera,
            looking,
            GlobalTransform::from(looking),
            projection,
        ))
        .id();
    (app, camera)
}

fn spawn_object(app: &mut App, at: [f32; 3], radius: f32) -> Entity {
    let centre = wow_to_bevy(at);
    app.world_mut()
        .spawn((
            crate::scene_cull::SceneKeyedObject,
            SceneAnimLinked(false),
            SceneBounds {
                bbox: [Vec3::splat(-1.0), Vec3::splat(1.0)],
                radius,
            },
            Transform::from_translation(centre),
            GlobalTransform::from_translation(centre),
        ))
        .id()
}

fn linked(app: &App, entity: Entity) -> bool {
    app.world()
        .entity(entity)
        .get::<SceneAnimLinked>()
        .expect("the object's membership")
        .0
}

/// A synthetic vertical quad wall at `x`, spanning y and z in [-10, 10], on `map_id`.
fn wall_tables(app: &mut App, map_id: u32, x: f32) {
    set_tables(
        &mut app.world_mut().resource_mut::<OcclusionQueries>(),
        vec![small_wall(map_id, x)],
        Vec::new(),
    );
}

/// The volume builder runs ahead of the cull through the real systems: a sphere inside the
/// frustum behind the wall volume is left out of the sort table; within 33.3 yd the
/// sorted-models pass still sets it animating and beyond it is stopped. A sphere clear of the
/// volume is set by the bucket.
#[test]
fn the_volume_builder_leaves_an_occluded_object_out_ahead_of_the_cull() {
    let (mut app, camera) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    wall_tables(&mut app, 571, 10.0);
    let near = spawn_object(&mut app, [20.0, 0.0, 0.0], 0.5);
    let far = spawn_object(&mut app, [70.0, 0.0, 0.0], 0.5);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(queries.volume_count() > 0, "the volumes were built");
    assert!(
        linked(&app, near),
        "the near occluded object is set by the sorted-models pass"
    );
    assert!(
        !linked(&app, far),
        "the far occluded object is stopped, not set"
    );
    // The next frame rebuilds the list from the new camera: out of view, it is empty.
    let mut transform = app
        .world()
        .entity(camera)
        .get::<Transform>()
        .copied()
        .unwrap();
    transform.translation = wow_to_bevy([0.0, 1000.0, 0.0]);
    let global = GlobalTransform::from(transform);
    app.world_mut()
        .entity_mut(camera)
        .insert((transform, global));
    app.update();
    assert_eq!(
        app.world().resource::<OcclusionQueries>().volume_count(),
        0,
        "the volumes rebuild each frame"
    );
}

/// The buffer builder runs ahead of the cull through the real systems: a terrain ridge fills
/// the buffer and leaves out a low object behind it, while a high object clears it.
#[test]
fn the_buffer_builder_occludes_an_object_behind_terrain() {
    let (mut app, _) = app_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map(0)));
    let low = spawn_object(&mut app, [160.0, 116.0, 0.0], 0.5);
    let high = spawn_object(&mut app, [160.0, 116.0, 80.0], 0.5);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(queries.chunk_clips() > 0, "the terrain strips were clipped");
    assert!(queries.buffer_occludes(Vec3::new(160.0, 116.0, 0.0), 0.5));
    assert!(!queries.buffer_occludes(Vec3::new(160.0, 116.0, 80.0), 0.5));
    assert!(
        !linked(&app, low),
        "the low object behind the ridge is stopped"
    );
    assert!(linked(&app, high), "the high object clears the ridge");
}

/// A bucket's object cull runs before that bucket's terrain fill (`0x793060` at `0x79a806`,
/// `0x793760` at `0x79a836`): a low object 110 yd off (bucket 3) in front of a ridge whose
/// near corner is 150 yd off (bucket 4) is kept, though the finished buffer holds the ridge.
#[test]
fn an_object_in_front_of_a_farther_ridge_is_kept() {
    let (mut app, _) = app_at([-50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map(0)));
    let front = spawn_object(&mut app, [60.0, 116.0, 0.0], 0.5);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(queries.chunk_clips() > 0, "the ridge was clipped");
    assert!(
        queries.buffer_occludes(Vec3::new(60.0, 116.0, 0.0), 0.5),
        "the finished buffer holds the ridge in front of the object"
    );
    assert_eq!(
        queries.snapshot_count(),
        1,
        "only the object's empty state is copied; the raised state no query reads is never copied"
    );
    assert!(
        linked(&app, front),
        "the object's bucket is culled before the ridge's bucket fills"
    );
}

/// Only the world render runs the scene cull (`0x79a790` at `0x79aa56`/`0x79ab22`): with no
/// live world the volumes and buffer are cleared and nothing is occluded, and once the world
/// is live again they rebuild.
#[test]
fn no_live_world_clears_the_occlusion_queries() {
    let (mut app, _) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    wall_tables(&mut app, 571, 10.0);
    app.update();
    assert_eq!(
        app.world().resource::<OcclusionQueries>().volume_count(),
        1,
        "in the world the wall volume is built"
    );
    assert!(app
        .world()
        .resource::<OcclusionQueries>()
        .volumes_occlude(Vec3::new(30.0, 0.0, 0.0), 0.5));
    app.world_mut().resource_mut::<WorldLive>().0 = false;
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert_eq!(queries.volume_count(), 0, "no world: volumes cleared");
    assert_eq!(queries.plane_count(), 0, "no world: planes cleared");
    assert!(
        !queries.volumes_occlude(Vec3::new(30.0, 0.0, 0.0), 0.5),
        "no world: the volume query answers nothing"
    );
    app.world_mut().resource_mut::<WorldLive>().0 = true;
    app.update();
    assert_eq!(
        app.world().resource::<OcclusionQueries>().volume_count(),
        1,
        "back in the world the volume is built again"
    );

    let (mut app, _) = app_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map(0)));
    app.update();
    assert!(
        app.world().resource::<OcclusionQueries>().chunk_clips() > 0,
        "in the world the ridge fills the buffer"
    );
    assert!(app
        .world()
        .resource::<OcclusionQueries>()
        .buffer_occludes(Vec3::new(160.0, 116.0, 0.0), 0.5));
    app.world_mut().resource_mut::<WorldLive>().0 = false;
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert_eq!(queries.chunk_clips(), 0, "no world: the buffer clears");
    assert!(
        !queries.buffer_occludes(Vec3::new(160.0, 116.0, 0.0), 0.5),
        "no world: the buffer query answers nothing"
    );
    app.world_mut().resource_mut::<WorldLive>().0 = true;
    app.update();
    assert!(
        app.world().resource::<OcclusionQueries>().chunk_clips() > 0,
        "back in the world the buffer fills again"
    );
}

/// `showCull` (`0x77f650`) clears the buffer's enable bit: the buffer query answers nothing
/// occluded while the terrain still fills nothing.
#[test]
fn culling_off_disables_the_buffer() {
    let (mut app, _) = app_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map(0)));
    let low = spawn_object(&mut app, [160.0, 116.0, 0.0], 0.5);
    app.update();
    assert!(!linked(&app, low), "culling on: the low object is stopped");
    app.world_mut().resource_mut::<WorldCulling>().0 = false;
    app.update();
    assert_eq!(
        app.world().resource::<OcclusionQueries>().chunk_clips(),
        0,
        "culling off: the buffer is not filled"
    );
    assert!(linked(&app, low), "culling off: the object is not occluded");
}

/// The synthetic map 0 wall at x = 0: the point `k` yd along its normal and the look
/// direction `dir` times the normal.
fn off_wall(k: f32) -> [f32; 3] {
    [-k, 0.0, 0.0]
}
fn wall_dir(dir: f32) -> [f32; 3] {
    [-dir, 0.0, 0.0]
}

fn move_camera(app: &mut App, camera: Entity, eye: [f32; 3], look: [f32; 3]) {
    let t = Transform::from_translation(wow_to_bevy(eye)).looking_to(wow_to_bevy(look), Vec3::Y);
    app.world_mut()
        .entity_mut(camera)
        .insert((t, GlobalTransform::from(t)));
}

/// The volumes are built before the cull of the same frame (`0x7cd850` at `0x79a7a5`, ahead of
/// the bucket walk's object cull `0x793060` at `0x79a806`): an object 40 yd past the wall is
/// kept while the camera looks at it from its own side, and left out and stopped in the very
/// update the camera crosses to the wall's far side.
#[test]
fn the_cull_reads_the_volumes_built_in_its_own_frame() {
    let (mut app, camera) = app_at(off_wall(80.0), wall_dir(-1.0), 0, None);
    // Re-anchor the synthetic wall at x = 0 for these frames.
    wall_tables(&mut app, 0, 0.0);
    let object = spawn_object(&mut app, off_wall(40.0), 1.0);
    app.update();
    assert!(linked(&app, object), "seen from its own side: set");
    move_camera(&mut app, camera, off_wall(-60.0), wall_dir(1.0));
    app.update();
    assert_eq!(app.world().resource::<OcclusionQueries>().volume_count(), 1);
    assert!(
        !linked(&app, object),
        "behind the wall 100 yd off: stopped in the same update"
    );
    move_camera(&mut app, camera, off_wall(80.0), wall_dir(-1.0));
    app.update();
    assert!(linked(&app, object), "back on its side: set again");
}

/// An object the frustum keeps but the volumes occlude (`0x79311c`, `0x793126`) goes to the
/// left-out list (`0x793205`): the sorted-models pass sets it within 33.3 yd (`0x793510`) and
/// stops it beyond (`0x793551`).
#[test]
fn an_occluded_object_is_set_within_33_yards_and_stopped_beyond() {
    let (mut app, _) = app_at(off_wall(-20.0), wall_dir(1.0), 0, None);
    wall_tables(&mut app, 0, 0.0);
    let near = spawn_object(&mut app, off_wall(10.0), 1.0);
    let far = spawn_object(&mut app, off_wall(40.0), 1.0);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(queries.volumes_occlude(Vec3::from(off_wall(10.0)), 1.0));
    assert!(queries.volumes_occlude(Vec3::from(off_wall(40.0)), 1.0));
    assert!(linked(&app, near), "30 yd off, occluded: set");
    assert!(!linked(&app, far), "60 yd off, occluded: stopped");
}

fn set_sort_portal(app: &mut App, inside: bool, view_depth: f32, rect: [f32; 4]) {
    *app.world_mut().resource_mut::<SortPortalView>() = SortPortalView {
        inside,
        view_depth,
        rect,
    };
}

/// A hole-free chunk's occlusion fill links to its opposite corner's bucket
/// (`0x799eff`-`0x799f5e`): the ridge's near corner is in bucket 4 and its far corner in
/// bucket 5, so an object in bucket 5 behind it is culled before that bucket fills and stays
/// set.
#[test]
fn an_object_in_the_far_corners_bucket_behind_a_hole_free_chunk_stays_set() {
    let (mut app, _) = app_at([-50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map(0)));
    let behind = spawn_object(&mut app, [140.0, 116.0, 0.0], 0.5);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(queries.chunk_clips() > 0, "the ridge was clipped");
    assert!(
        queries.buffer_occludes(Vec3::new(140.0, 116.0, 0.0), 0.5),
        "the finished buffer holds the ridge in front of it"
    );
    assert!(
        linked(&app, behind),
        "bucket 5's object cull runs before the chunk links into bucket 5"
    );
}

/// An antiportal WMO group's segments (`0x7d81c0`, queued by `0x7b6459`) raise the occlusion
/// buffer each frame: an object below the group's top edge is occluded and one above clears it.
#[test]
fn an_antiportal_groups_top_edge_raises_the_buffer() {
    let (mut app, _) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    let model = WmoModel {
        group_occluder_segments: vec![vec![([60.0, -20.0, 5.0], [60.0, 20.0, 5.0])]],
        group_loaded: vec![true],
        ..Default::default()
    };
    let handle = app
        .world_mut()
        .resource_mut::<Assets<WmoModel>>()
        .add(model);
    app.world_mut().spawn(WmoPortalInstance {
        handle,
        world_from_local: bevy::math::Affine3A::IDENTITY,
        name_set: 0,
        visible: Vec::new(),
        interior_fog: Vec::new(),
        liquid_visited: Vec::new(),
        views: Vec::new(),
        flooded: Vec::new(),
    });
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(
        queries.occluder_clips() > 0,
        "the antiportal segment was queued"
    );
    assert!(
        queries.buffer_occludes(Vec3::new(70.0, 0.0, 0.0), 0.5),
        "below the top edge"
    );
    assert!(
        !queries.buffer_occludes(Vec3::new(70.0, 0.0, 20.0), 0.5),
        "above the top edge"
    );
}

/// Indoors the portal view depth (`0xadf59c`) clips the volumes in the add (`0x7cd55f`,
/// `0x7cd4e0`): a wall polygon before the view plane is clipped away, one past it survives.
#[test]
fn the_sort_portal_depth_clips_the_volumes() {
    let (mut app, _) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    wall_tables(&mut app, 571, 10.0);
    app.update();
    assert_eq!(
        app.world().resource::<OcclusionQueries>().volume_count(),
        1,
        "outdoors the wall volume is built"
    );
    set_sort_portal(&mut app, true, 25.0, [0.0, 0.0, 1.0, 1.0]);
    app.update();
    assert_eq!(
        app.world().resource::<OcclusionQueries>().volume_count(),
        0,
        "a wall at 10 yd is clipped away by the 25 yd portal view plane"
    );
    set_sort_portal(&mut app, true, 5.0, [0.0, 0.0, 1.0, 1.0]);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert_eq!(
        queries.volume_count(),
        1,
        "the wall past the 5 yd view plane keeps its volume"
    );
    assert!(queries.volumes_occlude(Vec3::new(30.0, 0.0, 0.0), 0.5));
}

/// Indoors the near occlusion bound is the portal view depth plus 33.333 yd (`0x79aa44`-
/// `0x79aa50` into `0xcd8780`), the near edge the terrain fill's first loop tests
/// (`0x793800`): a chunk nearer than it is not clipped and leaves the buffer clear.
#[test]
fn the_sort_portal_depth_sets_the_near_occlusion_bound() {
    let (mut app, _) = app_at([0.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map(0)));
    let low = spawn_object(&mut app, [160.0, 116.0, 0.0], 0.5);
    app.update();
    assert!(
        app.world().resource::<OcclusionQueries>().chunk_clips() > 0,
        "outdoors the near bound is -10000 and the ridge fills"
    );
    assert!(!linked(&app, low), "the low object is occluded");
    set_sort_portal(&mut app, true, 100.0, [0.0, 0.0, 1.0, 1.0]);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert_eq!(
        queries.chunk_clips(),
        0,
        "a 133.33 yd near bound sits past the ridge's 100 yd distance"
    );
    assert!(!queries.buffer_occludes(Vec3::new(160.0, 116.0, 0.0), 0.5));
    set_sort_portal(&mut app, true, 10.0, [0.0, 0.0, 1.0, 1.0]);
    app.update();
    assert!(
        app.world().resource::<OcclusionQueries>().chunk_clips() > 0,
        "a 43.33 yd near bound sits below the ridge's distance and fills"
    );
}

/// Indoors with no exterior portal view the render clears the sort table (`0x79aa67`): the
/// clear (`0x794250`) splices every bucket's entity list into the sorted-models pass's list,
/// so an object within 33.3 yd is set (`0x793510`) and one beyond is stopped (`0x793551`).
/// With a portal view the cull runs narrowed to its rect (`0x79a7d6`): an object outside the
/// doorway and beyond 33.3 yd is rejected and stopped.
#[test]
fn a_sealed_room_clears_the_sort_table_and_an_open_view_narrows_it() {
    let (mut app, _) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    let centre = spawn_object(&mut app, [20.0, 0.0, 0.0], 0.5);
    let edge = spawn_object(&mut app, [60.0, 50.0, 0.0], 0.5);
    app.update();
    assert!(linked(&app, centre), "outdoors: the centre object is set");
    assert!(linked(&app, edge), "outdoors: the edge object is in view");
    set_sort_portal(&mut app, true, -1.0, [0.0, 0.0, 0.0, 0.0]);
    app.update();
    assert!(
        linked(&app, centre),
        "a sealed room clears the sort table into the left-out list: 20 yd is within 33.3 yd"
    );
    assert!(
        !linked(&app, edge),
        "a cleared bucket's object beyond 33.3 yd is stopped"
    );
    set_sort_portal(&mut app, true, 0.0, [0.25, 0.25, 0.75, 0.75]);
    app.update();
    assert!(linked(&app, centre), "through the portal view: set");
    assert!(
        !linked(&app, edge),
        "outside the narrowed portal view, beyond 33.3 yd: stopped"
    );
}

/// A cleared sort table (`0x79aa67`) and a frame with no camera build no queries and reset the
/// work count: the trace reads zero calls, never the last outdoor frame's numbers.
#[test]
fn a_cleared_sort_table_and_no_camera_reset_the_query_counts() {
    let (mut app, camera) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    wall_tables(&mut app, 571, 10.0);
    spawn_object(&mut app, [20.0, 0.0, 0.0], 0.5);
    app.update();
    assert!(
        app.world().resource::<OcclusionQueries>().query_counts().0 > 0,
        "outdoors the object cull asks the queries"
    );
    set_sort_portal(&mut app, true, -1.0, [0.0, 0.0, 0.0, 0.0]);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert_eq!(queries.volume_count(), 0, "cleared table: no volumes");
    assert_eq!(
        queries.query_counts(),
        (0, 0, 0),
        "cleared table: the work count resets with the queries"
    );
    set_sort_portal(&mut app, false, 0.0, [0.0, 0.0, 1.0, 1.0]);
    app.update();
    assert!(
        app.world().resource::<OcclusionQueries>().query_counts().0 > 0,
        "outdoors again the cull asks the queries"
    );
    app.world_mut().despawn(camera);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert_eq!(queries.volume_count(), 0, "no camera: no volumes");
    assert_eq!(
        queries.query_counts(),
        (0, 0, 0),
        "no camera: the work count resets with the queries"
    );
}

/// The buffer fill's chunk culls (`0x799df5`, `0x799e60`) read the sort-table cull's frustum,
/// narrowed indoors to the portal-view rect (`0x790af0` at `0x79a7d6`): a rect beside the ridge
/// rejects the chunk the camera frustum keeps, leaving the buffer clear.
#[test]
fn the_portal_view_narrows_the_buffer_chunk_cull() {
    let (mut app, _) = app_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map(0)));
    app.update();
    assert!(
        app.world().resource::<OcclusionQueries>().chunk_clips() > 0,
        "outdoors the camera frustum keeps the ridge"
    );
    set_sort_portal(&mut app, true, 0.0, [0.0, 0.0, 0.2, 1.0]);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert_eq!(
        queries.chunk_clips(),
        0,
        "the portal rect beside the ridge rejects the chunk"
    );
    assert!(!queries.buffer_occludes(Vec3::new(160.0, 116.0, 0.0), 0.5));
}

/// A chunk whose doodad raises its box top passes `0x799df5` against the narrowed sort
/// frustum, but its terrain box fails `0x799e60` against the same frustum and fills nothing.
#[test]
fn the_portal_view_narrows_the_terrain_box_cull() {
    let (mut app, _) = app_at([0.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(tall_map()));
    set_sort_portal(&mut app, true, 0.0, [0.0, 0.8, 1.0, 1.0]);
    app.update();
    assert_eq!(
        app.world().resource::<OcclusionQueries>().chunk_clips(),
        0,
        "the terrain box falls outside the portal rect"
    );
}

/// The antiportal queue follows the def walk `0x7b6110`: a group whose loaded bit is clear
/// (`0x7b63ed`) or a def whose model is not prepared (`0x7b63e5`) queues no occluder.
#[test]
fn the_antiportal_queue_skips_an_unloaded_group_or_unprepared_def() {
    let segments = vec![vec![([60.0, -20.0, 5.0], [60.0, 20.0, 5.0])]];
    let spawn = |app: &mut App, handle: Handle<WmoModel>| {
        app.world_mut().spawn(WmoPortalInstance {
            handle,
            world_from_local: bevy::math::Affine3A::IDENTITY,
            name_set: 0,
            visible: Vec::new(),
            interior_fog: Vec::new(),
            liquid_visited: Vec::new(),
            views: Vec::new(),
            flooded: Vec::new(),
        });
    };
    let add = |app: &mut App, loaded: bool| {
        app.world_mut()
            .resource_mut::<Assets<WmoModel>>()
            .add(WmoModel {
                group_occluder_segments: segments.clone(),
                group_loaded: vec![loaded],
                ..Default::default()
            })
    };

    let (mut app, _) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    let handle = add(&mut app, false);
    spawn(&mut app, handle);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert_eq!(
        queries.occluder_clips(),
        0,
        "a group whose loaded bit is clear queues no occluder"
    );
    assert!(!queries.buffer_occludes(Vec3::new(70.0, 0.0, 0.0), 0.5));

    let (mut app, _) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    let handle = add(&mut app, true);
    spawn(&mut app, handle);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(
        queries.occluder_clips() > 0,
        "a prepared loaded def queues its segment"
    );
    assert!(
        queries.buffer_occludes(Vec3::new(70.0, 0.0, 0.0), 0.5),
        "the loaded def fills the buffer"
    );

    let (mut app, _) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    spawn(&mut app, Handle::default());
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert_eq!(
        queries.occluder_clips(),
        0,
        "an unprepared def (model not read) queues nothing"
    );
    assert!(!queries.buffer_occludes(Vec3::new(70.0, 0.0, 0.0), 0.5));
}

fn map_doodad_host(app: &mut App, uid: u32, at: [f32; 3], radius: f32) -> Entity {
    let center = wow_to_bevy(at);
    app.world_mut()
        .spawn((
            DoodadAnimHost::staged_map(radius, center, true).with_box_size(20.0),
            GlobalTransform::from_translation(center),
            WorldObject {
                kind: benilla_world::model_render::ModelKind::Doodad,
                label: String::new(),
                id: uid,
                detail: String::new(),
            },
        ))
        .id()
}

fn doodad_linked(app: &App, entity: Entity) -> bool {
    app.world()
        .entity(entity)
        .get::<DoodadAnimHost>()
        .expect("the doodad host")
        .linked
}

fn placed_doodad(uid: u32) -> benilla_formats::Doodad {
    let origin = benilla_movement::terrain::MAP_ORIGIN;
    benilla_formats::Doodad {
        model: "d.m2".to_string(),
        position: [116.0, 116.0, 0.0],
        rotation: [0.0; 3],
        scale: 1.0,
        unique_id: uid,
        flags: 0,
        raw_scale: 1024,
        raw_position: [origin - 116.0, 0.0, origin - 116.0],
    }
}

/// The exterior-doodad cull (`0x799980`) asks the buffer with flags `0x10` (`0x799a18`) in the
/// bucket of the chunk that lists the doodad, and never the volumes query: a map doodad behind
/// a terrain ridge is left out, while one behind a wall volume stays set.
#[test]
fn the_exterior_doodad_cull_asks_the_buffer_not_the_volumes() {
    // A ridge chunk at (508, 508) fills the buffer at its far corner's bucket 5, and a flat
    // listing chunk at (502, 506) (bucket 6, its columns clear of the ridge) lists uid 9.
    let ridge = chunk_mesh(12, 12, vec![50.0; 145]);
    let mut listing = chunk_mesh(6, 10, vec![0.0; 145]);
    listing.doodad_refs = vec![9];
    let mut map = FacetMap::new(false, |_, _| true);
    map.insert_tile(
        31,
        31,
        &[ridge, listing],
        &[placed_doodad(9)],
        &[],
        None,
        &NoHull,
    );
    let (mut app, _) = app_at([-50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(map));
    let host = map_doodad_host(&mut app, 9, [160.0, 116.0, 0.0], 0.5);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(
        queries.chunk_kept_bucket(508, 508).is_some(),
        "the ridge chunk is kept and fills"
    );
    assert!(
        queries.chunk_kept_bucket(502, 506).is_some(),
        "the listing chunk is kept"
    );
    assert!(
        queries.buffer_occludes_in_bucket(Vec3::new(160.0, 116.0, 0.0), 0.5, 6),
        "bucket 6 reads the ridge filled at bucket 5"
    );
    assert!(
        !doodad_linked(&app, host),
        "the map doodad behind the ridge is left out by the buffer query"
    );

    // The same map doodad behind a wall volume of a flat chunk: the exterior doodad cull has
    // no volumes query, so it stays set (the chunk sphere crosses the cap and is kept).
    let mut flat = chunk_mesh(12, 12, vec![40.0; 145]);
    flat.doodad_refs = vec![9];
    flat.mcvt[0] = 0.0;
    let mut map = FacetMap::new(false, |_, _| true);
    map.insert_tile(31, 31, &[flat], &[placed_doodad(9)], &[], None, &NoHull);
    let (mut app, _) = app_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(map));
    set_tables(
        &mut app.world_mut().resource_mut::<OcclusionQueries>(),
        vec![big_wall(571, 90.0)],
        Vec::new(),
    );
    let host = map_doodad_host(&mut app, 9, [110.0, 116.0, 45.0], 0.5);
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(
        queries.volumes_occlude(Vec3::new(110.0, 116.0, 45.0), 0.5),
        "the doodad's sphere is behind the wall volume"
    );
    assert!(
        queries.chunk_kept_bucket(508, 508).is_some(),
        "the chunk sphere crosses the volume cap and is kept"
    );
    assert!(
        doodad_linked(&app, host),
        "0x799980 asks only the buffer, so the volume does not reject the map doodad"
    );
}

/// From a room with no view outside the render clears the sort table (`0x79aa67`): the chunk cull
/// keeps no chunk, so no MCRF list is walked and no map doodad is visited (`0x799980`).
#[test]
fn a_sealed_room_visits_no_map_doodad() {
    let mut chunk = chunk_mesh(12, 12, vec![0.0; 145]);
    chunk.doodad_refs = vec![9];
    let mut map = FacetMap::new(false, |_, _| true);
    map.insert_tile(31, 31, &[chunk], &[placed_doodad(9)], &[], None, &NoHull);
    let (mut app, _) = app_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(map));
    let host = map_doodad_host(&mut app, 9, [116.0, 116.0, 0.0], 0.5);
    app.update();
    let visited = |app: &App| app.world().resource::<SceneDoodads>().reached().to_vec();
    assert_eq!(visited(&app), [host], "outdoors: its chunk is kept");
    assert!(doodad_linked(&app, host));
    set_sort_portal(&mut app, true, -1.0, [0.0; 4]);
    app.update();
    assert!(visited(&app).is_empty(), "sealed: no chunk is walked");
    assert!(!doodad_linked(&app, host));
}

/// A hidden building GameObject's placement is down: its props stay resident with its root, and no
/// walk comes to its groups, so no cull visits them.
#[test]
fn a_hidden_buildings_props_are_visited_by_no_cull() {
    let (mut app, _) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    let hidden = app.world_mut().spawn_empty().id();
    let center = wow_to_bevy([20.0, 0.0, 0.0]);
    let prop = app
        .world_mut()
        .spawn((
            DoodadAnimHost::staged(0.5, center, hidden, &[0], true).with_box_size(20.0),
            GlobalTransform::from_translation(center),
        ))
        .id();
    app.update();
    let doodads = app.world().resource::<SceneDoodads>();
    assert_eq!(doodads.resident(), 1, "the prop is listed");
    assert!(doodads.reached().is_empty(), "no cull visits it");
    assert!(!doodad_linked(&app, prop));
}

fn group_app(group: ([f32; 3], [f32; 3]), doodad_at: [f32; 3], radius: f32) -> (App, Entity) {
    let (mut app, _) = app_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571, None);
    let model = WmoModel {
        wmo_id: 1,
        group_nav: vec![benilla_assets::WmoGroupNav {
            flags: 0x8,
            bbox_min: group.0,
            bbox_max: group.1,
            ref_start: 0,
            ref_count: 0,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        }],
        ..Default::default()
    };
    let handle = app
        .world_mut()
        .resource_mut::<Assets<WmoModel>>()
        .add(model);
    let instance = app
        .world_mut()
        .spawn(WmoPortalInstance {
            handle,
            world_from_local: bevy::math::Affine3A::IDENTITY,
            name_set: 0,
            visible: vec![true],
            interior_fog: vec![false],
            liquid_visited: vec![false],
            views: Vec::new(),
            flooded: vec![None],
        })
        .id();
    let center = wow_to_bevy(doodad_at);
    let host = app
        .world_mut()
        .spawn((
            DoodadAnimHost::staged(radius, center, instance, &[0], true).with_box_size(20.0),
            GlobalTransform::from_translation(center),
        ))
        .id();
    (app, host)
}

/// The exterior group cull (`0x79a160`) asks the volumes on the group sphere (`0x79a212`) and
/// the buffer box with flag 1 (`0x79a221`, repeated at `0x7b3a76`); the group doodad cull
/// (`0x7987a0`) asks the volumes (`0x798888`) and the buffer with flags `0x10` (`0x7988a1`).
#[test]
fn the_wmo_group_cull_asks_both_queries_at_its_own_and_its_doodads_calls() {
    // Empty volumes: a small group and its doodad are kept.
    let (mut app, host) = group_app(([80.0, -3.0, 0.0], [90.0, 3.0, 6.0]), [85.0, 0.0, 3.0], 1.0);
    app.update();
    assert!(doodad_linked(&app, host), "no occluders: the doodad is set");

    // The group sphere (`0x79a212`): the small group sphere lies wholly inside the wall
    // volume's pyramid, while the doodad's sphere is outside its side planes.
    let (mut app, host) = group_app(
        ([80.0, -3.0, 0.0], [90.0, 3.0, 6.0]),
        [90.0, 0.0, 60.0],
        1.0,
    );
    set_tables(
        &mut app.world_mut().resource_mut::<OcclusionQueries>(),
        vec![small_wall(571, 70.0)],
        Vec::new(),
    );
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(
        queries.volumes_occlude(
            Vec3::new(85.0, 0.0, 3.0),
            (5.0f32 * 5.0 + 3.0 * 3.0 + 3.0 * 3.0).sqrt()
        ),
        "the group sphere is inside the volume"
    );
    assert!(
        !queries.volumes_occlude(Vec3::new(90.0, 0.0, 60.0), 1.0),
        "the doodad sphere is outside the volume"
    );
    assert!(
        !doodad_linked(&app, host),
        "the group is rejected by the volumes query"
    );

    // The group's buffer box (`0x79a221` / `0x7b3a76`): a tall group box below the ridge
    // height is rejected while a doodad above it would pass its own buffer query.
    let (mut app, host) = group_app(
        ([80.0, -3.0, 0.0], [90.0, 3.0, 50.0]),
        [90.0, 0.0, 60.0],
        1.0,
    );
    set_tables(
        &mut app.world_mut().resource_mut::<OcclusionQueries>(),
        Vec::new(),
        vec![side_wall(571, 60.0, 39.0)],
    );
    app.update();
    let queries = app.world().resource::<OcclusionQueries>();
    assert!(
        queries.buffer_box_occludes_in_bucket(
            Vec3::new(80.0, -3.0, 0.0),
            Vec3::new(90.0, 3.0, 50.0),
            1,
            2
        ),
        "the group box lies at or below the buffer at bucket 2"
    );
    assert!(
        !queries.buffer_sphere_occludes_in_bucket(Vec3::new(90.0, 0.0, 60.0), 1.0, 0x10, 2),
        "the doodad above the ridge clears it"
    );
    assert!(
        !doodad_linked(&app, host),
        "the group is rejected by the buffer box query"
    );

    // The group doodad's volumes query (`0x798888`): a wide group sphere crosses the volume's
    // side planes while its doodad sphere sits wholly inside the pyramid.
    let (mut app, host) = group_app(
        ([80.0, -50.0, 0.0], [90.0, 50.0, 6.0]),
        [85.0, 0.0, 3.0],
        1.0,
    );
    set_tables(
        &mut app.world_mut().resource_mut::<OcclusionQueries>(),
        vec![small_wall(571, 70.0)],
        Vec::new(),
    );
    app.update();
    assert!(
        !doodad_linked(&app, host),
        "the group doodad is rejected by the volumes query"
    );

    // The group doodad's buffer query (`0x7988a1`): the group box reaches above the ridge, the
    // low doodad lies below it.
    let (mut app, host) = group_app(
        ([80.0, -3.0, 0.0], [90.0, 3.0, 50.0]),
        [90.0, 0.0, 0.0],
        1.0,
    );
    set_tables(
        &mut app.world_mut().resource_mut::<OcclusionQueries>(),
        Vec::new(),
        vec![side_wall(571, 60.0, 33.0)],
    );
    app.update();
    assert!(
        !doodad_linked(&app, host),
        "the group doodad is rejected by the buffer query"
    );
}
