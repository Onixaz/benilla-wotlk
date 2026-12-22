//! Distant low-detail terrain (WDL): the map's coarse horizon heightmap streamed around the view
//! beyond the ADT ring, drawn unlit under a fog pair of its own that saturates it to the flat
//! scene-fog colour. The parse and mesh are `benilla_formats::wdl`; the reference's backdrop law
//! that partitions it from the detailed world is `wdl.wgsl`'s header.

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::camera::primitives::Frustum;
use bevy::camera::{CameraProjection, PerspectiveProjection};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::ExtendedMaterial;
use bevy::prelude::*;

use crate::view::WorldCamera;
use crate::world_map::CurrentMap;
use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_assets::materials::{WdlExt, WdlMaterial};
use benilla_assets::LockRecover;
use benilla_assets::MapCatalogRes;
use benilla_assets::{AssetSet, RenderConfig, WorldAssets};
use benilla_formats::WdlFile;

// The ring is the reference's horizon walk (`0x7cc0b0`), `scale × farclip × 0.03` chunks around
// the focus plus two tiles; the shader keeps it a backdrop (near plane at `farclip − 33`, depth
// behind the detailed world) and ends it at the horizon's far plane, `scale × farclip`.

/// New WDL tiles built per frame (545 vertices each), so a whole ring does not hitch a zone load.
const WDL_LOADS_PER_FRAME: usize = 8;

/// Loads the map's `.wdl` and a shared material at startup, then streams the ring around the view.
pub(crate) struct WdlPlugin;

impl Plugin for WdlPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(MaterialPlugin::<WdlMaterial>::default())
            .add_systems(Startup, setup_wdl.after(AssetSet::Open))
            // The ring follows the world's lifecycle: it spawns only while a world is live.
            .add_systems(
                Update,
                stream_wdl
                    .run_if(crate::schedule::world_is_live)
                    // The world at the camera (`0x7831a0` at `0x4faadf`).
                    .in_set(crate::schedule::WorldWork::Update),
            )
            .add_systems(
                Update,
                release_wdl_ring
                    .run_if(crate::schedule::world_left)
                    // A world left, released in the poll's turn (the game's destroy at `0x406510`).
                    .in_set(crate::schedule::WorldWork::Net),
            )
            .init_resource::<crate::occlusion::OcclusionQueries>()
            .init_resource::<crate::occlusion::WorldLowDetail>()
            // The horizon's area cull (`0x791980` at `0x79a84b`), after the sort table's buckets,
            // before the views' fill reads it.
            .add_systems(
                PostUpdate,
                cull_horizon_areas
                    .in_set(crate::schedule::WorldWork::Scene)
                    .after(crate::schedule::SceneQueries)
                    // The camera's propagated frame, which the pose's hides come ahead of too.
                    .after(bevy::transform::TransformSystems::Propagate)
                    // The scene's draws (`0x821a20` at `0x79ac13`) come after its culls.
                    .before(crate::billboard::BillboardPlace)
                    .before(crate::scene_draw::ViewFill),
            );
    }
}

/// The parsed WDL, the shared ring material (it reads the global light buffer) and the spawned
/// ring tiles.
#[derive(Resource)]
pub(crate) struct WdlStreamer {
    wdl: WdlFile,
    /// The `mapId` of the loaded `wdl`; a cross-map teleport reloads it.
    map_id: u32,
    material: Handle<WdlMaterial>,
    loaded: HashMap<(u32, u32), Entity>,
}

impl WdlStreamer {
    /// The drawn WDL height (raw WoW `z`) under a Bevy-space position, exact to the mesh: the far
    /// leg of the flare occlusion march (`sun::follow::FlareGate`). `None` off the map or over
    /// unauthored ocean.
    pub(crate) fn height_under(&self, bevy_pos: Vec3) -> Option<f32> {
        let wow = bevy_to_wow(bevy_pos);
        self.wdl.height_at(wow[0], wow[1])
    }
}

/// Marks a spawned WDL tile.
#[derive(Component)]
pub(crate) struct WdlTile;

/// A low-detail area's cull box and sphere in WoW axes (`0x7cc310`'s load): the tile's fixed
/// 533.333 yd square from the lowest to the highest of its 545 heights, and the sphere about
/// that box (centre and half-diagonal).
#[derive(Component, Clone, Copy, Debug)]
struct WdlAreaBounds {
    lo: Vec3,
    hi: Vec3,
    center: Vec3,
    radius: f32,
}

impl WdlAreaBounds {
    /// The box and sphere of tile `(tile_x, tile_y)` over its 545 heights (`0x7cc310`): top-left
    /// `(17066.666 − tile_y·16·33.333332, 17066.666 − tile_x·16·33.333332)`, one 533.33331 yd
    /// square south-east of it, the height range as z.
    fn of(tile_x: u32, tile_y: u32, positions: &[[f32; 3]]) -> Self {
        let (mut zlo, mut zhi) = (f32::MAX, -f32::MAX);
        for p in positions {
            zlo = zlo.min(p[2]);
            zhi = zhi.max(p[2]);
        }
        let top = 17066.666_f32 - (tile_y * 16) as f32 * 33.333_332_f32;
        let left = (tile_x * 16) as f32 * -33.333_332_f32 + 17066.666_f32;
        let lo = Vec3::new(top - 533.333_3_f32, left - 533.333_3_f32, zlo);
        let hi = Vec3::new(top, left, zhi);
        let center = (lo + hi) * 0.5;
        let radius = (hi - center).length();
        Self {
            lo,
            hi,
            center,
            radius,
        }
    }
}

/// The horizon's own projection (`0x791170`: the camera's vertical fov and aspect, near
/// `farclip − 50`, far `scale × farclip`), narrowed to the sort table's portal-view rect indoors
/// (`0x790e20`), as the sort-table cull's own frustum is.
fn horizon_frustum(
    camera: &GlobalTransform,
    projection: &Projection,
    view: &crate::view::ViewDistance,
    sort: &crate::wmo_portal::SortPortalView,
) -> Option<Frustum> {
    let Projection::Perspective(p) = projection else {
        return None;
    };
    let near = view.farclip - 50.0;
    let horizon = PerspectiveProjection {
        fov: p.fov,
        aspect_ratio: p.aspect_ratio,
        near,
        far: view.horizon_far(),
        near_clip_plane: Vec4::new(0.0, 0.0, -1.0, -near),
    };
    let clip = horizon.get_clip_from_view() * camera.to_matrix().inverse();
    Some(
        crate::exterior_cull::narrowed_to_portal(&clip, sort)
            .unwrap_or_else(|| Frustum::from_clip_from_world(&clip)),
    )
}

/// The far horizon's area cull (`0x791980` -> `0x7cc0b0`), after the sort table's buckets: when
/// the low-detail enable bit is clear (`0x791989`) it returns without a horizon and draws no far
/// tile; otherwise each low-detail area passes its box against the horizon frustum (`0x7cc1ca`),
/// the volume query on its sphere (`0x7cc1da`), then, when farclip is past 300, the box buffer
/// query on the finished heights with flags `0x28` (`0x7cc1fc`-`0x7cc1ff`, only bit `0x8` read
/// at `0x78fe22`); a cleared sort table (`0x79aa67`) draws none.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn cull_horizon_areas(
    camera: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    distance: Res<crate::view::ViewDistance>,
    sort_portal: Res<crate::wmo_portal::SortPortalView>,
    low_detail: Res<crate::occlusion::WorldLowDetail>,
    occlusion: Res<crate::occlusion::OcclusionQueries>,
    mut tiles: Query<
        (&WdlAreaBounds, &mut Visibility),
        (
            With<WdlTile>,
            Without<crate::liquid::LiquidSurface>,
            Without<crate::billboard::BillboardCard>,
            Without<crate::particles::ChildDraw>,
        ),
    >,
) {
    if !low_detail.0 {
        for (_, mut vis) in &mut tiles {
            vis.set_if_neq(Visibility::Hidden);
        }
        return;
    }
    let Ok((cam, proj)) = camera.single() else {
        return;
    };
    let cull = crate::scene_list::SceneCull::of_camera_with_sort(
        cam,
        proj,
        distance.farclip,
        &sort_portal,
    );
    if !cull.sort_cull_runs() {
        for (_, mut vis) in &mut tiles {
            vis.set_if_neq(Visibility::Hidden);
        }
        return;
    }
    let Some(frustum) = horizon_frustum(cam, proj, &distance, &sort_portal) else {
        return;
    };
    let eye = cam.translation();
    let forward: Vec3 = cam.forward().into();
    let farclip = distance.horizon_far();
    for (bounds, mut vis) in &mut tiles {
        let admitted =
            crate::scene_list::keeps_wow_box(&frustum, eye, forward, farclip, bounds.lo, bounds.hi)
                && !occlusion.volumes_occlude(bounds.center, bounds.radius)
                && !(distance.farclip > 300.0
                    && occlusion.buffer_box_occludes(bounds.lo, bounds.hi, 0x28));
        vis.set_if_neq(if admitted {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}

fn setup_wdl(
    mut commands: Commands,
    config: Option<Res<RenderConfig>>,
    world_assets: Option<ResMut<WorldAssets>>,
    mut materials: ResMut<Assets<WdlMaterial>>,
) {
    let (Some(_config), Some(world_assets)) = (config, world_assets) else {
        return; // no client data → no terrain at all, so no WDL
    };
    // Azeroth (Eastern Kingdoms), matching `world_map`'s `DEFAULT_MAP_ID`.
    let wdl = match WdlFile::load(&mut world_assets.chain.lock_recover(), "Azeroth") {
        Ok(w) => {
            info!(
                "WDL: Azeroth.wdl loaded ({} distant tiles)",
                w.present_count()
            );
            w
        }
        Err(e) => {
            warn!("WDL unavailable, no distant terrain: {e:#}");
            return;
        }
    };
    // Reads the shared global light, whose fog `build_light_data` packs before the first draw.
    // Opaque: depth-LEQUAL with depth write and no blend, as the reference draws it.
    let material = materials.add(ExtendedMaterial {
        base: StandardMaterial {
            base_color: Color::WHITE,
            unlit: true,
            cull_mode: None,
            ..default()
        },
        extension: WdlExt {
            light_buf: world_assets.shared_light.clone(),
        },
    });
    commands.insert_resource(WdlStreamer {
        wdl,
        map_id: 0,
        material,
        loaded: HashMap::new(),
    });
}

fn stream_wdl(
    mut commands: Commands,
    streamer: Option<ResMut<WdlStreamer>>,
    assets: Option<ResMut<WorldAssets>>,
    focus: Res<crate::terrain_stream::ViewFocus>,
    view: Res<crate::view::ViewDistance>,
    camera: Query<&Transform, With<WorldCamera>>,
    current_map: Option<Res<CurrentMap>>,
    map_catalog: Option<Res<MapCatalogRes>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut settled: Local<Option<(u32, i32, i32, i32)>>,
) {
    // All four are absent without client data. `Option`, not `Res`: a missing `Res` fails
    // validation, which panics the client, and a build run from the wrong folder gets here.
    let (Some(mut streamer), Some(assets), Some(current_map), Some(map_catalog)) =
        (streamer, assets, current_map, map_catalog)
    else {
        return;
    };
    // The focus's map: the picked character's during world entry, so the ring is never built for
    // the map being left.
    let map_id = focus.map(Some(current_map.0));

    // Cross-map teleport: reload the new map's `.wdl` and drop the old ring.
    if map_id != streamer.map_id {
        *settled = None;
        if let Some(dir) = map_catalog.0.directory(map_id) {
            match WdlFile::load(&mut assets.chain.lock_recover(), dir) {
                Ok(wdl) => {
                    for (_, e) in streamer.loaded.drain() {
                        commands.entity(e).despawn();
                    }
                    streamer.wdl = wdl;
                    streamer.map_id = map_id;
                }
                // No `.wdl` for this map (instances often lack one): clear the ring.
                Err(_) => {
                    for (_, e) in streamer.loaded.drain() {
                        commands.entity(e).despawn();
                    }
                    streamer.map_id = map_id;
                }
            }
        }
    }

    // The detailed streamer's own view focus.
    let center = focus.resolve(camera.single().ok().map(|c| c.translation));
    let walk_chunks = view.horizon_walk_chunks();
    let key = (
        map_id,
        (center[0] * 0.25).floor() as i32,
        (center[1] * 0.25).floor() as i32,
        walk_chunks,
    );
    if *settled == Some(key) {
        return;
    }
    // The full walk, the camera's own tile included (at a low view distance it is the near
    // horizon); the shader's near plane bounds the band, never the streamed set.
    let desired = streamer
        .wdl
        .tiles_in_walk(center[0], center[1], walk_chunks);

    let stale: Vec<(u32, u32)> = streamer
        .loaded
        .keys()
        .filter(|c| !desired.contains(c))
        .copied()
        .collect();
    for coords in stale {
        if let Some(e) = streamer.loaded.remove(&coords) {
            commands.entity(e).despawn();
        }
    }

    // Nearest first, so the near horizon fills before the far one at the paced build rate.
    let own = benilla_formats::world_to_tile(center[0], center[1]);
    let mut missing: Vec<(u32, u32)> = desired
        .into_iter()
        .filter(|c| !streamer.loaded.contains_key(c))
        .collect();
    if missing.is_empty() {
        *settled = Some(key);
        return;
    }
    missing.sort_by_key(|&(tx, ty)| tx.abs_diff(own.0).max(ty.abs_diff(own.1)));
    missing.truncate(WDL_LOADS_PER_FRAME);
    for coords in missing {
        let Some(tile) = streamer.wdl.tile_mesh(coords.0, coords.1) else {
            continue;
        };
        let bounds = WdlAreaBounds::of(coords.0, coords.1, &tile.positions);
        let positions: Vec<[f32; 3]> = tile
            .positions
            .iter()
            .map(|p| wow_to_bevy(*p).to_array())
            .collect();
        // A constant normal and zero UV satisfy the `StandardMaterial` pipeline; the shader reads
        // neither.
        let n = positions.len();
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 1.0, 0.0]; n]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0, 0.0]; n]);
        mesh.insert_indices(Indices::U32(tile.indices));
        let e = commands
            .spawn((
                Mesh3d(meshes.add(mesh)),
                MeshMaterial3d(streamer.material.clone()),
                Transform::IDENTITY,
                WdlTile,
                bounds,
                // Exterior scene: the reference's far walk shares the per-window populate, so a
                // sealed room hides the horizon (`crate::exterior_cull`). One ring tile is one
                // object, the reference's far-tier granularity.
                crate::exterior_cull::ExteriorScene,
            ))
            .id();
        streamer.loaded.insert(coords, e);
    }
}

/// Leaving the world drops the ring; the parsed `.wdl` stays for `height_under`.
fn release_wdl_ring(mut commands: Commands, streamer: Option<ResMut<WdlStreamer>>) {
    let Some(mut streamer) = streamer else { return };
    for (_, e) in streamer.loaded.drain() {
        commands.entity(e).despawn();
    }
}

/// The backdrop law lives in the shader, so it is checked there: a shared clip plane or a dropped
/// frag-depth write reopens a seam visible only at a ridge crest on a fogged horizon.
#[test]
fn the_far_band_stays_a_depth_pushed_backdrop() {
    let src = benilla_assets::materials::WDL_WGSL;
    assert!(
        src.contains("const WDL_OVERLAP: f32 = 33.0;"),
        "wdl.wgsl: the far band's 33 yd overlap into the wall is gone — the coarse-vs-fine seam \
         reopens as a hole at the horizon (the reference's far-band near plane)"
    );
    assert!(
        src.contains("out.depth = depth;") && src.contains("view_z_to_depth_ndc(-farclip)"),
        "wdl.wgsl: the far band no longer clamps its depth behind the far-clip wall — its overlap \
         now pokes THROUGH the detailed terrain (the reference's compressed far-band depth range)"
    );
}

/// The band ends where the reference's horizon projection does, `scale × farclip`, read from the
/// shared light's row 20.
#[test]
fn the_far_band_ends_at_the_horizon_far_plane() {
    let src = benilla_assets::materials::WDL_WGSL;
    assert!(
        src.contains("let horizon_far = w.point_count.y;") && src.contains("eye_z > horizon_far"),
        "wdl.wgsl: the far band no longer stops at the horizon's far plane (`0x791170`)"
    );
    assert!(
        src.contains("_rows_6_19: array<vec4<f32>, 14>,"),
        "wdl.wgsl: the light mirror no longer reaches row 20, so the horizon far reads garbage"
    );
}

/// The reference's far-band emitter submits its own fog pair, start 0 and end 1.0, so the hull is
/// the flat fog colour at every distance. Under the scene fog the 33 yd overlap shows as a pale
/// band at low view distances.
#[test]
fn the_far_band_is_a_fog_hull_not_a_fogged_surface() {
    let src = benilla_assets::materials::WDL_WGSL;
    assert!(
        src.contains("rgb = w.fog_color.xyz;"),
        "wdl.wgsl: the hull no longer paints the flat fog colour (the reference's own start-0 / \
         end-1.0 fog pair, saturated beyond one yard)"
    );
    assert!(
        !src.contains("w.fog_params.x") && !src.contains("w.fog_params.y"),
        "wdl.wgsl: the hull reads the SCENE fog distances again — the 33 yd overlap goes partly \
         white at low view distances"
    );
}

#[cfg(test)]
mod horizon_tests {
    use super::*;
    use crate::occlusion::{OcclusionFrame, OcclusionQueries, VolumeDef, WorldOccluderDef};

    fn bounds_of(x0: f32, x1: f32, y0: f32, y1: f32, z0: f32, z1: f32) -> WdlAreaBounds {
        let lo = Vec3::new(x0, y0, z0);
        let hi = Vec3::new(x1, y1, z1);
        let center = (lo + hi) * 0.5;
        WdlAreaBounds {
            lo,
            hi,
            center,
            radius: (hi - center).length(),
        }
    }

    fn open() -> crate::wmo_portal::SortPortalView {
        crate::wmo_portal::SortPortalView::default()
    }

    fn closed() -> crate::wmo_portal::SortPortalView {
        crate::wmo_portal::SortPortalView {
            inside: true,
            view_depth: -1.0,
            rect: [0.0; 4],
        }
    }

    fn wall(verts: Vec<[f32; 3]>) -> VolumeDef {
        VolumeDef {
            map_id: 0,
            flags: 0,
            verts: Box::leak(verts.into_boxed_slice()),
        }
    }

    fn occluder(verts: Vec<[f32; 3]>) -> WorldOccluderDef {
        WorldOccluderDef {
            map_id: 0,
            depth: 0.0,
            verts: Box::leak(verts.into_boxed_slice()),
        }
    }

    /// The horizon area cull (`0x791980` -> `0x7cc0b0`) on one tile through the real system:
    /// `eye` and `look` in WoW axes, its `farclip` and `horizon_scale`, the query tables and the
    /// portal view, with the low-detail bit on.
    #[allow(clippy::too_many_arguments)] // one test rig's inputs
    fn cull_one(
        eye: [f32; 3],
        look: [f32; 3],
        farclip: f32,
        horizon_scale: f32,
        bounds: WdlAreaBounds,
        volumes: Vec<VolumeDef>,
        occluders: Vec<WorldOccluderDef>,
        portal: crate::wmo_portal::SortPortalView,
    ) -> Visibility {
        cull_one_with_low_detail(
            eye,
            look,
            farclip,
            horizon_scale,
            bounds,
            volumes,
            occluders,
            portal,
            true,
        )
    }

    /// [`cull_one`] with the low-detail enable bit set to `low_detail` (`0xcd774c` bit
    /// `0x4000000`).
    #[allow(clippy::too_many_arguments)] // one test rig's inputs
    fn cull_one_with_low_detail(
        eye: [f32; 3],
        look: [f32; 3],
        farclip: f32,
        horizon_scale: f32,
        bounds: WdlAreaBounds,
        volumes: Vec<VolumeDef>,
        occluders: Vec<WorldOccluderDef>,
        portal: crate::wmo_portal::SortPortalView,
        low_detail: bool,
    ) -> Visibility {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.insert_resource(crate::view::ViewDistance {
            farclip,
            setting: farclip,
            nearclip: 0.1,
            horizon_scale,
        });
        app.insert_resource(portal);
        app.insert_resource(crate::occlusion::WorldLowDetail(low_detail));
        let t =
            Transform::from_translation(wow_to_bevy(eye)).looking_to(wow_to_bevy(look), Vec3::Y);
        let gt = GlobalTransform::from(t);
        let proj = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let mut frame = OcclusionFrame::new(&gt, &proj, farclip, 0).expect("a perspective frame");
        frame.set_sort_portal(&portal);
        let mut queries = OcclusionQueries::default();
        queries.set_tables(
            Box::leak(volumes.into_boxed_slice()),
            Box::leak(occluders.into_boxed_slice()),
        );
        queries.build(&frame, None, None, true);
        app.insert_resource(queries);
        let tile = app
            .world_mut()
            .spawn((WdlTile, bounds, Visibility::Inherited))
            .id();
        app.world_mut().spawn((WorldCamera, gt, proj));
        app.world_mut()
            .run_system_once(cull_horizon_areas)
            .expect("the horizon cull runs");
        *app.world()
            .entity(tile)
            .get::<Visibility>()
            .expect("visibility")
    }

    /// The low-detail enable bit (`0xcd774c` bit `0x4000000`, on at boot at `0x780f5b`) gates the
    /// horizon cull: `0x791980` returns early when it is clear (`0x791989`), so no far tile is
    /// drawn. `showLowDetail` (`0x77f820`) toggles it.
    #[test]
    fn the_low_detail_bit_gates_the_horizon_cull() {
        let kept = bounds_of(400.0, 500.0, -50.0, 50.0, 0.0, 10.0);
        assert_eq!(
            cull_one_with_low_detail(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                kept,
                Vec::new(),
                Vec::new(),
                open(),
                true
            ),
            Visibility::Inherited,
            "low detail on: the tile inside the horizon frustum is drawn"
        );
        assert_eq!(
            cull_one_with_low_detail(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                kept,
                Vec::new(),
                Vec::new(),
                open(),
                false
            ),
            Visibility::Hidden,
            "low detail off: the horizon cull returns early and hides every tile"
        );
    }

    /// The low-detail area's box and sphere (`0x7cc310`): the tile's fixed square and the height
    /// range of its 545 vertices.
    #[test]
    fn a_wdl_areas_box_and_sphere_are_built_from_its_heights() {
        let mut positions = vec![[0.0f32; 3]; 545];
        positions[0][2] = -10.0;
        positions[544][2] = 100.0;
        let b = WdlAreaBounds::of(5, 7, &positions);
        let top = 17066.666_f32 - (7u32 * 16) as f32 * 33.333_332_f32;
        let left = (5u32 * 16) as f32 * -33.333_332_f32 + 17066.666_f32;
        assert_eq!(b.hi.x, top);
        assert_eq!(b.hi.y, left);
        assert_eq!(b.lo.x, top - 533.333_3_f32);
        assert_eq!(b.lo.y, left - 533.333_3_f32);
        assert_eq!((b.lo.z, b.hi.z), (-10.0, 100.0));
        let center = (b.lo + b.hi) * 0.5;
        assert_eq!(b.center, center);
        assert_eq!(b.radius, (b.hi - center).length());
    }

    /// The far horizon's area cull (`0x791980` -> `0x7cc0b0`): the horizon frustum (`0x7cc1ca`,
    /// near `farclip − 50`, far `scale × farclip`, narrowed to the portal view), the volumes
    /// query (`0x7cc1da`), the box buffer query on the finished heights only with farclip past
    /// 300 (`0x7cc1ff`) and a cleared sort table (`0x79aa67`) drawing none.
    #[test]
    fn the_horizon_cull_tests_the_horizon_frustum_the_volumes_and_the_finished_buffer() {
        // farclip 350, scale 4: horizon near 300, far 1400.
        let kept = bounds_of(400.0, 500.0, -50.0, 50.0, 0.0, 10.0);
        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                kept,
                Vec::new(),
                Vec::new(),
                open()
            ),
            Visibility::Inherited,
            "empty volumes and buffer, inside the horizon frustum: drawn"
        );

        let near = bounds_of(150.0, 200.0, -20.0, 20.0, 0.0, 10.0);
        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                near,
                Vec::new(),
                Vec::new(),
                open()
            ),
            Visibility::Hidden,
            "in front of farclip − 50: the horizon near plane rejects it"
        );

        let far = bounds_of(1500.0, 1600.0, -50.0, 50.0, 0.0, 10.0);
        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                far,
                Vec::new(),
                Vec::new(),
                open()
            ),
            Visibility::Hidden,
            "past scale × farclip: the horizon far plane rejects it"
        );

        let side = bounds_of(400.0, 500.0, 600.0, 700.0, 0.0, 10.0);
        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                side,
                Vec::new(),
                Vec::new(),
                open()
            ),
            Visibility::Hidden,
            "outside the side planes: the horizon frustum rejects it"
        );

        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                kept,
                vec![wall(vec![
                    [350.0, -200.0, -300.0],
                    [350.0, 432.0, -300.0],
                    [350.0, 432.0, 300.0],
                    [350.0, -200.0, 300.0],
                ])],
                Vec::new(),
                open()
            ),
            Visibility::Hidden,
            "behind a volume: the volume query rejects it"
        );

        let ridge = || occluder(vec![[60.0, -100.0, 50.0], [60.0, 100.0, 50.0]]);
        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                kept,
                Vec::new(),
                vec![ridge()],
                open()
            ),
            Visibility::Hidden,
            "below the finished buffer with farclip past 300: the box buffer query rejects it"
        );
        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                300.0,
                4.0,
                kept,
                Vec::new(),
                vec![ridge()],
                open()
            ),
            Visibility::Inherited,
            "farclip at or below 300 skips the box buffer query"
        );

        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                kept,
                Vec::new(),
                Vec::new(),
                closed()
            ),
            Visibility::Hidden,
            "a cleared sort table draws no horizon"
        );

        let doorway = crate::wmo_portal::SortPortalView {
            inside: true,
            view_depth: 0.0,
            rect: [0.5, 0.0, 1.0, 1.0],
        };
        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                bounds_of(400.0, 500.0, -100.0, -50.0, 0.0, 10.0),
                Vec::new(),
                Vec::new(),
                crate::wmo_portal::SortPortalView {
                    inside: true,
                    view_depth: 0.0,
                    rect: [0.5, 0.0, 1.0, 1.0],
                }
            ),
            Visibility::Inherited,
            "inside the portal view rect: drawn"
        );
        assert_eq!(
            cull_one(
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                350.0,
                4.0,
                bounds_of(400.0, 500.0, 50.0, 100.0, 0.0, 10.0),
                Vec::new(),
                Vec::new(),
                doorway
            ),
            Visibility::Hidden,
            "outside the portal view rect: the narrowed horizon frustum rejects it"
        );
    }
}
