//! The world views' visible lists, filled from the scene cull's answers.

use bevy::camera::primitives::{Aabb, Frustum};
use bevy::camera::visibility::{NoFrustumCulling, RenderLayers, VisibilityClass, VisibleEntities};
use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;

use benilla_world::billboard::BillboardCard;
use benilla_world::model_render::{ModelKind, ModelPart};
use benilla_world::scene_draw::{Judged, LeftPart, SceneShown, ShownParts, TerrainCell};
use benilla_world::wmo_portal::WmoGroupVis;

use super::casters::{casts_on_world, Casters};
use super::drawn::Drawn;
use super::groups::GroupJudge;
use super::terrain::ListedTerrain;
use super::views::{Frusta, Lists, WorldView};
use crate::scene_list::GroupCulls;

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

/// How many batches one task judges.
pub(super) const BATCH: usize = 512;

/// Fills each world view's visible list from the scene cull's answers, and gathers what may cast.
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // one fill's kinds
pub(super) fn fill_world_views(
    mut views: Query<(&Frustum, &mut VisibleEntities), WorldView>,
    judge: GroupJudge,
    scene: SceneShown,
    parts: Query<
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
    terrain: ListedTerrain,
    others: Query<(Drawable, Has<Mesh3d>, Has<NotShadowCaster>), OtherKinds>,
    classes: Query<&VisibilityClass>,
    mut shown_parts: ResMut<ShownParts>,
    mut groups: ResMut<GroupCulls>,
    (mut drawn, mut casters): (ResMut<Drawn>, ResMut<Casters>),
    lights: Query<(&DirectionalLight, Option<&RenderLayers>)>,
    mut flags: Query<&mut ViewVisibility>,
) {
    let drawn = &mut *drawn;
    drawn.begin();
    casters.from_world.clear();
    let shadows = lights.iter().any(|(light, on)| casts_on_world(light, on));

    let (frusta, mut lists): (Vec<_>, Vec<_>) = views.iter_mut().unzip();
    let frusta = Frusta(frusta);
    for list in &mut lists {
        list.clear_all();
    }
    let mut lists = Lists(lists);
    if frusta.0.is_empty() && !shadows {
        return;
    }

    terrain.each(
        &judge.occlusion,
        &judge.portal,
        &frusta,
        |cell, class, mask| {
            // A second listed chunk of the same cell adds nothing.
            if scene.shown(cell) && lists.draw(drawn, cell, class, mask) && shadows {
                casters.from_world.push(cell);
            }
        },
    );

    // The model batches the model walk left to the draws, on the verdict it read.
    shown_parts.gather();
    let ShownParts { all, judged, .. } = &mut *shown_parts;
    judged.clear();
    judged.resize(all.len(), None);
    let judge_part = |left: &LeftPart| {
        let ((entity, _, global, aabb, uncut), part, building, card, muted) =
            parts.get(left.entity).ok()?;
        let kept = match left.kept {
            Some(kept) => kept,
            None => {
                let verdict = scene.batch(entity, card);
                if !verdict.shown {
                    return None;
                }
                verdict.kept
            }
        };
        Some(Judged {
            entity,
            views: if kept {
                frusta.meeting(global, aabb, uncut)
            } else {
                0
            },
            // A WMO GameObject's batch is tagged with its group too; a prop's or a pool's is not
            // of these kinds.
            building: building && matches!(part.kind, ModelKind::Wmo | ModelKind::GameObject),
            caster: shadows && !muted,
        })
    };
    ComputeTaskPool::get().scope(|scope| {
        for (batch, out) in all.chunks(BATCH).zip(judged.chunks_mut(BATCH)) {
            let judge_part = &judge_part;
            scope.spawn(async move {
                for (left, out) in batch.iter().zip(out) {
                    *out = judge_part(left);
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
                match judge.verdict(&mut groups, frame, of.instance, &of.groups) {
                    Some(true) => mask = frusta.all(),
                    Some(false) => mask = 0,
                    None => {}
                }
            }
        }
        if judged.caster {
            casters.from_world.push(entity);
        }
        if let Ok(class) = classes.get(entity) {
            lists.draw(drawn, entity, class, mask);
        }
    }

    // The kinds outside the sort table.
    let mut other_kinds = 0usize;
    for ((entity, class, global, aabb, uncut), mesh, muted) in &others {
        other_kinds += 1;
        if !scene.drawn(entity) {
            continue;
        }
        if shadows && mesh && !muted {
            casters.from_world.push(entity);
        }
        lists.draw(drawn, entity, class, frusta.meeting(global, aabb, uncut));
    }
    drawn.raise(0, &mut flags);
    trace!(
        "scene draw: {} model batches and {} others judged, {} drawn, {} building groups judged",
        all.len(),
        other_kinds,
        drawn.count(),
        groups.computed()
    );
}
