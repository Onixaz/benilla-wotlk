//! The exterior scene draws only through the doorways the camera can see.
//!
//! The reference culls the outdoor scene once per frame in its sort-table cull (`0x79a790`), inside
//! the frustum its frustum setup (`0x790af0`) narrows to one screen rect. Outdoors the rect is the
//! full screen ([`ExteriorWindows::Unrestricted`]). From inside a building it is the union of every
//! portal view whose far side is outdoors (`0x790ad0`, merging each portal view); with none, the
//! sort table is cleared and no exterior draws: a sealed room. The rect takes no size gate.
//!
//! In that frustum, map chunks, WMO groups, liquid and the far band are tested on their boxes (the
//! box cull, `0x78fb20`), and doodads and entities on their bounding spheres, once each: the
//! exterior doodad cull (`0x799980`) through the sphere cull (`0x791120`), the doodad cull
//! (`0x7987a0`) and the entity cull (`0x793060`), a body in a WMO room by its building's room walk
//! (`0x793270`); the bodies' legs are the scene cull's ([`crate::scene_list::object_step`]). The
//! sort-table cull's occlusion buffer and volumes compose their own hides in the owners beside
//! this gate (the liquid layer cull `0x7935a0`, the view fill [`crate::scene_draw`]).
//!
//! The rect is a scale and offset on clip space, and [`Frustum::from_clip_from_world`] extracts
//! the same planes the reference bilerps from its corner rays.
//!
//! Terrain draws by the render-chunk list (`0x799e80`-`0x799ee2`), built in that frustum. The far
//! band keeps its whole-tile box.
//!
//! A doodad placement has no root entity here, so each of its parts takes the placement's sphere
//! ([`crate::model_fade::DoodadFade::sphere`]) and the placement draws whole. Performance
//! deviation: the retained static pass gates a whole 133 yd cell on its box (`static_gx::cull`), as one baked
//! draw cannot drop single placements; its admitted set contains the reference's.

use bevy::camera::primitives::{Aabb, Frustum};
use bevy::prelude::*;

use crate::wmo_portal::{ExteriorWindows, Rect};

/// Tag for exterior scene content, gated by the window worklist: ADT doodad placements, the WDL far
/// band, world WMO placements and open-world liquid, each on the drawn object, as a container's box
/// admits everything in it. Never on anything parented to a WMO group, which the portal PVS already
/// culls (a second gate would blank its interior), nor on a net body, which is elected once at its
/// root off `WorldUnit::bound`, nor on terrain, which the render-chunk list draws.
#[derive(Component)]
pub struct ExteriorScene;

/// The sub-frustum for one NDC window rect: a scale and offset on clip space with depth
/// untouched, so the extracted planes bound the window at the camera's own near and far. The
/// exterior walk and the building's own pass build theirs alike.
pub(crate) fn window_frustum(rect: Rect, clip_from_world: &Mat4) -> Frustum {
    let [x0, y0, x1, y1] = rect;
    let (w, h) = (x1 - x0, y1 - y0);
    // Column-major: `Mat4::from_cols` takes columns, so the `w`-column carries the offsets.
    let rect_to_ndc = Mat4::from_cols(
        Vec4::new(2.0 / w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 / h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, 1.0, 0.0),
        Vec4::new(-(x0 + x1) / w, -(y0 + y1) / h, 0.0, 1.0),
    );
    Frustum::from_clip_from_world(&(rect_to_ndc * *clip_from_world))
}

/// The frustum narrowed indoors to the sort table's portal-view rect (`0x790af0` at `0x79a7d6`,
/// and the horizon's own copy at `0x790e20`): `None` outdoors, with no portal view, or with a
/// rect collapsed to no area.
pub(crate) fn narrowed_to_portal(
    clip_from_world: &Mat4,
    sort: &crate::wmo_portal::SortPortalView,
) -> Option<Frustum> {
    if !(sort.inside && sort.cull_runs()) {
        return None;
    }
    let [x0, y0, x1, y1] = sort.rect;
    if !(x1 > x0 && y1 > y0) {
        return None;
    }
    let ndc = [
        x0 * 2.0 - 1.0,
        y0 * 2.0 - 1.0,
        x1 * 2.0 - 1.0,
        y1 * 2.0 - 1.0,
    ];
    Some(window_frustum(ndc, clip_from_world))
}

/// The exterior rect from inside a building: the union of the outdoor windows, as the reference's
/// portal-view merge folds each into the frustum's portal view. `None` with no window, or one that
/// collapsed to no area, which would extract a frustum of NaN planes.
fn merged_window(rects: &[Rect]) -> Option<Rect> {
    let merged = rects
        .iter()
        .copied()
        .reduce(|[a0, b0, a1, b1], [c0, d0, c1, d1]| {
            [a0.min(c0), b0.min(d0), a1.max(c1), b1.max(d1)]
        })?;
    let [x0, y0, x1, y1] = merged;
    (x1 > x0 && y1 > y0).then_some(merged)
}

/// This frame's exterior gate: the merged window as a clip volume, built once and asked per
/// object by the owners that fold it into their own verdict (`model_render::visibility`, the
/// particle and static-geometry culls).
pub enum ExteriorGate {
    /// Outdoors: the ordinary frustum is the window, so the gate admits everything and leaves
    /// each object to its other owners.
    Open,
    /// Indoors: an object draws only where the merged window admits it. `None` admits nothing,
    /// the sealed room, and must never fail open.
    Window(Option<Frustum>),
}

impl ExteriorGate {
    /// From the worklist and the world camera. No camera yet is [`Self::Open`]: nothing is on
    /// screen, and a verdict without a view matrix would be arbitrary.
    pub(crate) fn build(
        windows: &ExteriorWindows,
        cam: Option<(&GlobalTransform, &Projection)>,
    ) -> Self {
        let ExteriorWindows::Windows(rects) = windows else {
            return Self::Open;
        };
        let Some((cam_t, proj)) = cam else {
            return Self::Open;
        };
        let clip_from_world = proj.get_clip_from_view() * cam_t.to_matrix().inverse();
        Self::Window(merged_window(rects).map(|r| window_frustum(r, &clip_from_world)))
    }

    /// The box test (`0x78fb20`): WMO groups, liquid, the far band. No `Aabb` (a
    /// mesh still loading, or nothing drawn) is admitted: a missing bound is a timing gap, and
    /// blanking on it would flicker the world as tiles stream in.
    pub(crate) fn admits(&self, gt: &GlobalTransform, aabb: Option<&Aabb>) -> bool {
        match (self, aabb) {
            (Self::Open, _) | (_, None) => true,
            (Self::Window(frustum), Some(aabb)) => frustum
                .as_ref()
                .is_some_and(|f| f.intersects_obb(aabb, &gt.affine(), true, true)),
        }
    }

    /// The sphere test (`0x791120`): a doodad placement or a body, once each, on its world bounding
    /// sphere.
    pub(crate) fn admits_sphere(&self, center: Vec3, radius: f32) -> bool {
        match self {
            Self::Open => true,
            Self::Window(frustum) => frustum.as_ref().is_some_and(|f| {
                f.intersects_sphere(
                    &bevy::camera::primitives::Sphere {
                        center: center.into(),
                        radius,
                    },
                    true,
                )
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Affine3A;

    /// A camera at the origin looking down −Z (Bevy's convention), 90° fov, square aspect.
    fn clip_from_world() -> Mat4 {
        Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        })
        .get_clip_from_view()
    }

    /// A point admitted by a frustum? (A degenerate AABB at `p`, identity placement.)
    fn admits(f: &Frustum, p: Vec3) -> bool {
        let aabb = Aabb::from_min_max(p - Vec3::splat(0.01), p + Vec3::splat(0.01));
        f.intersects_obb(&aabb, &Affine3A::IDENTITY, true, true)
    }

    /// The outside leg's `{0,0,1,1}` rect is exactly the ordinary view frustum.
    #[test]
    fn the_full_screen_window_is_the_whole_frustum() {
        let f = window_frustum([-1.0, -1.0, 1.0, 1.0], &clip_from_world());
        assert!(admits(&f, Vec3::new(0.0, 0.0, -10.0)), "straight ahead");
        // At 90° fov the frustum edge is |x| = |z|; well inside it must pass, and behind must not.
        assert!(admits(&f, Vec3::new(5.0, 0.0, -10.0)), "right of centre");
        assert!(admits(&f, Vec3::new(-5.0, 0.0, -10.0)), "left of centre");
        assert!(!admits(&f, Vec3::new(0.0, 0.0, 10.0)), "behind the eye");
    }

    #[test]
    fn a_half_screen_window_rejects_the_other_half() {
        let f = window_frustum([0.1, -1.0, 1.0, 1.0], &clip_from_world());
        assert!(admits(&f, Vec3::new(5.0, 0.0, -10.0)), "right: admitted");
        assert!(
            !admits(&f, Vec3::new(-5.0, 0.0, -10.0)),
            "left: must be rejected — the window is on the right"
        );
    }

    /// Why terrain is tagged per MCNK cell: a tile around the camera reaches the doorway's side of
    /// the view whichever side its ground is on, so a per-tile mesh would draw through the walls.
    #[test]
    fn a_narrow_window_rejects_a_chunk_of_ground_but_never_a_whole_tile_of_it() {
        // A doorway on the right of the view; the ground of interest is 200 yd to the left.
        let f = window_frustum([0.6, -1.0, 1.0, 1.0], &clip_from_world());
        let ground = Vec3::new(-200.0, -2.0, -200.0);

        const CELL: f32 = 33.333 / 2.0;
        let cell = Aabb::from_min_max(
            ground - Vec3::new(CELL, 0.5, CELL),
            ground + Vec3::new(CELL, 0.5, CELL),
        );
        assert!(
            !f.intersects_obb(&cell, &Affine3A::IDENTITY, true, true),
            "an MCNK cell to the left must not come in through a doorway on the right"
        );

        // The ADT tile containing that cell: the camera stands on it, so it spans the view.
        const TILE: f32 = 533.333 / 2.0;
        let tile = Aabb::from_min_max(Vec3::new(-TILE, -2.5, -TILE), Vec3::new(TILE, -1.5, TILE));
        assert!(
            f.intersects_obb(&tile, &Affine3A::IDENTITY, true, true),
            "a tile-sized box reaches the doorway's side of the view — it can never be culled, and \
             that is exactly why terrain is spawned per chunk"
        );
    }

    /// The portal-view merge folds the windows into one rect; a window collapsed to no area, or
    /// none at all, admits nothing rather than building a frustum of NaN planes.
    #[test]
    fn the_windows_merge_into_one_rect() {
        assert_eq!(
            merged_window(&[[0.1, -0.5, 0.3, 0.2], [-0.8, -0.2, -0.6, 0.9]]),
            Some([-0.8, -0.5, 0.3, 0.9])
        );
        assert_eq!(merged_window(&[]), None);
        assert_eq!(merged_window(&[[0.5, -1.0, 0.5, 1.0]]), None);
        // No size gate: a sliver still bounds a real volume.
        assert!(merged_window(&[[0.0, -1.0, 0.01, 1.0]]).is_some());
    }

    /// The gap between two doorways is inside the merged window: the reference culls one rect.
    #[test]
    fn two_doorways_admit_the_wall_between_them() {
        let gate = ExteriorGate::Window(
            merged_window(&[[-0.9, -1.0, -0.7, 1.0], [0.7, -1.0, 0.9, 1.0]])
                .map(|r| window_frustum(r, &clip_from_world())),
        );
        assert!(gate.admits_sphere(Vec3::new(0.0, 0.0, -10.0), 0.1));
        assert!(
            !gate.admits_sphere(Vec3::new(0.0, 0.0, 10.0), 0.1),
            "behind the eye"
        );
        assert!(!ExteriorGate::Window(None).admits_sphere(Vec3::new(0.0, 0.0, -10.0), 0.1));
    }

    /// A placement straddling the window's edge: its sphere reaches in while its box does not,
    /// and the sphere decides.
    #[test]
    fn a_doodad_straddling_the_window_edge_is_kept_on_its_sphere() {
        // The window's left edge is NDC x = 0.1: at z = -10 that is world x = 1.0.
        let gate = ExteriorGate::Window(Some(window_frustum(
            [0.1, -1.0, 1.0, 1.0],
            &clip_from_world(),
        )));
        let center = Vec3::new(0.0, 0.0, -10.0);
        let box_half = Vec3::splat(0.6);
        assert!(!gate.admits(
            &GlobalTransform::IDENTITY,
            Some(&Aabb::from_min_max(center - box_half, center + box_half))
        ));
        // The model's sphere radius, larger than the box's half side, as an authored one is.
        assert!(gate.admits_sphere(center, 1.2));
    }
}
