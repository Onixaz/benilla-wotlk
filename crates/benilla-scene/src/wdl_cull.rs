//! The far horizon's area cull ([`cull_horizon_areas`]), whose tiles `benilla_world::wdl` streams.

use bevy::camera::primitives::Frustum;
use bevy::camera::{CameraProjection, PerspectiveProjection};
use bevy::prelude::*;

use benilla_world::billboard::BillboardCard;
use benilla_world::liquid::LiquidSurface;
use benilla_world::model_render::ModelVisSet;
use benilla_world::particles::ChildDraw;
use benilla_world::schedule::{SceneQueries, ViewFill, WorldWork};
use benilla_world::view::{ViewDistance, WorldCamera};
use benilla_world::wdl::{WdlAreaBounds, WdlTile};
use benilla_world::wmo_portal::SortPortalView;

use crate::exterior_cull::narrowed_to_portal;
use crate::occlusion::{OcclusionQueries, WorldLowDetail};
use crate::scene_list::{keeps_wow_box, SceneCull};

/// The horizon's own projection (`0x791170`: the camera's vertical fov and aspect, near
/// `farclip − 50`, far `scale × farclip`), narrowed to the sort table's portal-view rect indoors
/// (`0x790e20`), as the sort-table cull's own frustum is.
fn horizon_frustum(
    camera: &GlobalTransform,
    projection: &Projection,
    view: &ViewDistance,
    sort: &SortPortalView,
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
    Some(narrowed_to_portal(&clip, sort).unwrap_or_else(|| Frustum::from_clip_from_world(&clip)))
}

/// The far horizon's area cull (`0x791980` -> `0x7cc0b0`), after the sort table's buckets: when
/// the low-detail enable bit is clear (`0x791989`) it returns without a horizon and draws no far
/// tile; otherwise each low-detail area passes its box against the horizon frustum (`0x7cc1ca`),
/// the volume query on its sphere (`0x7cc1da`), then, when farclip is past 300, the box buffer
/// query on the finished heights with flags `0x28` (`0x7cc1fc`-`0x7cc1ff`, only bit `0x8` read
/// at `0x78fe22`); a cleared sort table (`0x79aa67`) draws none.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub fn cull_horizon_areas(
    camera: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    distance: Res<ViewDistance>,
    sort_portal: Res<SortPortalView>,
    low_detail: Res<WorldLowDetail>,
    occlusion: Res<OcclusionQueries>,
    mut tiles: Query<
        (&WdlAreaBounds, &mut Visibility),
        (
            With<WdlTile>,
            Without<LiquidSurface>,
            Without<BillboardCard>,
            Without<ChildDraw>,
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
    let cull = SceneCull::of_camera_with_sort(cam, proj, distance.farclip, &sort_portal);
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
        let admitted = keeps_wow_box(&frustum, eye, forward, farclip, bounds.lo, bounds.hi)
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

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<OcclusionQueries>()
        .init_resource::<WorldLowDetail>()
        // The horizon's area cull (`0x791980` at `0x79a84b`), after the sort table's buckets,
        // before the views' fill reads it.
        .add_systems(
            PostUpdate,
            cull_horizon_areas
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
    use crate::testkit::{big_wall, camera_at, projection, set_tables, side_wall};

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

    /// The horizon area cull (`0x791980` -> `0x7cc0b0`) on one tile through the real system:
    /// a camera at the origin looking along +x, its `farclip` and `horizon_scale`, the query tables,
    /// the portal view and the low-detail enable bit (`0xcd774c` bit `0x4000000`).
    fn cull_one(
        farclip: f32,
        horizon_scale: f32,
        bounds: WdlAreaBounds,
        volumes: Vec<VolumeDef>,
        occluders: Vec<WorldOccluderDef>,
        portal: SortPortalView,
        low_detail: bool,
    ) -> Visibility {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.insert_resource(ViewDistance {
            farclip,
            setting: farclip,
            horizon_scale,
        });
        app.insert_resource(portal);
        app.insert_resource(WorldLowDetail(low_detail));
        let gt = camera_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let proj = projection(std::f32::consts::FRAC_PI_2, 1.0, 0.1, 1000.0);
        let mut frame = OcclusionFrame::new(&gt, &proj, farclip, 0).expect("a perspective frame");
        frame.set_sort_portal(&portal);
        let mut queries = OcclusionQueries::default();
        set_tables(&mut queries, volumes, occluders);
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
            cull_one(
                350.0,
                4.0,
                kept,
                Vec::new(),
                Vec::new(),
                SortPortalView::default(),
                true
            ),
            Visibility::Inherited,
            "low detail on: the tile inside the horizon frustum is drawn"
        );
        assert_eq!(
            cull_one(
                350.0,
                4.0,
                kept,
                Vec::new(),
                Vec::new(),
                SortPortalView::default(),
                false
            ),
            Visibility::Hidden,
            "low detail off: the horizon cull returns early and hides every tile"
        );
    }

    /// The far horizon's area cull (`0x791980` -> `0x7cc0b0`): the horizon frustum (`0x7cc1ca`,
    /// near `farclip − 50`, far `scale × farclip`, narrowed to the portal view), the volumes
    /// query (`0x7cc1da`), the box buffer query on the finished heights only with farclip past
    /// 300 (`0x7cc1ff`) and a cleared sort table (`0x79aa67`) drawing none.
    #[test]
    fn the_horizon_cull_tests_the_horizon_frustum_the_volumes_and_the_finished_buffer() {
        let open = SortPortalView::default();
        let closed = SortPortalView {
            inside: true,
            view_depth: -1.0,
            rect: [0.0; 4],
        };
        // farclip 350, scale 4: horizon near 300, far 1400.
        let kept = bounds_of(400.0, 500.0, -50.0, 50.0, 0.0, 10.0);
        assert_eq!(
            cull_one(350.0, 4.0, kept, Vec::new(), Vec::new(), open, true),
            Visibility::Inherited,
            "empty volumes and buffer, inside the horizon frustum: drawn"
        );
        assert_eq!(
            cull_one(
                350.0,
                4.0,
                bounds_of(150.0, 200.0, -20.0, 20.0, 0.0, 10.0),
                Vec::new(),
                Vec::new(),
                open,
                true
            ),
            Visibility::Hidden,
            "in front of farclip − 50: the horizon near plane rejects it"
        );
        assert_eq!(
            cull_one(
                350.0,
                4.0,
                bounds_of(1500.0, 1600.0, -50.0, 50.0, 0.0, 10.0),
                Vec::new(),
                Vec::new(),
                open,
                true
            ),
            Visibility::Hidden,
            "past scale × farclip: the horizon far plane rejects it"
        );
        assert_eq!(
            cull_one(
                350.0,
                4.0,
                bounds_of(400.0, 500.0, 600.0, 700.0, 0.0, 10.0),
                Vec::new(),
                Vec::new(),
                open,
                true
            ),
            Visibility::Hidden,
            "outside the side planes: the horizon frustum rejects it"
        );
        assert_eq!(
            cull_one(
                350.0,
                4.0,
                kept,
                vec![big_wall(0, 350.0)],
                Vec::new(),
                open,
                true
            ),
            Visibility::Hidden,
            "behind a volume: the volume query rejects it"
        );
        assert_eq!(
            cull_one(
                350.0,
                4.0,
                kept,
                Vec::new(),
                vec![side_wall(0, 60.0, 50.0)],
                open,
                true
            ),
            Visibility::Hidden,
            "below the finished buffer with farclip past 300: the box buffer query rejects it"
        );
        assert_eq!(
            cull_one(
                300.0,
                4.0,
                kept,
                Vec::new(),
                vec![side_wall(0, 60.0, 50.0)],
                open,
                true
            ),
            Visibility::Inherited,
            "farclip at or below 300 skips the box buffer query"
        );
        assert_eq!(
            cull_one(350.0, 4.0, kept, Vec::new(), Vec::new(), closed, true),
            Visibility::Hidden,
            "a cleared sort table draws no horizon"
        );
        let doorway = SortPortalView {
            inside: true,
            view_depth: 0.0,
            rect: [0.5, 0.0, 1.0, 1.0],
        };
        assert_eq!(
            cull_one(
                350.0,
                4.0,
                bounds_of(400.0, 500.0, -100.0, -50.0, 0.0, 10.0),
                Vec::new(),
                Vec::new(),
                doorway,
                true
            ),
            Visibility::Inherited,
            "inside the portal view rect: drawn"
        );
        assert_eq!(
            cull_one(
                350.0,
                4.0,
                bounds_of(400.0, 500.0, 50.0, 100.0, 0.0, 10.0),
                Vec::new(),
                Vec::new(),
                doorway,
                true
            ),
            Visibility::Hidden,
            "outside the portal view rect: the narrowed horizon frustum rejects it"
        );
    }
}
