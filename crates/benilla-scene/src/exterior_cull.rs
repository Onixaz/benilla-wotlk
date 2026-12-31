//! The exterior scene draws only through the doorways the camera can see.
//!
//! The reference culls the outdoor scene once per frame in its sort-table cull (`0x79a790`), inside
//! the frustum its frustum setup (`0x790af0`) narrows to one screen rect. Outdoors the rect is the
//! full screen ([`ExteriorWindows::Unrestricted`]). From inside a building it is the union of every
//! portal view whose far side is outdoors (`0x790ad0`, merging each portal view); with none, the
//! sort table is cleared and no exterior draws: a sealed room. The rect takes no size gate.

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

    #[test]
    fn a_sealed_room_admits_nothing_and_the_open_world_admits_everything() {
        let cam_t = GlobalTransform::IDENTITY;
        let proj = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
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

    #[test]
    fn two_windows_merge_to_their_bounding_rect() {
        let cam_t = GlobalTransform::IDENTITY;
        let proj = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let gate = ExteriorGate::build(
            &ExteriorWindows::Windows(vec![[-0.6, -0.2, -0.4, 0.2], [0.4, -0.2, 0.6, 0.2]]),
            Some((&cam_t, &proj)),
        );
        assert!(gate.admits_sphere(Vec3::new(-5.0, 0.0, -10.0), 0.1));
        assert!(gate.admits_sphere(Vec3::new(5.0, 0.0, -10.0), 0.1));
        assert!(gate.admits_sphere(Vec3::new(0.0, 0.0, -10.0), 0.1));
        assert!(!gate.admits_sphere(Vec3::new(0.0, 5.0, -10.0), 0.1));
    }
}
