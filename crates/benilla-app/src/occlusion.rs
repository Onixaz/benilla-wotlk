//! Builds the scene's two CPU occlusion queries once per frame ahead of the scene cull, as the
//! reference's scene render does: the occluder volumes (`0x007cd850` at `0x0079a7a5`) and the
//! occlusion buffer (`0x0079a94b`-`0x0079a974`, filled per bucket at `0x00793760`).

use std::time::Instant;

use bevy::camera::Projection;
use bevy::prelude::*;

use benilla_world::occlusion::{OcclusionFrame, OcclusionQueries, WorldCulling};
use benilla_world::scene_list::{SceneRooms, SortView};
use benilla_world::schedule::WorldWork;
use benilla_world::view::{ViewDistance, WorldCamera};
use benilla_world::world_map::CurrentMap;

/// Builds this frame's occlusion volumes and occlusion buffer ahead of the scene cull.
pub(crate) fn build_occlusion_queries(
    camera: Query<(Entity, &GlobalTransform, &Projection), With<WorldCamera>>,
    view: Res<ViewDistance>,
    map: Option<Res<CurrentMap>>,
    rooms: SceneRooms,
    culling: Res<WorldCulling>,
    placed: crate::pass_now::PlacedNow,
    mut queries: ResMut<OcclusionQueries>,
) {
    let Ok((entity, camera_tf, projection)) = camera.single() else {
        queries.clear();
        return;
    };
    let camera_tf = placed.global(entity).unwrap_or(*camera_tf);
    let map_id = map.as_deref().map_or(0, |m| m.0);
    let Some(frame) = OcclusionFrame::new(&camera_tf, projection, view.farclip, map_id) else {
        queries.clear();
        return;
    };
    // The resident areas ranked nearest first from the area of interest (`0x7b5950`), as the
    // chunk-lane ties read them.
    let sort_view = SortView::of_camera(&camera_tf);
    let areas = rooms.area_order(&sort_view);
    let t0 = Instant::now();
    queries.build_volumes(&frame);
    let volume_us = t0.elapsed().as_secs_f64() * 1e6;
    let t1 = Instant::now();
    queries.build_buffer(&frame, rooms.map(), Some(&areas), culling.0);
    let buffer_us = t1.elapsed().as_secs_f64() * 1e6;
    queries.set_timing(bevy::log::tracing::enabled!(
        bevy::log::tracing::Level::TRACE
    ));
    trace!(
        "occlusion: volumes {} ({} planes) {:.1} us, buffer {} chunks {} occluders {:.1} us",
        queries.volume_count(),
        queries.plane_count(),
        volume_us,
        queries.chunk_clips(),
        queries.occluder_clips(),
        buffer_us,
    );
}

/// `/console showCull`: toggles terrain culling (the world's enable word `0x00cd774c` bit `0x20`,
/// `0x0077f650`), which gates the occlusion buffer and its queries.
fn show_cull(world: &mut World, _args: &str) -> Vec<String> {
    let Some(mut culling) = world.get_resource_mut::<WorldCulling>() else {
        return vec!["showCull: no world culling state".to_string()];
    };
    culling.0 = !culling.0;
    vec![if culling.0 {
        "terrain culling enabled".to_string()
    } else {
        "terrain culling disabled".to_string()
    }]
}

/// The occlusion queries' builder system and the `showCull` console command.
pub(crate) struct OcclusionPlugin;

impl Plugin for OcclusionPlugin {
    fn build(&self, app: &mut App) {
        use crate::console::ConsoleCommandApp;
        app.init_resource::<WorldCulling>()
            .init_resource::<OcclusionQueries>()
            .add_systems(
                PostUpdate,
                build_occlusion_queries
                    .in_set(WorldWork::Scene)
                    .after(benilla_world::schedule::SceneModels)
                    .after(crate::creature_anim::UnitPreAnimate)
                    .before(bevy::app::AnimationSystems)
                    .before(crate::go_anim::AnimKeyFire)
                    .before(benilla_world::doodad_anim::DoodadGateSet)
                    .before(crate::scene_keys::cull_scene_anim_list),
            )
            .console_command(
                "showCull",
                "Toggle terrain culling (the occlusion buffer).",
                show_cull,
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use benilla_assets::coords::wow_to_bevy;
    use benilla_world::scene_list::{SceneAnimLinked, SceneBounds};
    use benilla_world::terrain_stream::FacetMap;
    use bevy::camera::PerspectiveProjection;

    struct NoHull;
    impl benilla_world::terrain_stream::FacetModels for NoHull {
        fn m2(&self, _: &str) -> Option<Arc<benilla_movement::doodad::Model>> {
            None
        }
        fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
            None
        }
    }

    fn high_map() -> FacetMap {
        let chunk = benilla_formats::ChunkMesh {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            vertex_colors: Vec::new(),
            indices: Vec::new(),
            holes: 0,
            base_texture: None,
            layer_textures: Vec::new(),
            layer_effect_ids: Vec::new(),
            env_base: false,
            alpha_map: None,
            shadow: None,
            pred_tex: [0; 64],
            no_effect_doodad: [false; 64],
            index_x: 12,
            index_y: 12,
            area_id: 0,
            impassable: false,
            liquids: Vec::new(),
            liquid_grids: Vec::new(),
            mcvt: vec![50.0; 145],
            base_z: 0.0,
            flags: 0,
            doodad_refs: Vec::new(),
            wmo_refs: Vec::new(),
        };
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoHull);
        map
    }

    fn app_at(
        eye: [f32; 3],
        look: [f32; 3],
        map_id: u32,
        facets: Option<FacetMap>,
    ) -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<benilla_assets::WmoModel>();
        app.insert_resource(ViewDistance {
            farclip: 1000.0,
            setting: 1000.0,
            nearclip: 0.1,
            horizon_scale: 3.0,
        });
        app.insert_resource(CurrentMap(map_id));
        if let Some(facets) = facets {
            app.insert_resource(facets);
        }
        app.add_message::<crate::creature_anim::AnimSoundEvent>();
        app.add_plugins(OcclusionPlugin);
        crate::scene_keys::plugin(&mut app);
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

    /// The volume builder runs ahead of the cull through the real systems: a sphere inside the
    /// frustum behind the Dalaran wall volume is left out of the sort table; within 33.3 yd the
    /// sorted-models pass still sets it animating and beyond it is stopped. A sphere clear of the
    /// volume is set by the bucket.
    #[test]
    fn the_volume_builder_leaves_an_occluded_object_out_ahead_of_the_cull() {
        let (mut app, camera) = app_at([5813.5, 532.5, 652.5], [1.0, 0.0, 0.0], 571, None);
        let near = spawn_object(&mut app, [5830.0, 532.5, 652.5], 0.5);
        let far = spawn_object(&mut app, [5880.0, 532.5, 652.5], 0.5);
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
        transform.translation = wow_to_bevy([0.0, 0.0, 0.0]);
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
        let (mut app, _) = app_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map()));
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
        let (mut app, _) = app_at([-50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map()));
        let front = spawn_object(&mut app, [60.0, 116.0, 0.0], 0.5);
        app.update();
        let queries = app.world().resource::<OcclusionQueries>();
        assert!(queries.chunk_clips() > 0, "the ridge was clipped");
        assert!(
            queries.buffer_occludes(Vec3::new(60.0, 116.0, 0.0), 0.5),
            "the finished buffer holds the ridge in front of the object"
        );
        assert!(
            linked(&app, front),
            "the object's bucket is culled before the ridge's bucket fills"
        );
    }

    /// `showCull` (`0x77f650`) clears the buffer's enable bit: the buffer query answers nothing
    /// occluded while the terrain still fills nothing.
    #[test]
    fn show_cull_disables_the_buffer() {
        let (mut app, _) = app_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571, Some(high_map()));
        let low = spawn_object(&mut app, [160.0, 116.0, 0.0], 0.5);
        app.update();
        assert!(!linked(&app, low), "culling on: the low object is stopped");
        let lines = show_cull(app.world_mut(), "");
        assert_eq!(lines, vec!["terrain culling disabled".to_string()]);
        assert!(!app.world().resource::<WorldCulling>().0);
        app.update();
        assert_eq!(
            app.world().resource::<OcclusionQueries>().chunk_clips(),
            0,
            "culling off: the buffer is not filled"
        );
        assert!(linked(&app, low), "culling off: the object is not occluded");
    }

    /// The one map 0 volume's wall (`0x00af0040` entry 0): the point `k` yd along its normal from
    /// its midpoint at half height, and the normal scaled by `dir`.
    fn off_wall(k: f32) -> [f32; 3] {
        [-8900.625 - k * 0.766_495_2, 577.3 - k * 0.642_25, 69.4]
    }
    fn wall_dir(dir: f32) -> [f32; 3] {
        [-dir * 0.766_495_2, -dir * 0.642_25, 0.0]
    }

    fn move_camera(app: &mut App, camera: Entity, eye: [f32; 3], look: [f32; 3]) {
        let t =
            Transform::from_translation(wow_to_bevy(eye)).looking_to(wow_to_bevy(look), Vec3::Y);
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
        let near = spawn_object(&mut app, off_wall(10.0), 1.0);
        let far = spawn_object(&mut app, off_wall(40.0), 1.0);
        app.update();
        let queries = app.world().resource::<OcclusionQueries>();
        assert!(queries.volumes_occlude(Vec3::from(off_wall(10.0)), 1.0));
        assert!(queries.volumes_occlude(Vec3::from(off_wall(40.0)), 1.0));
        assert!(linked(&app, near), "30 yd off, occluded: set");
        assert!(!linked(&app, far), "60 yd off, occluded: stopped");
    }
}
