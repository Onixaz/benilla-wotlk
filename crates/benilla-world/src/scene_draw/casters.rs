//! Each shadow cascade's casters, from the candidates the world views' fill gathered.

use bevy::camera::primitives::{Aabb, CascadesFrusta};
use bevy::camera::visibility::{
    CascadesVisibleEntities, NoFrustumCulling, RenderLayers, VisibleMeshEntities,
};
use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;

use super::drawn::Drawn;
use super::world_view::BATCH;

/// The cascades' candidates, while a light casts.
#[derive(Resource, Default)]
pub(super) struct Casters {
    /// What the scene draws, and the models left out that a map takes.
    pub from_world: Vec<Entity>,
    /// Per candidate, the maps of one view it meets; the buffer is kept between frames.
    meets: Vec<u32>,
}

/// Whether a light throws the world's shadows: one switched to cast, on the world's own layer.
pub(super) fn casts_on_world(light: &DirectionalLight, on: Option<&RenderLayers>) -> bool {
    light.shadows_enabled && on.is_none_or(|l| l.intersects(&RenderLayers::default()))
}

/// Fills each cascade's casters from the frame's candidates, on screen or not: those whose box
/// meets the cascade's frustum with its near side open, as a caster may stand before it. The
/// candidates are tested in parallel, as Bevy's own check does.
#[allow(clippy::type_complexity)]
pub(super) fn fill_cascade_casters(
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
    mut candidates: ResMut<Casters>,
    mut drawn: ResMut<Drawn>,
    mut flags: Query<&mut ViewVisibility, Without<DirectionalLight>>,
) {
    let Casters { from_world, meets } = &mut *candidates;
    let from = drawn.count();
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
            meets.clear();
            meets.resize(from_world.len(), 0);
            ComputeTaskPool::get().scope(|scope| {
                for (batch, out) in from_world.chunks(BATCH).zip(meets.chunks_mut(BATCH)) {
                    let meets_of = &meets_of;
                    scope.spawn(async move {
                        for (&e, out) in batch.iter().zip(out) {
                            *out = meets_of(e);
                        }
                    });
                }
            });
            for (&entity, &meets) in from_world.iter().zip(meets.iter()) {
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
    drawn.raise(from, &mut flags);
}
