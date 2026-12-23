//! What Bevy's `PostUpdate` passes derive from a write, set by a render writer for its own entities.
//!
//! 12340's paint (`0x4a8720`) draws what a layer decides in that paint, each layer's render callback
//! called at `0x4a8a40`. Bevy runs its transform pass once, ahead of the render, whose world half
//! reads it. What a view draws is no pass of Bevy's: the scene's own fill
//! ([`benilla_world::scene_draw`]) reads the frame after its writers. A render writer of a pass's
//! input therefore also sets, for the entities it touched, the value that pass derives: one helper
//! per derived value, each equal to the pass's own result (the tests run the pass and compare).

use bevy::camera::primitives::{Aabb, Frustum, MeshAabb};
use bevy::camera::visibility::NoFrustumCulling;
use bevy::camera::{Camera, Projection, RenderTargetInfo};
use bevy::ecs::query::QueryFilter;
use bevy::ecs::system::SystemParam;
use bevy::ecs::world::EntityWorldMut;
use bevy::prelude::*;

use benilla_world::camera_step::{set_camera, target_in};
use benilla_world::held_state::with_held;

// --- The transform pass. ---

/// Bevy's transform propagation for one entity: a root's own `Transform`, a child's under its
/// parent's propagated one.
pub(crate) fn propagated(parent: Option<&GlobalTransform>, local: &Transform) -> GlobalTransform {
    parent.map_or_else(
        || GlobalTransform::from(*local),
        |p| p.mul_transform(*local),
    )
}

/// Each model's world matrix as the scene's sorted models set it (`0x7197d0` at `0x71fed0`), ahead
/// of the time advance whose keys read it (`0x81c9c0` at `0x79ac08`): Bevy's propagation of the
/// `Transform` chain, for a reader that runs before the pass.
#[derive(SystemParam)]
pub(crate) struct PlacedNow<'w, 's> {
    nodes: Query<'w, 's, (&'static Transform, Option<&'static ChildOf>)>,
}

impl PlacedNow<'_, '_> {
    /// `entity`'s propagated transform now; `None` when it has no `Transform`.
    pub(crate) fn global(&self, entity: Entity) -> Option<GlobalTransform> {
        let (local, parent) = self.nodes.get(entity).ok()?;
        let parent = parent.and_then(|p| self.global(p.parent()));
        Some(propagated(parent.as_ref(), local))
    }
}

// --- A view a render writer moved. ---

/// A root view whose pose, lens or target a render writer moved after the passes; `F` picks the
/// views.
#[allow(clippy::type_complexity)] // a view's pose, lens and what its passes derive
#[derive(SystemParam)]
pub(crate) struct ViewNow<'w, 's, F: QueryFilter + 'static> {
    views: Query<
        'w,
        's,
        (
            &'static mut Camera,
            &'static mut Projection,
            &'static mut GlobalTransform,
            &'static mut Frustum,
        ),
        (F, Without<ChildOf>),
    >,
}

impl<F: QueryFilter + 'static> ViewNow<'_, '_, F> {
    /// What Bevy's passes derive for `view` after its move: its propagated pose off `local` (when
    /// it moved), its target's size with its fitted lens and clip matrix (when it changed; a lens
    /// nothing moved stands), and its frustum.
    pub(crate) fn refresh(
        &mut self,
        view: Entity,
        local: Option<&Transform>,
        target: Option<RenderTargetInfo>,
    ) {
        let Ok((mut camera, mut lens, mut global, mut frustum)) = self.views.get_mut(view) else {
            return;
        };
        if let Some(local) = local {
            global.set_if_neq(propagated(None, local));
        }
        match target {
            Some(_) => set_camera(&mut camera, &mut lens, &global, &mut frustum, target),
            None => *frustum = lens.compute_frustum(&global),
        }
    }
}

// --- A subtree spawned by the render. ---

/// Sets what Bevy's passes derive for a subtree the render spawned or rebuilt, at the sync point
/// that lands its spawn: the propagated transforms, each mesh's bound and each rig's pose, rows
/// and anchor seats. Queue it on the subtree's root after the commands that build it.
pub(crate) fn place(mut root: EntityWorldMut) {
    let entity = root.id();
    root.world_scope(|world| place_in(world, entity));
}

/// [`place`] on a `World`, for an exclusive writer.
pub(crate) fn place_in(world: &mut World, root: Entity) {
    let walked = place_tree_in(world, root);
    // A rig in it takes its first pose, rows and anchor seats from the propagated root.
    benilla_world::rig_anim::repose_now(world, &walked);
    benilla_world::rig_palette::publish_now(world);
}

/// Bevy's transform and bounds passes over `root`'s subtree; returns the subtree's entities.
pub(crate) fn place_tree_in(world: &mut World, root: Entity) -> Vec<Entity> {
    let parent = world.get::<ChildOf>(root).map(ChildOf::parent);
    let parent = parent.and_then(|p| world.get::<GlobalTransform>(p).copied());
    // The subtree in walk order, each with its parent's frame.
    let mut stack = vec![(root, parent)];
    let mut walked = Vec::new();
    while let Some((e, parent)) = stack.pop() {
        let Ok(mut node) = world.get_entity_mut(e) else {
            continue;
        };
        let global = node
            .get::<Transform>()
            .map(|t| propagated(parent.as_ref(), t));
        if let (Some(global), Some(mut g)) = (global, node.get_mut::<GlobalTransform>()) {
            g.set_if_neq(global);
        }
        walked.push(e);
        if let Some(children) = node.get::<Children>() {
            let g = global.or(parent);
            stack.extend(children.iter().map(|c| (c, g)));
        }
    }
    for &e in &walked {
        bound(world, e);
    }
    walked
}

/// [`ViewNow::refresh`] on a `World`, for a root view whose pose, lens, target or switch moved:
/// its target's size read now.
pub(crate) fn refresh_view_in(world: &mut World, view: Entity) {
    let Ok(node) = world.get_entity(view) else {
        return;
    };
    if node.contains::<ChildOf>() {
        return;
    }
    let local = node.get::<Transform>().copied();
    let target = target_in(world, view);
    with_held::<ViewNow<()>, _>(world, |state, world| {
        state.get_mut(world).refresh(view, local.as_ref(), target);
    });
}

/// Bevy's bounds pass for one entity: a mesh with no bound takes its mesh's.
fn bound(world: &mut World, entity: Entity) {
    let Ok(node) = world.get_entity(entity) else {
        return;
    };
    if node.contains::<Aabb>()
        || node.contains::<NoFrustumCulling>()
        || node.contains::<bevy::camera::visibility::NoAutoAabb>()
    {
        return;
    }
    let mesh = node
        .get::<Mesh3d>()
        .map(|m| m.0.id())
        .or_else(|| node.get::<Mesh2d>().map(|m| m.0.id()));
    let Some(mesh) = mesh else {
        return;
    };
    let aabb = world
        .get_resource::<Assets<Mesh>>()
        .and_then(|meshes| meshes.get(mesh))
        .and_then(MeshAabb::compute_aabb);
    if let Some(aabb) = aabb {
        world.entity_mut(entity).insert(aabb);
    }
}

#[cfg(test)]
pub(crate) mod camera_check;
#[cfg(test)]
pub(crate) mod frame_check;
#[cfg(test)]
mod tests;
