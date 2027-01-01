//! The sort-table cull of the ADT liquid layers ([`cull_liquid_surfaces`]), whose surfaces
//! `benilla_world::liquid` streams.

use bevy::camera::Projection;
use bevy::prelude::*;

use benilla_world::billboard::BillboardCard;
use benilla_world::liquid::{LiquidBounds, LiquidOwnerChunk, LiquidSurface};
use benilla_world::model_render::ModelVisSet;
use benilla_world::particles::ChildDraw;
use benilla_world::schedule::{LiquidCullSet, SceneQueries, ViewFill, WorldWork};
use benilla_world::view::{ViewDistance, WorldCamera};
use benilla_world::wmo_portal::SortPortalView;

use crate::occlusion::OcclusionQueries;
use crate::scene_list::SceneCull;

/// The sort-table cull of the ADT liquid layers (`0x7935a0`): a layer passes its box against the
/// sort frustum (`0x7936f8`), the box buffer query with flags 0 (`0x793707`) and the volume query
/// on its sphere (`0x79371b`), read at the heights of the bucket `0x7c5b20` linked the layer into
/// (`0x792df0` at `0x7c5c28`, tail link `0x792e56`, from the near-corner vertex `0xcd8f38` and the
/// layer's clamped height range); a layer `0x7c5b20` did not bucket (empty liquid bounds, the
/// chunk's liquid-bounds frustum `0x7c5b3d`, or every layer box `0x7c5bdf`) is in no bucket, and
/// a sealed sort table (`0x79aa67`) draws none.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub fn cull_liquid_surfaces(
    camera: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    distance: Res<ViewDistance>,
    sort_portal: Res<SortPortalView>,
    occlusion: Res<OcclusionQueries>,
    mut surfaces: Query<
        (&LiquidBounds, &LiquidOwnerChunk, &mut Visibility),
        (
            With<LiquidSurface>,
            Without<BillboardCard>,
            Without<ChildDraw>,
        ),
    >,
) {
    let Ok((cam, proj)) = camera.single() else {
        return;
    };
    let cull = SceneCull::of_camera_with_sort(cam, proj, distance.farclip, &sort_portal);
    for (bounds, chunk, mut vis) in &mut surfaces {
        let admitted = cull.sort_cull_runs()
            && cull.sort_keeps_box(bounds.lo, bounds.hi)
            && occlusion
                .liquid_chunk_bucket(chunk.chunk_x, chunk.chunk_y)
                .is_some_and(|bucket| {
                    !occlusion.buffer_box_occludes_in_bucket(bounds.lo, bounds.hi, 0, bucket)
                        && !occlusion.volumes_occlude(bounds.center, bounds.radius)
                });
        vis.set_if_neq(if admitted {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}

pub(crate) fn plugin(app: &mut App) {
    // The sort-table cull's ADT liquid layers (`0x7935a0`), after the frame's queries are built,
    // before the views' fill reads them.
    app.init_resource::<OcclusionQueries>().add_systems(
        PostUpdate,
        cull_liquid_surfaces
            .in_set(LiquidCullSet)
            .in_set(WorldWork::Scene)
            .after(SceneQueries)
            // The animate's hides come ahead of it; it shows and hides no model.
            .after(bevy::transform::TransformSystems::Propagate)
            .before(ModelVisSet)
            .before(ViewFill),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::occlusion::{OcclusionFrame, VolumeDef, WorldOccluderDef};
    use crate::testkit::{
        big_wall, camera_at, chunk_mesh, leak_verts, projection, set_tables, side_wall, NoHull,
    };
    use benilla_world::terrain_stream::FacetMap;

    /// One flat MCLQ-style layer at height `z` over its 8×8 tile grid.
    fn liquid_grid(z: f32) -> benilla_formats::ChunkLiquidGrid {
        benilla_formats::ChunkLiquidGrid {
            kind: 1,
            min_height: z,
            max_height: z,
            cells: Some([0; 64]),
            x_offset: 0,
            y_offset: 0,
            width: 8,
            height: 8,
            exists: Vec::new(),
            heights: vec![z; 81],
        }
    }

    /// A chunk at tile (31, 31), index (15, 13) — grid (511, 509) — flat at terrain height
    /// `terrain_z`, with a flat liquid layer at each height in `layers`.
    fn chunk_with_liquids(terrain_z: f32, layers: &[f32]) -> benilla_formats::ChunkMesh {
        let mut chunk = chunk_mesh(15, 13, vec![terrain_z; 145]);
        chunk.liquid_grids = layers.iter().map(|&z| liquid_grid(z)).collect();
        chunk
    }

    /// A map whose one chunk is tile (31, 31), index (15, 13): grid (511, 509), spanning
    /// x 66.7..100 and y 0..33.3, flat at height `z` (about the camera's 0), with one layer at
    /// z 5, gathered in bucket 2 from an eye at x = -1 facing +x.
    fn flat_map(z: f32) -> FacetMap {
        let chunk = chunk_with_liquids(z, &[5.0]);
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoHull);
        map
    }

    /// The cull box of a flat layer at height `z` over map chunk `(chunk_x, chunk_y)`'s square.
    fn layer_bounds(map: &FacetMap, chunk_x: u32, chunk_y: u32, z: f32) -> LiquidBounds {
        let tb = map
            .chunk_terrain_box(chunk_x, chunk_y)
            .expect("the chunk's terrain box");
        let lo = Vec3::new(tb.min.x, tb.min.y, z);
        let hi = Vec3::new(tb.max.x, tb.max.y, z);
        let center = (lo + hi) * 0.5;
        LiquidBounds {
            lo,
            hi,
            center,
            radius: (hi - center).length(),
        }
    }

    /// The built queries and camera for `eye` and `look` in WoW axes, the query tables, the
    /// portal view state and (when given) the facet map the gather walk reads.
    fn queries_at(
        eye: [f32; 3],
        look: [f32; 3],
        volumes: Vec<VolumeDef>,
        occluders: Vec<WorldOccluderDef>,
        portal: &SortPortalView,
        facets: Option<&FacetMap>,
    ) -> (OcclusionQueries, GlobalTransform, Projection) {
        let gt = camera_at(eye, look);
        let proj = projection(std::f32::consts::FRAC_PI_2, 1.0, 0.1, 1000.0);
        let mut frame = OcclusionFrame::new(&gt, &proj, 1000.0, 0).expect("a perspective frame");
        frame.set_sort_portal(portal);
        let mut queries = OcclusionQueries::default();
        set_tables(&mut queries, volumes, occluders);
        queries.build(&frame, facets, None, true);
        (queries, gt, proj)
    }

    /// The sort-table cull (`0x7935a0`) on one surface through the real system.
    fn cull_built(
        queries: OcclusionQueries,
        gt: GlobalTransform,
        proj: Projection,
        bounds: LiquidBounds,
        owner: (u32, u32),
        portal: SortPortalView,
    ) -> Visibility {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.insert_resource(ViewDistance {
            farclip: 1000.0,
            setting: 1000.0,
            horizon_scale: 3.0,
        });
        app.insert_resource(portal);
        app.insert_resource(queries);
        let surface = app
            .world_mut()
            .spawn((
                LiquidSurface,
                bounds,
                LiquidOwnerChunk {
                    chunk_x: owner.0,
                    chunk_y: owner.1,
                },
                Visibility::Inherited,
            ))
            .id();
        app.world_mut().spawn((WorldCamera, gt, proj));
        app.world_mut()
            .run_system_once(cull_liquid_surfaces)
            .expect("the liquid cull runs");
        *app.world()
            .entity(surface)
            .get::<Visibility>()
            .expect("visibility")
    }

    /// The sort-table cull's ADT liquid layers (`0x7935a0`) on one surface through the real
    /// system: `eye` and `look` in WoW axes, the owner chunk, the facet map, the query tables and
    /// the portal view state.
    #[allow(clippy::too_many_arguments)] // one test rig's whole input set
    fn cull_one(
        eye: [f32; 3],
        look: [f32; 3],
        bounds: LiquidBounds,
        owner: (u32, u32),
        facets: Option<&FacetMap>,
        volumes: Vec<VolumeDef>,
        occluders: Vec<WorldOccluderDef>,
        portal: SortPortalView,
    ) -> Visibility {
        let (queries, gt, proj) = queries_at(eye, look, volumes, occluders, &portal, facets);
        cull_built(queries, gt, proj, bounds, owner, portal)
    }

    fn liquid_box(x: f32, z: f32) -> LiquidBounds {
        let lo = Vec3::new(x, -10.0, z);
        let hi = Vec3::new(x + 10.0, 10.0, z + 10.0);
        let center = (lo + hi) * 0.5;
        LiquidBounds {
            lo,
            hi,
            center,
            radius: (hi - center).length(),
        }
    }

    /// The sort-table cull of an ADT liquid layer (`0x7935a0`): its box against the frustum
    /// (`0x7936f8`), the buffer box query (`0x793707`) and the volumes query on its sphere
    /// (`0x79371b`); a sealed sort table (`0x79aa67`) draws none, an empty volume list occludes
    /// nothing.
    #[test]
    fn the_liquid_cull_tests_the_frustum_the_buffer_box_and_the_volumes() {
        let map = flat_map(-50.0);
        let owner = (511, 509);
        let eye = [-1.0, 0.0, 0.0];
        let look = [1.0, 0.0, 0.0];
        let default_portal = SortPortalView::default();
        assert_eq!(
            cull_one(
                eye,
                look,
                liquid_box(70.0, 0.0),
                owner,
                Some(&map),
                Vec::new(),
                Vec::new(),
                default_portal
            ),
            Visibility::Inherited,
            "empty volumes and buffer: drawn"
        );
        assert_eq!(
            cull_one(
                eye,
                look,
                liquid_box(-80.0, 0.0),
                owner,
                Some(&map),
                Vec::new(),
                Vec::new(),
                default_portal
            ),
            Visibility::Hidden,
            "behind the camera: frustum rejects"
        );
        assert_eq!(
            cull_one(
                eye,
                look,
                liquid_box(70.0, 0.0),
                owner,
                Some(&map),
                Vec::new(),
                vec![side_wall(0, 60.0, 50.0)],
                default_portal
            ),
            Visibility::Hidden,
            "a low layer behind a ridge: buffer rejects"
        );
        assert_eq!(
            cull_one(
                eye,
                look,
                liquid_box(70.0, 60.0),
                owner,
                Some(&map),
                Vec::new(),
                vec![side_wall(0, 60.0, 50.0)],
                default_portal
            ),
            Visibility::Inherited,
            "a layer above the ridge clears it"
        );
        assert_eq!(
            cull_one(
                eye,
                look,
                liquid_box(70.0, 0.0),
                owner,
                Some(&map),
                vec![big_wall(0, 60.0)],
                Vec::new(),
                default_portal
            ),
            Visibility::Hidden,
            "a layer behind a volume: volumes reject"
        );
        let sealed = SortPortalView {
            inside: true,
            view_depth: -1.0,
            rect: [0.0; 4],
        };
        assert_eq!(
            cull_one(
                eye,
                look,
                liquid_box(70.0, 0.0),
                owner,
                Some(&map),
                Vec::new(),
                Vec::new(),
                sealed
            ),
            Visibility::Hidden,
            "a cleared sort table draws no liquid"
        );
        let doorway = SortPortalView {
            inside: true,
            view_depth: 0.0,
            rect: [0.25, 0.25, 0.75, 0.75],
        };
        assert_eq!(
            cull_one(
                eye,
                look,
                liquid_box(70.0, 60.0),
                owner,
                Some(&map),
                Vec::new(),
                Vec::new(),
                doorway
            ),
            Visibility::Hidden,
            "outside the portal view rect: the narrowed frustum rejects"
        );
    }

    /// `0x7c5b20` runs on every chunk passing the frustum rect (`0x7d6ce1`), independent of
    /// `0x7c3e70`'s terrain-box frustum (`0x7c3e7e`): a loaded chunk whose terrain box is far
    /// below the frustum but whose liquid layer is in view has its layer bucketed and drawn.
    #[test]
    fn a_liquid_layer_of_a_chunk_whose_terrain_box_is_outside_the_frustum_is_drawn() {
        let chunk = chunk_with_liquids(-500.0, &[20.0]);
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoHull);
        let portal = SortPortalView::default();
        let bounds = layer_bounds(&map, 511, 509, 20.0);
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            Vec::new(),
            Vec::new(),
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            None,
            "the terrain box fails 0x7c3e7e and the chunk is not gathered"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            Some(2),
            "0x7c5b20 buckets the layer on its own liquid bounds and layer-box tests"
        );
        assert_eq!(
            cull_built(queries, gt, proj, bounds, (511, 509), portal),
            Visibility::Inherited,
            "the layer is in view: the liquid is drawn despite its chunk's terrain box being outside"
        );
    }

    /// `0x7c5b20`'s layer box test and near-corner bucket (`0x7c5bdf`, `0x7c5b4d`, `0x7c5bec`-
    /// `0x7c5c23`) from a camera pitched down onto the water: the chunk's terrain box far below
    /// the view is not gathered, the layer box is in the pitched frustum and is drawn at the
    /// bucket the horizontal facing plane gives.
    #[test]
    fn a_liquid_layer_is_drawn_when_the_camera_pitches_down_onto_it() {
        let chunk = chunk_with_liquids(-500.0, &[5.0]);
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoHull);
        let portal = SortPortalView::default();
        let bounds = layer_bounds(&map, 511, 509, 5.0);
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 30.0],
            [67.0, 0.0, 5.0],
            Vec::new(),
            Vec::new(),
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            None,
            "the terrain box is far below the pitched frustum and is not gathered"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            Some(2),
            "the layer box is inside the pitched view; the horizontal facing plane gives bucket 2"
        );
        assert_eq!(
            cull_built(queries, gt, proj, bounds, (511, 509), portal),
            Visibility::Inherited,
            "pitched down onto the water: the layer is drawn"
        );
    }

    /// `0x7c5b20`'s liquid-bounds and layer-box tests (`0x7c5b3d`, `0x7c5bdf`) hide a chunk's
    /// liquid though `0x7c3e70` gathered its terrain box: the surface's own box is inside the sort
    /// frustum, so only the walk's liquid gate can drop it.
    #[test]
    fn a_chunk_whose_liquid_box_is_outside_the_frustum_is_hidden() {
        let chunk = chunk_with_liquids(0.0, &[-500.0]);
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoHull);
        let portal = SortPortalView::default();
        let bounds = layer_bounds(&map, 511, 509, 20.0);
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            Vec::new(),
            Vec::new(),
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            Some(2),
            "the terrain box is in view and was gathered"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            None,
            "the layer box at z -500 fails 0x7c5b3d/0x7c5bdf: it is in no bucket"
        );
        assert_eq!(
            cull_built(queries, gt, proj, bounds, (511, 509), portal),
            Visibility::Hidden,
            "an unbucketed layer is drawn by no sort-table bucket"
        );
    }

    /// At a fixed camera the layer's bucket is the one `0x7c5b20` computes with the gather's own
    /// arithmetic (`0x792df0`, the near-corner vertex `0xcd8f38` at `0x7c5b4d`): the chunk's
    /// terrain box and layer both at x 66.7..100 from an eye at x = -1 facing +x give bucket 2,
    /// and the layer reads bucket 2's heights: an occluder segment 31 yd off fills bucket 0, so
    /// bucket 0's snapshot does not hold it and bucket 2's does, hiding the layer.
    #[test]
    fn a_liquid_layer_reads_the_bucket_it_is_linked_into_at_a_fixed_camera() {
        let map = flat_map(-50.0);
        let bounds = layer_bounds(&map, 511, 509, 5.0);
        let portal = SortPortalView::default();
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            Vec::new(),
            vec![WorldOccluderDef {
                map_id: 0,
                depth: 0.0,
                verts: leak_verts(&[[30.0, -20.0, 20.0], [30.0, 20.0, 20.0]]),
            }],
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            Some(2),
            "the gather buckets the chunk's near corner into bucket 2"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            Some(2),
            "0x7c5b20 buckets the layer with the same near-corner arithmetic"
        );
        assert!(
            !queries.buffer_box_occludes_in_bucket(bounds.lo, bounds.hi, 0, 0),
            "bucket 0 is culled before its own fill"
        );
        assert!(
            queries.buffer_box_occludes_in_bucket(bounds.lo, bounds.hi, 0, 2),
            "bucket 2's snapshot holds the wall filled at bucket 0"
        );
        assert_eq!(
            cull_built(queries, gt, proj, bounds, (511, 509), portal),
            Visibility::Hidden,
            "the layer reads bucket 2's heights and the wall hides it"
        );
    }

    /// `0x7c5b20`'s liquid-bounds test (`0x7c5b3d`, built by `0x7c5530` from the layers' stored
    /// `+0x28`/`+0x2c`) reads the stored height range, never the vertex heights: a layer whose
    /// vertices sit at 0 but whose stored range is -500 is in no bucket, though its terrain box
    /// was gathered, so its surface is hidden.
    #[test]
    fn a_liquid_layer_is_bucketed_by_its_stored_height_range() {
        let mut chunk = chunk_mesh(15, 13, vec![0.0; 145]);
        chunk.liquid_grids = vec![benilla_formats::ChunkLiquidGrid {
            kind: 1,
            min_height: -500.0,
            max_height: -500.0,
            cells: Some([0; 64]),
            x_offset: 0,
            y_offset: 0,
            width: 8,
            height: 8,
            exists: Vec::new(),
            heights: vec![0.0; 81],
        }];
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoHull);
        let portal = SortPortalView::default();
        let bounds = layer_bounds(&map, 511, 509, 0.0);
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            Vec::new(),
            Vec::new(),
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            Some(2),
            "the terrain box is in view and was gathered"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            None,
            "0x7c5b3d/0x7c5bdf test the stored range at -500, not the vertex heights at 0"
        );
        assert_eq!(
            cull_built(queries, gt, proj, bounds, (511, 509), portal),
            Visibility::Hidden,
            "an unbucketed layer is drawn by no sort-table bucket"
        );
    }
}
