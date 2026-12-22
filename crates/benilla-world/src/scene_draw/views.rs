//! The world views under the fill: their frusta, which a drawable's box is tested against, and the
//! lists it is written to.

use bevy::camera::primitives::{Aabb, Frustum, Sphere};
use bevy::camera::visibility::{RenderLayers, VisibilityClass, VisibleEntities};
use bevy::prelude::*;

use super::drawn::Drawn;

/// A view of the world's own scene: one on no layer of its own. It is filled switched off too, as
/// the loading screen's layer switches it on after the world render.
pub(super) type WorldView = (With<Camera>, Without<RenderLayers>);

/// The views a mask of them can name.
const MAX_VIEWS: usize = 32;

/// The world views' frusta; a mask names a view by its place here.
pub(super) struct Frusta<'a>(pub Vec<&'a Frustum>);

impl Frusta<'_> {
    /// Every view.
    pub fn all(&self) -> u32 {
        ((1u64 << self.0.len().min(MAX_VIEWS)) - 1) as u32
    }

    /// The views whose frustum meets a drawable's box.
    pub fn meeting(&self, global: &GlobalTransform, aabb: Option<&Aabb>, uncut: bool) -> u32 {
        self.0
            .iter()
            .take(MAX_VIEWS)
            .enumerate()
            .filter(|(_, f)| in_view(f, global, aabb, uncut))
            .fold(0u32, |mask, (i, _)| mask | 1 << i)
    }
}

/// The world views' visible lists, in the order of [`Frusta`].
pub(super) struct Lists<'a>(pub Vec<Mut<'a, VisibleEntities>>);

impl Lists<'_> {
    /// Lists `entity` in every view of `mask`, once a frame; whether this call did.
    pub fn draw(
        &mut self,
        drawn: &mut Drawn,
        entity: Entity,
        class: &VisibilityClass,
        mask: u32,
    ) -> bool {
        if mask == 0 || !drawn.add(entity) {
            return false;
        }
        for (i, list) in self.0.iter_mut().enumerate().take(MAX_VIEWS) {
            if mask & 1 << i != 0 {
                for &class in class.iter() {
                    list.push(entity, class);
                }
            }
        }
        true
    }
}

/// Whether `frustum` keeps a drawable: its bounding sphere, then its box; one with no box, or that
/// opts out of the test, is kept. The far plane is the culls' (`farclip`), not this test's.
/// Performance deviation on a kept model's batches: 12340 draws them all (`0x821c7f`), and the ones
/// this drops are off screen.
fn in_view(frustum: &Frustum, global: &GlobalTransform, aabb: Option<&Aabb>, uncut: bool) -> bool {
    let Some(aabb) = aabb.filter(|_| !uncut) else {
        return true;
    };
    let world_from_local = global.affine();
    let sphere = Sphere {
        center: world_from_local.transform_point3a(aabb.center),
        radius: global.radius_vec3a(aabb.half_extents),
    };
    frustum.intersects_sphere(&sphere, false)
        && frustum.intersects_obb(aabb, &world_from_local, true, false)
}
