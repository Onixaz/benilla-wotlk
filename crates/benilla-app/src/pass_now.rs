//! What Bevy's `PostUpdate` passes derive from a write, set by a render writer for its own entities.
//!
//! 12340's paint (`0x4a8720`) draws what a layer decides in that paint, each layer's render callback
//! called at `0x4a8a40`. Bevy runs its transform, visibility, camera and UI layout passes once,
//! ahead of the render, whose world half reads them. A render writer of a pass's input therefore
//! also sets, for the entities it touched, the value that pass derives: one helper per derived
//! value, each equal to the pass's own result (the tests run the pass and compare).

use bevy::camera::primitives::{Aabb, Frustum, MeshAabb, Sphere};
use bevy::camera::visibility::{
    NoCpuCulling, NoFrustumCulling, RenderLayers, SetViewVisibility, ViewVisibility,
    VisibilityClass, VisibleEntities,
};
use bevy::camera::{Camera, Projection, RenderTarget, RenderTargetInfo};
use bevy::ecs::query::QueryFilter;
use bevy::ecs::system::SystemParam;
use bevy::ecs::world::EntityWorldMut;
use bevy::math::Affine2;
use bevy::prelude::*;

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

// --- The visibility propagation. ---

/// Bevy's visibility propagation for one entity: `Inherited` follows its parent's flag, and a
/// root's, or one under a parent without the flag, is visible.
pub(crate) fn inherited(
    own: &Visibility,
    parent: Option<InheritedVisibility>,
) -> InheritedVisibility {
    let visible = match own {
        Visibility::Visible => true,
        Visibility::Hidden => false,
        Visibility::Inherited => parent.is_none_or(InheritedVisibility::get),
    };
    if visible {
        InheritedVisibility::VISIBLE
    } else {
        InheritedVisibility::HIDDEN
    }
}

/// The visibility propagation's inputs and output for a subtree walk.
pub(crate) type ShowNode = (
    &'static Visibility,
    &'static mut InheritedVisibility,
    Option<&'static Children>,
);

/// Propagates `entity`'s subtree's flags from `parent` (its parent's flag, `None` for a root), as
/// Bevy's visibility propagation does, writing only a flag that moved.
pub(crate) fn inherit_subtree<F: QueryFilter>(
    nodes: &mut Query<ShowNode, F>,
    entity: Entity,
    parent: Option<InheritedVisibility>,
) {
    let mut stack = vec![(entity, parent)];
    while let Some((e, parent)) = stack.pop() {
        let Ok((own, mut flag, children)) = nodes.get_mut(e) else {
            continue;
        };
        let now = inherited(own, parent);
        flag.set_if_neq(now);
        if let Some(children) = children {
            stack.extend(children.iter().map(|c| (c, Some(now))));
        }
    }
}

// --- The camera pass and the frusta. ---

/// Bevy's camera pass for one camera whose target, viewport or projection moved: the viewport
/// clamped to the target, the target's size taken, the projection fitted to the viewport and the
/// clip matrix taken off it. `target` is the target's size now, `None` to keep the one it has.
pub(crate) fn frame_camera(
    camera: &mut Camera,
    projection: &mut Projection,
    target: Option<RenderTargetInfo>,
) {
    if let Some(info) = target {
        camera.computed.target_info = Some(info);
    }
    if let Some(info) = camera.computed.target_info.clone() {
        if let Some(viewport) = &mut camera.viewport {
            viewport.clamp_to_size(info.physical_size);
        }
        if let Some(size) = camera
            .logical_viewport_size()
            .filter(|s| s.x != 0.0 && s.y != 0.0)
        {
            projection.update(size.x, size.y);
            camera.computed.clip_from_view = match &camera.sub_camera_view {
                Some(sub) => projection.get_clip_from_view_for_sub(sub),
                None => projection.get_clip_from_view(),
            };
        }
    }
    let viewport = camera.viewport.as_ref().map(|v| v.physical_size);
    if camera.computed.old_viewport_size != viewport {
        camera.computed.old_viewport_size = viewport;
    }
    if camera.computed.old_sub_camera_view != camera.sub_camera_view {
        camera.computed.old_sub_camera_view = camera.sub_camera_view;
    }
}

/// An image target's size, as Bevy's camera pass reads it; `None` while the image is not loaded.
pub(crate) fn target_info(
    target: &RenderTarget,
    images: &Assets<Image>,
) -> Option<RenderTargetInfo> {
    match target {
        RenderTarget::Image(image) => images.get(&image.handle).map(|i| RenderTargetInfo {
            physical_size: i.size(),
            scale_factor: image.scale_factor,
        }),
        _ => None,
    }
}

/// Bevy's frustum pass for one view.
pub(crate) fn frustum_of(projection: &Projection, global: &GlobalTransform) -> Frustum {
    projection.compute_frustum(global)
}

// --- The visibility check. ---

/// One view as Bevy's visibility check reads it.
pub(crate) struct View<'a> {
    pub(crate) frustum: &'a Frustum,
    pub(crate) layers: Option<&'a RenderLayers>,
    pub(crate) no_cpu_culling: bool,
}

/// What the visibility check reads of one subject.
pub(crate) struct Seen<'a> {
    pub(crate) inherited: bool,
    pub(crate) layers: Option<&'a RenderLayers>,
    pub(crate) aabb: Option<&'a Aabb>,
    pub(crate) global: &'a GlobalTransform,
    pub(crate) no_frustum_culling: bool,
}

/// Bevy's visibility check for one subject in one view: shown in the hierarchy, on a shared layer,
/// and, with a bound to cull, inside the frustum by sphere and then by box.
pub(crate) fn sees(view: &View, subject: &Seen) -> bool {
    if !subject.inherited {
        return false;
    }
    let view_mask = view.layers.cloned().unwrap_or_default();
    let mask = subject.layers.cloned().unwrap_or_default();
    if !view_mask.intersects(&mask) {
        return false;
    }
    let cull = !subject.no_frustum_culling && !view.no_cpu_culling;
    if let Some(aabb) = subject.aabb.filter(|_| cull) {
        let world_from_local = subject.global.affine();
        let sphere = Sphere {
            center: world_from_local.transform_point3a(aabb.center),
            radius: subject.global.radius_vec3a(aabb.half_extents),
        };
        if !view.frustum.intersects_sphere(&sphere, false) {
            return false;
        }
        if !view
            .frustum
            .intersects_obb(aabb, &world_from_local, true, false)
        {
            return false;
        }
    }
    true
}

/// The visibility check's subject.
pub(crate) type Subject = (
    Entity,
    &'static InheritedVisibility,
    &'static mut ViewVisibility,
    Option<&'static VisibilityClass>,
    Option<&'static RenderLayers>,
    Option<&'static Aabb>,
    &'static GlobalTransform,
    Has<NoFrustumCulling>,
);

/// The visibility check's view.
pub(crate) type ViewNode = (
    &'static Camera,
    &'static Frustum,
    Option<&'static RenderLayers>,
    Has<NoCpuCulling>,
    &'static mut VisibleEntities,
);

/// Bevy's visibility check for one view over every subject it can see: `subjects` holds them all
/// (for a view off layer 0, every entity on one of its layers). An inactive view keeps its set, as
/// the check skips it.
pub(crate) fn check_view<F: QueryFilter>(
    camera: &Camera,
    view: &View,
    visible: &mut VisibleEntities,
    subjects: &mut Query<Subject, F>,
) {
    if !camera.is_active {
        return;
    }
    visible.clear_all();
    for (entity, flag, mut seen, class, layers, aabb, global, no_cull) in subjects.iter_mut() {
        let subject = Seen {
            inherited: flag.get(),
            layers,
            aabb,
            global,
            no_frustum_culling: no_cull,
        };
        if sees(view, &subject) {
            seen.set_visible();
            for class in class.into_iter().flat_map(|c| c.iter()) {
                visible.push(entity, *class);
            }
        } else if !flag.get() && seen.get() {
            *seen = ViewVisibility::HIDDEN;
        }
    }
}

/// Bevy's visibility check for one subject that moved, appeared or toggled, in every active view:
/// its entry in each view's set redone and its flag set.
pub(crate) fn check_subject<FV: QueryFilter>(
    views: &mut Query<ViewNode, FV>,
    entity: Entity,
    subject: &Seen,
    class: Option<&VisibilityClass>,
    seen: &mut Mut<ViewVisibility>,
) {
    let mut any = false;
    for (camera, frustum, layers, no_cpu_culling, mut visible) in views.iter_mut() {
        if !camera.is_active {
            continue;
        }
        let view = View {
            frustum,
            layers,
            no_cpu_culling,
        };
        let shown = sees(&view, subject);
        any |= shown;
        for class in class.into_iter().flat_map(|c| c.iter()) {
            let set = visible.bypass_change_detection().get_mut(*class);
            let at = set.iter().position(|e| *e == entity);
            match (at, shown) {
                (None, true) => visible.get_mut(*class).push(entity),
                (Some(i), false) => {
                    visible.get_mut(*class).swap_remove(i);
                }
                _ => {}
            }
        }
    }
    if any {
        seen.set_visible();
    } else if seen.get() {
        **seen = ViewVisibility::HIDDEN;
    }
}

/// A root view whose pose, lens, target or switch a render writer moved after the passes, with
/// every subject its check reads: `F` picks the views, `S` narrows the subjects (`With<RenderLayers>`
/// for a view off layer 0, whose every visible subject carries its layers).
#[allow(clippy::type_complexity)] // a view's pose, lens and what its passes derive
#[derive(SystemParam)]
pub(crate) struct ViewNow<'w, 's, F: QueryFilter + 'static, S: QueryFilter + 'static = ()> {
    views: Query<
        'w,
        's,
        (
            &'static mut Camera,
            &'static mut Projection,
            &'static mut GlobalTransform,
            &'static mut Frustum,
            Option<&'static RenderLayers>,
            Has<NoCpuCulling>,
            &'static mut VisibleEntities,
        ),
        (F, Without<ChildOf>),
    >,
    subjects: Query<'w, 's, Subject, (Without<Camera>, S)>,
}

impl<F: QueryFilter + 'static, S: QueryFilter + 'static> ViewNow<'_, '_, F, S> {
    /// The view's camera, to switch it.
    pub(crate) fn camera_mut(&mut self, view: Entity) -> Option<Mut<'_, Camera>> {
        self.views.get_mut(view).ok().map(|v| v.0)
    }

    /// What Bevy's passes derive for `view` after its move: its propagated pose off `local` (when
    /// it moved), its target's size (when it changed), its fitted lens and clip matrix, its frustum
    /// and, switched on, its visible set and its subjects' flags.
    pub(crate) fn refresh(
        &mut self,
        view: Entity,
        local: Option<&Transform>,
        target: Option<RenderTargetInfo>,
    ) {
        let Ok((mut camera, mut lens, mut global, mut frustum, layers, no_cull, mut visible)) =
            self.views.get_mut(view)
        else {
            return;
        };
        if let Some(local) = local {
            global.set_if_neq(propagated(None, local));
        }
        frame_camera(&mut camera, &mut lens, target);
        *frustum = frustum_of(&lens, &global);
        let seen = View {
            frustum: &frustum,
            layers,
            no_cpu_culling: no_cull,
        };
        check_view(&camera, &seen, &mut visible, &mut self.subjects);
    }
}

// --- A subtree spawned by the render. ---

/// Sets what Bevy's passes derive for a subtree the render spawned or rebuilt, at the sync point
/// that lands its spawn: the propagated transforms, the inherited flags, each rig's pose, each
/// mesh's bound and its place in every active view. Queue it on the subtree's root after the commands that build it.
pub(crate) fn settle(mut root: EntityWorldMut) {
    let entity = root.id();
    root.world_scope(|world| settle_in(world, entity));
}

/// [`settle`] on a `World`, for an exclusive writer.
pub(crate) fn settle_in(world: &mut World, root: Entity) {
    let walked = settle_tree_in(world, root);
    // A rig in it takes its first pose, rows and anchor seats from the propagated root.
    benilla_world::rig_anim::repose_now(world, &walked);
    place_in_views(world, &walked);
}

/// Bevy's transform, visibility propagation and bounds passes over `root`'s subtree; returns the
/// subtree's entities that a view can draw (its UI nodes draw off their flags alone).
fn settle_tree_in(world: &mut World, root: Entity) -> Vec<Entity> {
    let parent = world.get::<ChildOf>(root).map(ChildOf::parent);
    let parent_global = parent.and_then(|p| world.get::<GlobalTransform>(p).copied());
    let parent_flag = parent.and_then(|p| world.get::<InheritedVisibility>(p).copied());
    // The subtree in walk order, each with its parent's derived values.
    let mut stack = vec![(root, parent_global, parent_flag)];
    let mut walked = Vec::new();
    while let Some((e, parent_global, parent_flag)) = stack.pop() {
        let Ok(mut node) = world.get_entity_mut(e) else {
            continue;
        };
        let global = node
            .get::<Transform>()
            .map(|t| propagated(parent_global.as_ref(), t));
        if let (Some(global), Some(mut g)) = (global, node.get_mut::<GlobalTransform>()) {
            g.set_if_neq(global);
        }
        let flag = node.get::<Visibility>().map(|v| inherited(v, parent_flag));
        if let (Some(flag), Some(mut f)) = (flag, node.get_mut::<InheritedVisibility>()) {
            f.set_if_neq(flag);
        }
        if !node.contains::<Node>() {
            walked.push(e);
        }
        if let Some(children) = node.get::<Children>() {
            let (g, f) = (global.or(parent_global), flag.or(parent_flag));
            stack.extend(children.iter().map(|c| (c, g, f)));
        }
    }
    for &e in &walked {
        bound(world, e);
    }
    walked
}

/// The render's scene views and the model trees they draw, moved after the passes: each tree
/// settled ([`settle_tree_in`]) and its rigs re-posed, then each view refreshed
/// ([`refresh_view_in`]).
pub(crate) fn settle_scene_in(world: &mut World, trees: &[Entity], views: &[Entity]) {
    for &tree in trees {
        let walked = settle_tree_in(world, tree);
        benilla_world::rig_anim::repose_now(world, &walked);
    }
    for &view in views {
        refresh_view_in(world, view);
    }
}

/// [`ViewNow::refresh`] on a `World`, for a root view whose pose, lens, target or switch moved:
/// its target's size read off its image.
pub(crate) fn refresh_view_in(world: &mut World, view: Entity) {
    let Ok(node) = world.get_entity(view) else {
        return;
    };
    if node.contains::<ChildOf>() {
        return;
    }
    let local = node.get::<Transform>().copied();
    let target = node.get::<RenderTarget>().and_then(|t| {
        world
            .get_resource::<Assets<Image>>()
            .and_then(|images| target_info(t, images))
    });
    let off_world = node
        .get::<RenderLayers>()
        .is_some_and(|l| !l.intersects(&RenderLayers::layer(0)));
    if off_world {
        with_held::<ViewNow<(), With<RenderLayers>>, _>(world, |state, world| {
            state.get_mut(world).refresh(view, local.as_ref(), target);
            state.apply(world);
        });
    } else {
        with_held::<ViewNow<()>, _>(world, |state, world| {
            state.get_mut(world).refresh(view, local.as_ref(), target);
            state.apply(world);
        });
    }
}

/// [`settle`] for a UI subtree the render spawned or rebuilt: its flags, then its UI root's layout
/// with the subtree's nodes and its parent's child list taken in.
pub(crate) fn settle_ui(mut entity: EntityWorldMut) {
    let e = entity.id();
    entity.world_scope(|world| {
        settle_in(world, e);
        let parent = |w: &World, n: Entity| {
            w.get::<ChildOf>(n)
                .map(ChildOf::parent)
                .filter(|p| w.get::<Node>(*p).is_some())
        };
        let mut root = e;
        while let Some(p) = parent(world, root) {
            root = p;
        }
        let mut subtree = Vec::new();
        let mut stack = vec![e];
        while let Some(n) = stack.pop() {
            if world.get::<Node>(n).is_none() {
                continue;
            }
            subtree.push(n);
            if let Some(children) = world.get::<Children>(n) {
                stack.extend(children.iter());
            }
        }
        let relinked: Vec<Entity> = subtree.iter().copied().chain(parent(world, e)).collect();
        with_held::<UiNow, _>(world, |state, world| {
            state.get_mut(world).lay_out(root, &subtree, &relinked);
            state.apply(world);
        });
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

/// What [`place_in_views`] reads: every view, and the subjects it places.
type PlaceNow = (
    Query<'static, 'static, ViewNode>,
    Query<
        'static,
        'static,
        (
            &'static InheritedVisibility,
            &'static GlobalTransform,
            &'static mut ViewVisibility,
            Option<&'static VisibilityClass>,
            Option<&'static RenderLayers>,
            Option<&'static Aabb>,
            Has<NoFrustumCulling>,
        ),
    >,
);

/// [`check_subject`] on a `World`, for each of `entities`.
fn place_in_views(world: &mut World, entities: &[Entity]) {
    with_held::<PlaceNow, _>(world, |state, world| {
        let (mut views, mut subjects) = state.get_mut(world);
        for &e in entities {
            let Ok((flag, global, mut seen, class, layers, aabb, no_cull)) = subjects.get_mut(e)
            else {
                continue;
            };
            let subject = Seen {
                inherited: flag.get(),
                layers,
                aabb,
                global,
                no_frustum_culling: no_cull,
            };
            check_subject(&mut views, e, &subject, class, &mut seen);
        }
    });
}

// --- The asset events. ---

/// Bevy's asset flush for the images a render writer changes: the flush runs ahead of the render,
/// so the writer publishes the `Modified` event, and the draw prepares the image this frame.
#[derive(SystemParam)]
pub(crate) struct ImagesNow<'w> {
    pub(crate) images: ResMut<'w, Assets<Image>>,
    events: MessageWriter<'w, bevy::asset::AssetEvent<Image>>,
}

impl ImagesNow<'_> {
    /// Write `handle`'s image when `changed` holds for it, published as the flush would; whether
    /// it wrote.
    pub(crate) fn write_gated(
        &mut self,
        handle: &Handle<Image>,
        changed: impl FnOnce(&Image) -> bool,
        write: impl FnOnce(&mut Image),
    ) -> bool {
        let Some(image) = self.images.get_mut_untracked(handle) else {
            return false;
        };
        if !changed(image) {
            return false;
        }
        write(image);
        self.events
            .write(bevy::asset::AssetEvent::Modified { id: handle.id() });
        true
    }
}

// --- The UI layout. ---

/// Bevy's UI layout for the roots a render writer moved: the layout engine run on each root alone
/// and its nodes' geometry written, as `ui_layout_system` does for every root. Put it in a
/// `ParamSet` with the writer's own `Node` queries.
#[derive(SystemParam)]
pub(crate) struct UiNow<'w, 's> {
    surface: ResMut<'w, bevy::ui::ui_surface::UiSurface>,
    children: bevy::ui::experimental::UiChildren<'w, 's>,
    styles: Query<'w, 's, (&'static Node, &'static bevy::ui::ComputedUiRenderTargetInfo)>,
    geometry: Query<'w, 's, UiGeometry>,
    texts: Query<'w, 's, &'static mut bevy::text::ComputedTextBlock>,
    fonts: ResMut<'w, bevy::text::CosmicFontSystem>,
}

/// What `ui_layout_system` writes per node, with what it reads to do so.
type UiGeometry = (
    &'static mut ComputedNode,
    &'static UiTransform,
    &'static mut UiGlobalTransform,
    &'static Node,
    Option<&'static bevy::ui::LayoutConfig>,
    Option<&'static Outline>,
    Option<&'static ScrollPosition>,
    Option<&'static bevy::ui::IgnoreScroll>,
);

impl UiNow<'_, '_> {
    /// Re-lays-out `root`'s tree after `moved` (nodes of it whose `Node` changed or that were
    /// spawned) took their styles and `relinked` (nodes whose children changed) their children.
    pub(crate) fn lay_out(&mut self, root: Entity, moved: &[Entity], relinked: &[Entity]) {
        let Ok((_, target)) = self.styles.get(root) else {
            return;
        };
        let (scale, size) = (target.scale_factor(), target.physical_size());
        for &e in moved {
            let Ok((node, target)) = self.styles.get(e) else {
                continue;
            };
            let context = bevy::ui::LayoutContext {
                scale_factor: target.scale_factor(),
                physical_size: target.physical_size().as_vec2(),
            };
            self.surface.upsert_node(&context, e, node, None);
        }
        for &e in relinked {
            if self.styles.contains(e) {
                self.surface
                    .update_children(e, self.children.iter_ui_children(e));
            }
        }
        self.surface
            .compute_layout(root, size, &mut self.texts, &mut self.fonts);
        let mut stack = vec![(root, Affine2::IDENTITY, Vec2::ZERO, Vec2::ZERO, true)];
        while let Some((e, inherited, parent_size, parent_scroll, rounding)) = stack.pop() {
            let Some(next) = place_ui_node(
                &mut self.surface,
                &mut self.geometry,
                e,
                rounding,
                size.as_vec2(),
                inherited,
                scale.recip(),
                parent_size,
                parent_scroll,
            ) else {
                continue;
            };
            for child in self.children.iter_ui_children(e) {
                stack.push((child, next.0, next.1, next.2, next.3));
            }
        }
    }
}

/// `ui_layout_system`'s geometry for one node off its computed layout; returns what its children
/// inherit: its transform, size, scroll and rounding.
#[allow(clippy::too_many_arguments)] // the pass's own recursion state, one argument each
fn place_ui_node(
    surface: &mut bevy::ui::ui_surface::UiSurface,
    nodes: &mut Query<UiGeometry>,
    entity: Entity,
    inherited_rounding: bool,
    target_size: Vec2,
    mut inherited: Affine2,
    inverse_scale: f32,
    parent_size: Vec2,
    parent_scroll: Vec2,
) -> Option<(Affine2, Vec2, Vec2, bool)> {
    let (mut node, transform, mut global, style, config, outline, scroll, sticky) =
        nodes.get_mut(entity).ok()?;
    let rounding = config.map_or(inherited_rounding, |c| c.use_rounding);
    let (layout, unrounded) = surface.get_layout(entity, rounding).ok()?;
    let size = Vec2::new(layout.size.width, layout.size.height);
    let location = Vec2::new(layout.location.x, layout.location.y);
    let parent_scroll = sticky.map_or(parent_scroll, |s| parent_scroll * Vec2::from(!s.0));
    let center = location - parent_scroll + 0.5 * (size - parent_size);
    if node.size != size
        || node.unrounded_size != unrounded
        || node.inverse_scale_factor != inverse_scale
    {
        node.size = size;
        node.unrounded_size = unrounded;
        node.inverse_scale_factor = inverse_scale;
    }
    {
        let (b, p) = (layout.border, layout.padding);
        let n = node.bypass_change_detection();
        n.content_size = Vec2::new(layout.content_size.width, layout.content_size.height);
        n.border = bevy::sprite::BorderRect {
            min_inset: Vec2::new(b.left, b.top),
            max_inset: Vec2::new(b.right, b.bottom),
        };
        n.padding = bevy::sprite::BorderRect {
            min_inset: Vec2::new(p.left, p.top),
            max_inset: Vec2::new(p.right, p.bottom),
        };
    }
    let mut local = transform.compute_affine(inverse_scale.recip(), size, target_size);
    local.translation += center;
    inherited *= local;
    if inherited != **global {
        *global = inherited.into();
    }
    node.bypass_change_detection().border_radius =
        style
            .border_radius
            .resolve(inverse_scale.recip(), node.size, target_size);
    if let Some(outline) = outline {
        let n = node.bypass_change_detection();
        n.outline_width = if style.display != Display::None {
            outline
                .width
                .resolve(inverse_scale.recip(), n.size().x, target_size)
                .unwrap_or(0.)
                .max(0.)
        } else {
            0.
        };
        n.outline_offset = outline
            .offset
            .resolve(inverse_scale.recip(), n.size().x, target_size)
            .unwrap_or(0.)
            .max(0.);
    }
    node.bypass_change_detection().scrollbar_size =
        Vec2::new(layout.scrollbar_size.width, layout.scrollbar_size.height);
    let wanted = scroll
        .map(|s| {
            Vec2::new(
                if style.overflow.x == OverflowAxis::Scroll {
                    s.x * inverse_scale.recip()
                } else {
                    0.0
                },
                if style.overflow.y == OverflowAxis::Scroll {
                    s.y * inverse_scale.recip()
                } else {
                    0.0
                },
            )
        })
        .unwrap_or_default();
    let max = (node.content_size - size + node.scrollbar_size).max(Vec2::ZERO);
    let scroll = wanted.clamp(Vec2::ZERO, max).floor();
    node.bypass_change_detection().scroll_position = scroll;
    Some((inherited, size, scroll, rounding))
}

#[cfg(test)]
pub(crate) mod frame_check;
#[cfg(test)]
mod tests;
