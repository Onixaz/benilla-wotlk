//! What each view draws, filled from the frame's own culls: the world view's visible list, each
//! shadow cascade's casters and the draw flag the renderer extracts by, in place of Bevy's
//! visibility check, propagation, hidden sweep and directional caster check.
//!
//! The scene cull (`0x79a790`) decides once, kind by kind, what the frame draws, and the fill
//! reads its answers: a map chunk from the render-chunk list (`0x799e80`-`0x799ee2`), a building's
//! batch from its group's verdict (`0x79a160`), a placed doodad's from its own (`0x799980`,
//! `0x7987a0`), a unit's or GameObject's from its root's (`0x793060`, `0x793270`), both left as
//! [`SceneKept`]. The batches come off the model walk's own list
//! ([`ShownParts`]), so nothing is walked here to find what is hidden. The kinds with no entry in
//! the sort table (sky, clouds, decals, clutter, plates) are tested on their boxes.
//!
//! A view on its own render layer (a portrait booth, a model frame, the minimap's composite) is no
//! world scene: it draws every subject of its layer ([`fill_layer_views`]), as a model frame draws
//! its whole scene (`0x823cb0`).

use bevy::camera::primitives::{Aabb, CascadesFrusta, Frustum, Sphere};
use bevy::camera::visibility::{
    CascadesVisibleEntities, NoFrustumCulling, RenderLayers, SetViewVisibility, VisibilityClass,
    VisibilitySystems, VisibleEntities, VisibleMeshEntities,
};
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::query::QueryFilter;
use bevy::ecs::system::SystemParam;
use bevy::ecs::world::DeferredWorld;
use bevy::light::{NotShadowCaster, SimulationLightSystems};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use bevy::utils::Parallel;

use crate::billboard::BillboardCard;
use crate::model_render::{ModelKind, ModelPart};
use crate::occlusion::OcclusionQueries;
use crate::scene_list::{
    GroupCull, GroupCulls, SceneCast, SceneCull, SceneKept, SceneRooms, SortView,
};
use crate::view::{ViewDistance, WorldCamera};
use crate::wmo_portal::{CameraInteriorClaim, SortPortalView, WmoGroupVis};

/// Whether an entity is shown in its hierarchy now: its own [`Visibility`] and every ancestor's it
/// inherits from, read live, so a hide written a moment ago counts. `F` narrows the nodes read, to
/// stay disjoint from a system's own `Visibility` writes; a node it leaves out hides nothing.
#[derive(SystemParam)]
pub struct Shown<'w, 's, F: QueryFilter + 'static = ()> {
    nodes: Query<'w, 's, (&'static Visibility, Option<&'static ChildOf>), F>,
}

impl<F: QueryFilter + 'static> Shown<'_, '_, F> {
    /// Whether `entity` is in the visibility tree.
    pub fn holds(&self, entity: Entity) -> bool {
        self.nodes.contains(entity)
    }

    /// Whether nothing up `entity`'s chain hides it; an entity outside the tree is shown.
    pub fn get(&self, entity: Entity) -> bool {
        let mut at = entity;
        loop {
            match self.nodes.get(at) {
                Ok((Visibility::Hidden, _)) => return false,
                Ok((Visibility::Inherited, Some(parent))) => at = parent.parent(),
                Ok(_) | Err(_) => return true,
            }
        }
    }
}

/// Whether the scene draws an entity: shown in its hierarchy ([`Shown`]) with nothing up its chain
/// left out by the frame's culls ([`SceneKept`]). Read ahead of the culls it is the last frame's
/// answer, as 12340's hit test and name text read the last frame's drawn models.
#[derive(SystemParam)]
pub struct SceneShown<'w, 's> {
    #[allow(clippy::type_complexity)]
    nodes: Query<
        'w,
        's,
        (
            Option<&'static Visibility>,
            Option<&'static ChildOf>,
            Option<&'static SceneKept>,
            Option<&'static SceneCast>,
        ),
        Or<(With<Visibility>, With<SceneKept>)>,
    >,
}

/// What stands over an entity: whether its hierarchy shows it, and whether the frame's culls kept
/// it, or left it to the shadow maps alone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SceneVerdict {
    pub shown: bool,
    pub kept: bool,
    /// Kept, or left out but reaching a shadow map ([`SceneCast`]).
    pub taken: bool,
}

impl SceneVerdict {
    const OPEN: Self = Self {
        shown: true,
        kept: true,
        taken: true,
    };

    /// Folds in one node of the chain; whether the climb goes on.
    fn fold(
        &mut self,
        own: Option<&Visibility>,
        kept: Option<&SceneKept>,
        cast: Option<&SceneCast>,
    ) -> bool {
        let kept = kept.is_none_or(|k| k.0);
        self.kept &= kept;
        self.taken &= kept || cast.is_some_and(|c| c.0);
        self.shown = own != Some(&Visibility::Hidden);
        own == Some(&Visibility::Inherited)
    }
}

impl SceneShown<'_, '_> {
    /// Whether the scene draws `entity`.
    pub fn get(&self, entity: Entity) -> bool {
        let v = self.judge(entity);
        v.shown && v.kept
    }

    /// Whether a view or a shadow map draws `entity`, so its bones are worth posing.
    pub(crate) fn poses(&self, entity: Entity) -> bool {
        let v = self.judge(entity);
        v.shown && v.taken
    }

    /// The verdict on `entity`.
    pub(crate) fn judge(&self, entity: Entity) -> SceneVerdict {
        let mut verdict = SceneVerdict::OPEN;
        let mut at = Some(entity);
        while let Some(Ok((own, parent, kept, cast))) = at.map(|e| self.nodes.get(e)) {
            let on = verdict.fold(own, kept, cast);
            at = parent.filter(|_| on).map(ChildOf::parent);
        }
        verdict
    }
}

/// [`SceneShown`] on the nodes over a batch, for the model walk that writes the batches' own
/// [`Visibility`]. A node it leaves out hides nothing.
#[derive(SystemParam)]
pub(crate) struct SceneAbove<'w, 's> {
    #[allow(clippy::type_complexity)]
    nodes: Query<
        'w,
        's,
        (
            Option<&'static Visibility>,
            Option<&'static ChildOf>,
            Option<&'static SceneKept>,
            Option<&'static SceneCast>,
        ),
        (Without<ModelPart>, Without<WmoGroupVis>),
    >,
}

impl SceneAbove<'_, '_> {
    /// The verdict on `node`; one with nothing over it is open.
    pub(crate) fn judge(&self, node: Option<Entity>) -> SceneVerdict {
        let mut verdict = SceneVerdict::OPEN;
        let mut at = node;
        while let Some(Ok((own, parent, kept, cast))) = at.map(|e| self.nodes.get(e)) {
            let on = verdict.fold(own, kept, cast);
            at = parent.filter(|_| on).map(ChildOf::parent);
        }
        verdict
    }
}

/// Map chunks a terrain cell's mesh spans on a side. 12340 draws each listed chunk by itself; a
/// cell draws as one batch when the list names any of its chunks, a performance deviation.
pub const CELL_CHUNKS: u32 = benilla_assets::ADT_CELL_SPAN as u32;

/// A terrain cell's drawn mesh, by its place on the grid of [`CELL_CHUNKS`]-chunk cells.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[component(immutable, on_insert = cell_lands, on_remove = cell_goes)]
pub struct TerrainCell {
    pub cell_x: u32,
    pub cell_y: u32,
}

impl TerrainCell {
    /// The cell map chunk `(chunk_x, chunk_y)` is drawn in.
    pub fn of_chunk(chunk_x: u32, chunk_y: u32) -> Self {
        Self {
            cell_x: chunk_x / CELL_CHUNKS,
            cell_y: chunk_y / CELL_CHUNKS,
        }
    }
}

/// Each resident terrain cell's entity, kept as the cells come and go.
#[derive(Resource, Default)]
pub struct TerrainCells(HashMap<TerrainCell, Entity>);

fn cell_lands(mut world: DeferredWorld, ctx: HookContext) {
    let Some(&chunk) = world.get::<TerrainCell>(ctx.entity) else {
        return;
    };
    if let Some(mut chunks) = world.get_resource_mut::<TerrainCells>() {
        chunks.0.insert(chunk, ctx.entity);
    }
}

fn cell_goes(mut world: DeferredWorld, ctx: HookContext) {
    let Some(&chunk) = world.get::<TerrainCell>(ctx.entity) else {
        return;
    };
    if let Some(mut chunks) = world.get_resource_mut::<TerrainCells>() {
        // A tile streamed in again may already have taken the place.
        if chunks.0.get(&chunk) == Some(&ctx.entity) {
            chunks.0.remove(&chunk);
        }
    }
}

/// The model batches the model walk left to the frame's draws: the shown ones of the models the
/// culls kept, those of the ones a shadow map alone takes, and the ones spawned since it ran.
#[derive(Resource, Default)]
pub struct ShownParts {
    walked: Parallel<Vec<Entity>>,
    late: Vec<Entity>,
    all: Vec<Entity>,
    /// The fill's verdict on each of `all`; the buffer is kept between frames.
    judged: Vec<Option<Judged>>,
}

impl ShownParts {
    /// Starts the model walk's frame. What landed since the last fill is walked with the rest.
    pub(crate) fn begin(&mut self) {
        self.late.clear();
        self.all.clear();
        for queue in self.walked.iter_mut() {
            queue.clear();
        }
    }

    /// A view or a shadow map may draw `part`.
    pub(crate) fn push(&self, part: Entity) {
        self.walked.borrow_local_mut().push(part);
    }
}

#[cfg(test)]
impl ShownParts {
    /// What the model walk left to the draws, for tests.
    pub(crate) fn walked_now(&mut self) -> Vec<Entity> {
        self.walked.iter_mut().flat_map(|q| q.to_vec()).collect()
    }
}

/// A batch spawned after the model walk draws this frame too.
pub(crate) fn part_lands(mut world: DeferredWorld, ctx: HookContext) {
    if let Some(mut parts) = world.get_resource_mut::<ShownParts>() {
        parts.late.push(ctx.entity);
    }
}

fn slot(entity: Entity) -> usize {
    entity.index_u32() as usize
}

/// Marks `entity` in a per-index table for `frame`; whether it was not marked yet.
pub(crate) fn mark(table: &mut Vec<u32>, entity: Entity, frame: u32) -> bool {
    let at = slot(entity);
    if table.len() <= at {
        table.resize((at + 1).next_power_of_two(), 0);
    }
    std::mem::replace(&mut table[at], frame) != frame
}

/// The entities the world's views and cascades drew last frame and draw in this one, so only a
/// change of the two moves an entity's draw flag.
#[derive(Resource, Default)]
struct Drawn {
    frame: u32,
    /// By entity index, the frame whose draw raised its flag.
    stamps: Vec<u32>,
    now: Vec<Entity>,
    last: Vec<Entity>,
    /// The cascades' candidates, while a light casts: what the scene draws, and the models left out
    /// that a map takes.
    casters: Vec<Entity>,
    /// Per candidate, the maps of one view it meets; the buffer is kept between frames.
    meets: Vec<u32>,
    /// How many entities the fill judged.
    judged: usize,
}

impl Drawn {
    /// Counts `entity` in the frame's drawn; whether this call did.
    fn add(&mut self, entity: Entity) -> bool {
        let first = mark(&mut self.stamps, entity, self.frame);
        if first {
            self.now.push(entity);
        }
        first
    }
}

/// A view of the world's own scene: one on no layer of its own. It is filled switched off too, as
/// the loading screen's layer switches it on after the world render.
type WorldView = (With<Camera>, Without<RenderLayers>);

/// What the fill reads of one drawable.
type Drawable = (
    Entity,
    &'static VisibilityClass,
    &'static GlobalTransform,
    Option<&'static Aabb>,
    Has<NoFrustumCulling>,
);

/// The kinds the model walk and the render-chunk list do not cover, the world's lights among them:
/// the renderer reads a light by its draw flag.
type OtherKinds = (
    With<VisibilityClass>,
    Without<ModelPart>,
    Without<TerrainCell>,
    Without<RenderLayers>,
);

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

/// The scene cull's inputs a building group no doodad asked about is judged from.
#[derive(SystemParam)]
struct GroupJudge<'w, 's> {
    camera: Query<'w, 's, (&'static GlobalTransform, &'static Projection), With<WorldCamera>>,
    rooms: SceneRooms<'w, 's>,
    occlusion: Res<'w, OcclusionQueries>,
    distance: Res<'w, ViewDistance>,
    portal: Res<'w, SortPortalView>,
    claim: Res<'w, CameraInteriorClaim>,
}

impl GroupJudge<'_, '_> {
    fn frame(&self) -> Option<(SortView, SceneCull)> {
        let (camera, projection) = self.camera.iter().next()?;
        let cull =
            SceneCull::of_camera_with_sort(camera, projection, self.distance.farclip, &self.portal);
        Some((SortView::of_camera(camera), cull))
    }

    /// Whether the scene draws a building batch: `None` leaves it to its box, for an interior
    /// group, which the portal walk alone lists (`0x79a260`), and for the viewer's own building,
    /// whose groups it walks from the inside.
    fn verdict(
        &self,
        groups: &mut GroupCulls,
        frame: &(SortView, SceneCull),
        of: &WmoGroupVis,
    ) -> Option<bool> {
        if self.claim.0.is_some_and(|c| c.room.instance == of.instance) {
            return None;
        }
        let mut any = Some(false);
        for &g in of.groups.iter() {
            match groups.verdict(of.instance, g, || {
                self.rooms
                    .group_cull(of.instance, g, &frame.0, &frame.1, &self.occlusion)
            }) {
                GroupCull::Kept(_) => return Some(true),
                GroupCull::Interior | GroupCull::Unread => any = None,
                GroupCull::Cut => {}
            }
        }
        any
    }
}

/// One batch the parallel walk kept as a candidate: whether its box is in each of the first 32
/// views, and its building group when it has one.
#[derive(Clone, Copy)]
struct Judged {
    entity: Entity,
    views: u32,
    building: bool,
    caster: bool,
}

/// How many batches one task judges.
const BATCH: usize = 512;

/// Fills each world view's visible list from the scene cull's answers.
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // one fill's kinds
fn fill_world_views(
    mut views: Query<(&Frustum, &mut VisibleEntities), WorldView>,
    judge: GroupJudge,
    shown: SceneShown,
    #[allow(clippy::type_complexity)] parts: Query<
        (
            Drawable,
            &ModelPart,
            Has<WmoGroupVis>,
            Option<&BillboardCard>,
            Has<NotShadowCaster>,
        ),
        (With<Mesh3d>, Without<RenderLayers>),
    >,
    buildings: Query<&WmoGroupVis>,
    chunks: Query<(Entity, &VisibilityClass, &GlobalTransform, Option<&Aabb>), With<TerrainCell>>,
    others: Query<(Drawable, Has<Mesh3d>, Has<NotShadowCaster>), OtherKinds>,
    classes: Query<&VisibilityClass>,
    by_chunk: Res<TerrainCells>,
    mut shown_parts: ResMut<ShownParts>,
    mut groups: ResMut<GroupCulls>,
    mut drawn: ResMut<Drawn>,
    lights: Query<(&DirectionalLight, Option<&RenderLayers>)>,
    mut flags: Query<&mut ViewVisibility>,
) {
    let drawn = &mut *drawn;
    drawn.frame = drawn.frame.wrapping_add(1).max(1);
    std::mem::swap(&mut drawn.now, &mut drawn.last);
    drawn.now.clear();
    drawn.casters.clear();
    drawn.judged = 0;
    let shadows = lights.iter().any(|(light, on)| casts_on_world(light, on));

    let mut lists: Vec<(&Frustum, Mut<VisibleEntities>)> = views.iter_mut().collect();
    for (_, list) in &mut lists {
        list.clear_all();
    }
    let ShownParts {
        walked,
        late,
        all,
        judged,
    } = &mut *shown_parts;
    if lists.is_empty() && !shadows {
        return;
    }
    let frusta: Vec<&Frustum> = lists.iter().map(|(f, _)| *f).collect();
    let views_of = |global: &GlobalTransform, aabb: Option<&Aabb>, uncut: bool| {
        frusta
            .iter()
            .take(32)
            .enumerate()
            .filter(|(_, f)| in_view(f, global, aabb, uncut))
            .fold(0u32, |mask, (i, _)| mask | 1 << i)
    };
    let every_view = ((1u64 << frusta.len().min(32)) - 1) as u32;

    // The map chunks the chunk cull listed: none while the scene render cleared the sort table
    // (`0x79aa67`), by their boxes before one has run.
    let mut chunk = |entity: Entity, class: &VisibilityClass, mask: u32| {
        if !shown.get(entity) {
            return;
        }
        // A second listed chunk of the same cell adds nothing.
        if draw(drawn, &mut lists, entity, class, mask) && shadows {
            drawn.casters.push(entity);
        }
    };
    if judge.occlusion.walked() {
        for c in judge.occlusion.render_chunks() {
            let key = TerrainCell::of_chunk(c.chunk_x, c.chunk_y);
            if let Some((entity, class, ..)) =
                by_chunk.0.get(&key).and_then(|&e| chunks.get(e).ok())
            {
                chunk(entity, class, every_view);
            }
        }
    } else if judge.portal.cull_runs() {
        for (entity, class, global, aabb) in &chunks {
            chunk(entity, class, views_of(global, aabb, false));
        }
    }

    // The model batches the model walk left to the draws.
    for queue in walked.iter_mut() {
        all.append(queue);
    }
    all.append(late);
    drawn.judged += all.len();
    judged.clear();
    judged.resize(all.len(), None);
    let judge_part = |e: Entity| {
        let ((entity, _, global, aabb, uncut), part, building, card, muted) = parts.get(e).ok()?;
        let verdict = shown.judge(entity);
        let mut kept = verdict.kept;
        // A card is a world root: its model's verdict is its owner's.
        if let Some(owner) = card
            .filter(|_| verdict.shown && kept)
            .and_then(BillboardCard::follows)
        {
            kept = shown.judge(owner).kept;
        }
        verdict.shown.then(|| Judged {
            entity,
            views: if kept {
                views_of(global, aabb, uncut)
            } else {
                0
            },
            building: building && part.kind == ModelKind::Wmo,
            caster: shadows && !muted,
        })
    };
    ComputeTaskPool::get().scope(|scope| {
        for (batch, out) in all.chunks(BATCH).zip(judged.chunks_mut(BATCH)) {
            let judge_part = &judge_part;
            scope.spawn(async move {
                for (&e, out) in batch.iter().zip(out) {
                    *out = judge_part(e);
                }
            });
        }
    });
    let frame = judge.frame();
    for judged in judged.iter().flatten() {
        let entity = judged.entity;
        let mut mask = judged.views;
        if judged.building {
            if let (Some(frame), Ok(of)) = (&frame, buildings.get(entity)) {
                match judge.verdict(&mut groups, frame, of) {
                    Some(true) => mask = every_view,
                    Some(false) => mask = 0,
                    None => {}
                }
            }
        }
        if judged.caster {
            drawn.casters.push(entity);
        }
        if let Ok(class) = classes.get(entity) {
            draw(drawn, &mut lists, entity, class, mask);
        }
    }

    // The kinds outside the sort table.
    for ((entity, class, global, aabb, uncut), mesh, muted) in &others {
        drawn.judged += 1;
        if !shown.get(entity) {
            continue;
        }
        if shadows && mesh && !muted {
            drawn.casters.push(entity);
        }
        draw(
            drawn,
            &mut lists,
            entity,
            class,
            views_of(global, aabb, uncut),
        );
    }
    raise_flags(&drawn.now, &mut flags);
    trace!(
        "scene draw: {} entities judged, {} drawn, {} building groups judged",
        drawn.judged,
        drawn.now.len(),
        groups.computed()
    );
}

/// Lists `entity` in every view of `mask`, once; whether this call did.
fn draw(
    drawn: &mut Drawn,
    lists: &mut [(&Frustum, Mut<VisibleEntities>)],
    entity: Entity,
    class: &VisibilityClass,
    mask: u32,
) -> bool {
    if mask == 0 || !drawn.add(entity) {
        return false;
    }
    for (i, (_, list)) in lists.iter_mut().enumerate().take(32) {
        if mask & 1 << i != 0 {
            for &class in class.iter() {
                list.push(entity, class);
            }
        }
    }
    true
}

/// Sets the draw flag of every entity of `now`; a flag already up is not marked changed.
fn raise_flags(now: &[Entity], flags: &mut Query<&mut ViewVisibility>) {
    for &entity in now {
        if let Ok(mut flag) = flags.get_mut(entity) {
            if !flag.get() {
                flag.set_visible();
            }
        }
    }
}

/// Whether a light throws the world's shadows: one switched to cast, on the world's own layer.
fn casts_on_world(light: &DirectionalLight, on: Option<&RenderLayers>) -> bool {
    light.shadows_enabled && on.is_none_or(|l| l.intersects(&RenderLayers::default()))
}

/// Fills each cascade's casters from the frame's candidates, on screen or not: those whose box
/// meets the cascade's frustum with its near side open, as a caster may stand before it. The
/// candidates are tested in parallel, as Bevy's own check does.
#[allow(clippy::type_complexity)]
fn fill_cascade_casters(
    mut lights: Query<(
        &DirectionalLight,
        &CascadesFrusta,
        &mut CascadesVisibleEntities,
        &ViewVisibility,
        Option<&RenderLayers>,
    )>,
    casters: Query<
        (&GlobalTransform, Option<&Aabb>, Has<NoFrustumCulling>),
        (With<Mesh3d>, Without<NotShadowCaster>),
    >,
    mut drawn: ResMut<Drawn>,
    mut flags: Query<&mut ViewVisibility, Without<DirectionalLight>>,
) {
    let drawn = &mut *drawn;
    let casters_of = std::mem::take(&mut drawn.casters);
    let from = drawn.now.len();
    for (light, frusta, mut visible, seen, layers) in &mut lights {
        visible
            .entities
            .retain(|view, _| frusta.frusta.contains_key(view));
        for (&view, maps) in &frusta.frusta {
            let lists = visible.entities.entry(view).or_default();
            lists.resize(maps.len(), VisibleMeshEntities::default());
            for list in lists.iter_mut() {
                list.entities.clear();
            }
        }
        if !seen.get() || !casts_on_world(light, layers) {
            continue;
        }
        for (view, maps) in &frusta.frusta {
            let Some(lists) = visible.entities.get_mut(view) else {
                continue;
            };
            let meets_of = |entity: Entity| {
                let Ok((global, aabb, uncut)) = casters.get(entity) else {
                    return 0;
                };
                let world_from_local = global.affine();
                maps.iter()
                    .take(32)
                    .enumerate()
                    .filter(|(_, map)| {
                        aabb.filter(|_| !uncut).is_none_or(|aabb| {
                            map.intersects_obb(aabb, &world_from_local, false, true)
                        })
                    })
                    .fold(0u32, |mask, (i, _)| mask | 1 << i)
            };
            drawn.meets.clear();
            drawn.meets.resize(casters_of.len(), 0);
            ComputeTaskPool::get().scope(|scope| {
                for (batch, out) in casters_of.chunks(BATCH).zip(drawn.meets.chunks_mut(BATCH)) {
                    let meets_of = &meets_of;
                    scope.spawn(async move {
                        for (&e, out) in batch.iter().zip(out) {
                            *out = meets_of(e);
                        }
                    });
                }
            });
            for (at, &entity) in casters_of.iter().enumerate() {
                let meets = drawn.meets[at];
                if meets == 0 {
                    continue;
                }
                for (i, list) in lists.iter_mut().enumerate().take(32) {
                    if meets & 1 << i != 0 {
                        list.entities.push(entity);
                    }
                }
                drawn.add(entity);
            }
        }
    }
    drawn.casters = casters_of;
    for &entity in &drawn.now[from..] {
        if let Ok(mut flag) = flags.get_mut(entity) {
            if !flag.get() {
                flag.set_visible();
            }
        }
    }
}

/// Lowers the draw flag of what the last frame drew and this one does not.
fn lower_flags(mut drawn: ResMut<Drawn>, mut flags: Query<&mut ViewVisibility>) {
    let drawn = &mut *drawn;
    for entity in drawn.last.drain(..) {
        if drawn.stamps.get(slot(entity)) == Some(&drawn.frame) {
            continue;
        }
        if let Ok(mut flag) = flags.get_mut(entity) {
            if flag.get() {
                *flag = ViewVisibility::HIDDEN;
            }
        }
    }
}

/// Fills each layer view's list with every shown subject of its layers, none culled, and lowers the
/// draw flag of a subject no such view draws. A view switched off keeps its list.
#[allow(clippy::type_complexity)] // the subjects' row
pub fn fill_layer_views(
    mut views: Query<(&Camera, &RenderLayers, &mut VisibleEntities)>,
    mut subjects: Query<
        (Entity, &mut ViewVisibility, &VisibilityClass, &RenderLayers),
        Without<Camera>,
    >,
    shown: Shown,
) {
    let mut views: Vec<_> = views
        .iter_mut()
        .filter(|(camera, ..)| camera.is_active)
        .map(|(_, layers, list)| (layers, list))
        .collect();
    for (_, list) in &mut views {
        list.clear_all();
    }
    for (entity, mut flag, class, on) in &mut subjects {
        let mut drawn = false;
        if views.iter().any(|(layers, _)| layers.intersects(on)) && shown.get(entity) {
            for (_, list) in views.iter_mut().filter(|(layers, _)| layers.intersects(on)) {
                drawn = true;
                for &class in class.iter() {
                    list.push(entity, class);
                }
            }
        }
        if drawn && !flag.get() {
            flag.set_visible();
        } else if !drawn && flag.get() {
            *flag = ViewVisibility::HIDDEN;
        }
    }
}

/// The world views' fill ([`fill_world_views`]), in the world render.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewFill;

/// The layer views' fill ([`fill_layer_views`]), after the frame's last writer of a layer view or
/// its subjects.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayerFill;

/// The fills in the places of Bevy's passes.
pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<TerrainCells>()
        .init_resource::<ShownParts>()
        .init_resource::<GroupCulls>()
        .init_resource::<Drawn>()
        .init_resource::<OcclusionQueries>()
        .init_resource::<SortPortalView>()
        .init_resource::<ViewDistance>()
        .add_systems(
            PostUpdate,
            (
                fill_world_views
                    .in_set(ViewFill)
                    .in_set(VisibilitySystems::CheckVisibility),
                fill_cascade_casters
                    .in_set(SimulationLightSystems::CheckLightVisibility)
                    .after(ViewFill),
                lower_flags
                    .after(ViewFill)
                    .after(SimulationLightSystems::CheckLightVisibility),
            )
                // The scene render's draw (`0x4f8ea0`), over the culls' answers.
                .in_set(crate::schedule::WorldWork::Render),
        )
        .add_systems(PostUpdate, fill_layer_views.in_set(LayerFill));
}

/// Takes Bevy's visibility passes out of `PostUpdate` once every plugin has added its systems: the
/// hierarchy propagation, the draw flags' reset, the per-view check, the hidden sweep and the
/// lights' caster checks. Their sets stay, as other systems are ordered against them. An app built
/// without them has none to drop.
pub(crate) fn drop_bevy_passes(app: &mut App) {
    use bevy::light::{check_dir_light_mesh_visibility, check_point_light_mesh_visibility};
    app.edit_schedule(PostUpdate, |schedule| {
        let graph = schedule.graph_mut();
        graph.remove_unbuilt_systems_in_set(VisibilitySystems::VisibilityPropagate);
        graph.remove_unbuilt_systems_in_set(bevy::camera::visibility::check_visibility);
        graph.remove_unbuilt_systems_in_set(VisibilitySystems::MarkNewlyHiddenEntitiesInvisible);
        graph.remove_unbuilt_systems_in_set(check_dir_light_mesh_visibility);
        graph.remove_unbuilt_systems_in_set(check_point_light_mesh_visibility);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::visibility::add_visibility_class;

    use crate::scene_list::tests::{built_queries, camera_at, terrain_chunk};
    use crate::terrain_stream::{FacetMap, FacetModels};
    use crate::wmo_portal::WmoPortalInstance;
    use benilla_assets::coords::wow_to_bevy;
    use benilla_assets::WmoModel;

    struct NoModels;
    impl FacetModels for NoModels {
        fn m2(&self, _: &str) -> Option<std::sync::Arc<benilla_movement::doodad::Model>> {
            None
        }
        fn wmo(&self, _: &str) -> Option<&WmoModel> {
            None
        }
    }

    /// In the view of [`scene`]'s camera, behind it, and to its side.
    const AHEAD: [f32; 3] = [110.0, 90.0, 1.0];
    const BEHIND: [f32; 3] = [0.0, 90.0, 1.0];

    /// The fills over one world camera at WoW `[50, 90, 1]` facing +X, one chunk of terrain in its
    /// view walked by the frame's own chunk cull.
    fn scene() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins(TaskPoolPlugin::default());
        plugin(&mut app);
        app.init_resource::<Assets<WmoModel>>()
            .init_resource::<CameraInteriorClaim>()
            // As Bevy's visibility plugin registers the meshes.
            .register_required_components::<Mesh3d, Visibility>()
            .register_required_components::<Mesh3d, VisibilityClass>()
            .world_mut()
            .register_component_hooks::<Mesh3d>()
            .on_add(add_visibility_class::<Mesh3d>);
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[terrain_chunk(12, 12)], &[], &[], None, &NoModels);
        let (global, frustum, _) = camera_at([50.0, 90.0, 1.0]);
        app.insert_resource(built_queries(&global, 1000.0, &map));
        app.insert_resource(map);
        let camera = app
            .world_mut()
            .spawn((Camera::default(), WorldCamera, Projection::default()))
            .insert((global, frustum))
            .id();
        (app, camera)
    }

    fn cube() -> (Mesh3d, Aabb) {
        (Mesh3d::default(), Aabb::from_min_max(-Vec3::ONE, Vec3::ONE))
    }

    fn at(wow: [f32; 3]) -> GlobalTransform {
        GlobalTransform::from_translation(wow_to_bevy(wow))
    }

    fn part(kind: ModelKind) -> ModelPart {
        ModelPart {
            kind,
            blend: benilla_formats::ModelBlend::Opaque,
        }
    }

    fn listed(app: &App, view: Entity, entity: Entity) -> bool {
        app.world()
            .get::<VisibleEntities>(view)
            .expect("a view")
            .get(std::any::TypeId::of::<Mesh3d>())
            .contains(&entity)
    }

    fn flagged(app: &App, entity: Entity) -> bool {
        app.world()
            .get::<ViewVisibility>(entity)
            .expect("a drawable")
            .get()
    }

    /// Every kind the scene draws reaches the world view's list and its draw flag when the culls
    /// keep it, and none does when they do not: a map chunk by the render-chunk list
    /// (`0x799e80`-`0x799ee2`), a doodad's, a unit's and a GameObject's batch by its model's
    /// verdict, a building's by its group's (`0x79a160`), and liquid, horizon and sky by their own
    /// culls' hide and their box.
    #[test]
    fn every_kind_the_culls_keep_reaches_the_visible_list_and_no_other_does() {
        let (mut app, camera) = scene();
        let chunk = {
            let queries = app.world().resource::<OcclusionQueries>();
            assert!(queries.walked(), "the chunk cull ran");
            queries.render_chunks()[0]
        };
        let group = |lo: [f32; 3], hi: [f32; 3]| benilla_assets::WmoGroupNav {
            flags: 0x8,
            bbox_min: lo,
            bbox_max: hi,
            ref_start: 0,
            ref_count: 0,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        };
        let world = app.world_mut();
        let handle = world.resource_mut::<Assets<WmoModel>>().add(WmoModel {
            group_nav: vec![
                group([105.0, 85.0, 0.0], [115.0, 95.0, 5.0]),
                group([-10.0, 85.0, 0.0], [0.0, 95.0, 5.0]),
            ],
            ..Default::default()
        });
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true; 2],
                interior_fog: vec![false; 2],
                liquid_visited: vec![false; 2],
                views: Vec::new(),
                flooded: vec![None; 2],
            })
            .id();
        let in_group = |g: u16| WmoGroupVis {
            instance: building,
            groups: [g].into(),
        };
        let mut kept = Vec::new();
        let mut cut = Vec::new();
        let listed_cell = TerrainCell::of_chunk(chunk.chunk_x, chunk.chunk_y);
        let other_cell = TerrainCell {
            cell_x: listed_cell.cell_x + 1,
            ..listed_cell
        };
        // The box is no cell's cull: the unlisted cell's is in view, the listed one's is not.
        kept.push((
            "terrain",
            world.spawn((cube(), at(BEHIND), listed_cell)).id(),
        ));
        cut.push(("terrain", world.spawn((cube(), at(AHEAD), other_cell)).id()));
        let doodad = part(ModelKind::Doodad);
        kept.push(("doodad", world.spawn((cube(), at(AHEAD), doodad)).id()));
        cut.push((
            "doodad",
            world
                .spawn((cube(), at(AHEAD), doodad, SceneKept(false)))
                .id(),
        ));
        for (name, kind) in [
            ("unit", ModelKind::Creature),
            ("object", ModelKind::GameObject),
        ] {
            for keep in [true, false] {
                let root = world.spawn((Visibility::Inherited, SceneKept(keep))).id();
                let batch = world
                    .spawn((cube(), at(AHEAD), part(kind), ChildOf(root)))
                    .id();
                if keep { &mut kept } else { &mut cut }.push((name, batch));
            }
        }
        // A building's batch goes by its group, wherever its own box is.
        let wmo = part(ModelKind::Wmo);
        kept.push((
            "building",
            world.spawn((cube(), at(BEHIND), wmo, in_group(0))).id(),
        ));
        cut.push((
            "building",
            world.spawn((cube(), at(AHEAD), wmo, in_group(1))).id(),
        ));
        // Liquid, horizon, sky, spell effects, plates: a mesh of no other kind.
        kept.push(("other", world.spawn((cube(), at(AHEAD))).id()));
        cut.push(("other", world.spawn((cube(), at(BEHIND))).id()));
        cut.push((
            "hidden",
            world.spawn((cube(), at(AHEAD), Visibility::Hidden)).id(),
        ));
        app.update();
        for (name, entity) in &kept {
            assert!(listed(&app, camera, *entity), "a kept {name} is listed");
            assert!(flagged(&app, *entity), "a kept {name} is flagged drawn");
        }
        for (name, entity) in &cut {
            assert!(!listed(&app, camera, *entity), "a cut {name} is not listed");
            assert!(!flagged(&app, *entity), "a cut {name} is not flagged");
        }

        // The next frame's culls leave the doodad out: its flag falls with its list entry.
        let doodad = kept[1].1;
        app.world_mut().entity_mut(doodad).insert(SceneKept(false));
        app.update();
        assert!(!listed(&app, camera, doodad), "a doodad cut next frame");
        assert!(!flagged(&app, doodad), "its flag falls with it");
    }

    /// A sealed room clears the sort table (`0x79aa67`), its render-chunk list with it: no terrain
    /// draws, though its box is in view. Before any scene render the box decides.
    #[test]
    fn a_sealed_room_draws_no_terrain() {
        let (mut app, camera) = scene();
        app.world_mut().resource_mut::<OcclusionQueries>().clear();
        let cell = TerrainCell {
            cell_x: 1,
            cell_y: 1,
        };
        let cell = app.world_mut().spawn((cube(), at(AHEAD), cell)).id();
        app.update();
        assert!(listed(&app, camera, cell), "no list yet: its box decides");
        app.insert_resource(SortPortalView {
            inside: true,
            view_depth: -1.0,
            ..default()
        });
        app.update();
        assert!(!listed(&app, camera, cell) && !flagged(&app, cell));
    }

    /// The listed cell's entity is found as cells come and go: a tile streamed in again takes the
    /// place, and the old one's removal leaves it.
    #[test]
    fn a_cell_streamed_in_again_is_the_one_drawn() {
        let (mut app, camera) = scene();
        let chunk = app.world().resource::<OcclusionQueries>().render_chunks()[0];
        let cell = TerrainCell::of_chunk(chunk.chunk_x, chunk.chunk_y);
        let old = app.world_mut().spawn((cube(), at(AHEAD), cell)).id();
        let new = app.world_mut().spawn((cube(), at(AHEAD), cell)).id();
        app.world_mut().despawn(old);
        app.update();
        assert!(listed(&app, camera, new));
    }

    /// A layer view lists every shown subject of its own layer wherever it stands, and nothing of
    /// the world's or another layer's, and the world view lists no layer's subject: a model frame
    /// draws its whole scene (`0x823cb0`).
    #[test]
    fn a_layer_view_lists_its_own_subjects_alone() {
        let (mut app, camera) = scene();
        let world = app.world_mut();
        let layer = RenderLayers::layer(5);
        let booth = world
            .spawn((Camera::default(), layer.clone(), Transform::default()))
            .id();
        let dark = world
            .spawn((
                Camera {
                    is_active: false,
                    ..default()
                },
                layer.clone(),
            ))
            .id();
        let creature = part(ModelKind::Creature);
        let subject = world
            .spawn((cube(), at(BEHIND), creature, layer.clone()))
            .id();
        let hidden = world
            .spawn((cube(), at(AHEAD), layer, Visibility::Hidden))
            .id();
        let other = world
            .spawn((cube(), at(AHEAD), RenderLayers::layer(6)))
            .id();
        let scenery = world.spawn((cube(), at(AHEAD))).id();
        app.update();
        assert!(listed(&app, booth, subject) && flagged(&app, subject));
        assert!(!listed(&app, booth, hidden) && !flagged(&app, hidden));
        assert!(!listed(&app, booth, other) && !flagged(&app, other));
        assert!(!listed(&app, booth, scenery) && listed(&app, camera, scenery));
        assert!(!listed(&app, camera, subject));
        assert!(
            !listed(&app, dark, subject),
            "a view switched off fills no list"
        );
    }

    /// No candidate is gathered while no light casts on the world: a light that does not cast, or
    /// one on a model frame's own layer, asks for none.
    #[test]
    fn casters_are_gathered_only_for_a_light_that_casts_on_the_world() {
        let (mut app, _) = scene();
        let unit = part(ModelKind::Creature);
        app.world_mut().spawn((cube(), at(AHEAD), unit));
        let light = app.world_mut().spawn(DirectionalLight::default()).id();
        let candidates = |app: &mut App| {
            app.update();
            app.world().resource::<Drawn>().casters.len()
        };
        assert_eq!(candidates(&mut app), 0, "it lights alone");
        let casting = DirectionalLight {
            shadows_enabled: true,
            ..default()
        };
        app.world_mut()
            .entity_mut(light)
            .insert((casting, RenderLayers::layer(5)));
        assert_eq!(candidates(&mut app), 0, "a frame's own");
        app.world_mut().entity_mut(light).remove::<RenderLayers>();
        let muted = (cube(), at(AHEAD), unit, NotShadowCaster);
        app.world_mut().spawn(muted);
        app.world_mut().spawn((cube(), at(AHEAD), unit));
        assert_eq!(candidates(&mut app), 2, "both units, not the muted one");
    }

    /// A cascade's casters are the scene's shown batches that meet its frustum, whether the culls
    /// kept them for the view or not: a unit off screen still throws its shadow into it.
    #[test]
    fn a_cascade_lists_a_shown_caster_the_view_left_out() {
        let (mut app, camera) = scene();
        let (_, frustum, _) = camera_at([50.0, 90.0, 1.0]);
        let world = app.world_mut();
        let mut frusta = CascadesFrusta::default();
        frusta.frusta.insert(camera, vec![frustum]);
        let light = world
            .spawn((
                DirectionalLight {
                    shadows_enabled: true,
                    ..default()
                },
                frusta,
            ))
            .id();
        let unit = part(ModelKind::Creature);
        let root = world.spawn((Visibility::Inherited, SceneKept(false))).id();
        let caster = world.spawn((cube(), at(AHEAD), unit, ChildOf(root))).id();
        let muted = world.spawn((cube(), at(AHEAD), unit, NotShadowCaster)).id();
        let hidden = world
            .spawn((cube(), at(AHEAD), unit, Visibility::Hidden))
            .id();
        let outside = world.spawn((cube(), at([110.0, 900.0, 1.0]), unit)).id();
        app.update();
        assert!(flagged(&app, light), "the renderer reads the shown light");
        let lists = app
            .world()
            .get::<CascadesVisibleEntities>(light)
            .expect("a light");
        let casters = &lists.entities[&camera][0].entities;
        assert!(casters.contains(&caster) && !listed(&app, camera, caster));
        assert!(flagged(&app, caster), "the renderer extracts it");
        assert!(!casters.contains(&muted));
        assert!(!casters.contains(&hidden));
        assert!(!casters.contains(&outside));
    }
}
