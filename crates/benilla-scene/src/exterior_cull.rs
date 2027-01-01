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
//! the same planes the reference bilerps from its corner rays ([`window_frustum`]).
//!
//! Terrain draws by the render-chunk list (`0x799e80`-`0x799ee2`), built in that frustum. The far
//! band keeps its whole-tile box.
//!
//! A doodad placement has no root entity here, so each of its parts takes the placement's sphere
//! ([`benilla_world::model_fade::DoodadFade::sphere`]) and the placement draws whole. Performance
//! deviation: the retained static pass gates a whole 133 yd cell on its box (`static_gx::cull`), as
//! one baked draw cannot drop single placements; its admitted set contains the reference's.

use bevy::camera::primitives::{Aabb, Frustum};
use bevy::prelude::*;

pub use benilla_world::wmo_portal::{window_frustum, ExteriorScene};
use benilla_world::wmo_portal::{ExteriorWindows, SortPortalView};

/// The frustum narrowed indoors to the sort table's portal-view rect (`0x790af0` at `0x79a7d6`,
/// and the horizon's own copy at `0x790e20`): `None` outdoors, with no portal view, or with a
/// rect collapsed to no area.
pub(crate) fn narrowed_to_portal(clip_from_world: &Mat4, sort: &SortPortalView) -> Option<Frustum> {
    sort.narrowed()
        .map(|rect| window_frustum(rect, clip_from_world))
}

/// This frame's exterior gate: the merged window as a clip volume, built once and asked per
/// object by the owners that fold it into their own verdict (`model_visibility` and
/// `static_gx::cull`).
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
        match windows.merged_frustum(cam) {
            None => Self::Open,
            Some(frustum) => Self::Window(frustum),
        }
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
    fn camera() -> Projection {
        crate::testkit::projection(std::f32::consts::FRAC_PI_2, 1.0, 0.1, 1000.0)
    }

    fn clip_from_world() -> Mat4 {
        camera().get_clip_from_view()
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

    #[test]
    fn a_window_frustum_admits_the_doorway_and_rejects_what_lies_aside() {
        let f = window_frustum([0.0, 0.0, 0.5, 0.5], &clip_from_world());
        assert!(admits(&f, Vec3::new(2.5, 2.5, -10.0)), "inside doorway");
        assert!(!admits(&f, Vec3::new(-2.5, 2.5, -10.0)), "left of doorway");
        assert!(!admits(&f, Vec3::new(7.5, 2.5, -10.0)), "right of doorway");
        assert!(!admits(&f, Vec3::new(2.5, -2.5, -10.0)), "below doorway");
        assert!(!admits(&f, Vec3::new(2.5, 7.5, -10.0)), "above doorway");
        assert!(!admits(&f, Vec3::new(2.5, 2.5, 10.0)), "behind camera");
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

    #[test]
    fn a_sealed_room_admits_nothing_and_the_open_world_admits_everything() {
        let cam_t = GlobalTransform::IDENTITY;
        let proj = camera();
        let box_at = GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -10.0));
        let aabb = Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0));

        let sealed =
            ExteriorGate::build(&ExteriorWindows::Windows(Vec::new()), Some((&cam_t, &proj)));
        assert!(!sealed.admits(&box_at, Some(&aabb)));
        assert!(!sealed.admits_sphere(Vec3::new(0.0, 0.0, -10.0), 1.0));

        let open = ExteriorGate::build(&ExteriorWindows::Unrestricted, Some((&cam_t, &proj)));
        assert!(open.admits(&box_at, Some(&aabb)));
        assert!(open.admits_sphere(Vec3::new(0.0, 0.0, -10.0), 1.0));
    }

    /// The gap between two doorways is inside the merged window: the reference culls one rect.
    #[test]
    fn two_doorways_admit_the_wall_between_them() {
        let gate = ExteriorGate::build(
            &ExteriorWindows::Windows(vec![[-0.9, -1.0, -0.7, 1.0], [0.7, -1.0, 0.9, 1.0]]),
            Some((&GlobalTransform::IDENTITY, &camera())),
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
