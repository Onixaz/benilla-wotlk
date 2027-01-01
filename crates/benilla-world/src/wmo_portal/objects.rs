//! A GameObject whose model is a WMO as a placement: 12340 makes it a map object def in the same
//! list as the map's own (`0x711a10` -> `0x7bf120`, tail-linked at `0x7bf1a5`), so the locate, the
//! cull, the room walk and the down-rays go over it as over a building.

use std::sync::Arc;

use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;

use benilla_assets::WmoModel;

use super::{
    WmoFootprint, WmoGroupVis, WmoMovedPlacement, WmoPlacementId, WmoPlacementOrder,
    WmoPortalInstance, WmoRoom,
};
use crate::liquid::{spawn_wmo_liquids, LiquidAssets, WaterChunkInfo, WmoPool};
use crate::terrain_stream::{FacetMap, Placements};
use crate::world_unit::{MovedObject, ObjectHidden};

/// The WMO a GameObject shows, on its entity, which becomes the placement.
#[derive(Component, Clone, PartialEq, Debug)]
pub struct WmoObject {
    pub model: Handle<WmoModel>,
    pub guid: u64,
    /// The damage state a destructible building shows, each a def of its own; `None` for any other.
    pub state: Option<u8>,
}

/// The place [`WmoObject`]'s def took in the defs' order, by its model: kept while the object is
/// hidden, as hiding leaves the def in the list with its flag `0x20` set, and through a building's
/// damage states, whose defs are all made at once (`0x710be0`).
#[derive(Component, Clone, Copy)]
pub(crate) struct WmoObjectDef {
    model: AssetId<WmoModel>,
    order: WmoPlacementOrder,
}

impl WmoPortalInstance {
    /// A placement of `model` no flood has narrowed yet.
    pub(crate) fn placed(
        handle: Handle<WmoModel>,
        model: &WmoModel,
        world_from_local: bevy::math::Affine3A,
        name_set: u16,
    ) -> Self {
        let groups = model.group_nav.len();
        Self {
            handle,
            world_from_local,
            name_set,
            visible: vec![true; groups],
            // Fogged only once a flood puts the group on the chain.
            interior_fog: vec![false; groups],
            liquid_visited: vec![false; groups],
            views: Vec::new(),
            // MOGP `groupLiquid`: a room wholly submerged, with no liquid grid.
            flooded: model
                .group_nav
                .iter()
                .map(|g| {
                    (g.group_liquid != benilla_formats::NO_GROUP_LIQUID)
                        .then(|| {
                            benilla_formats::LiquidKind::from_nibble((g.group_liquid & 0xf) as u8)
                        })
                        .flatten()
                })
                .collect(),
        }
    }
}

impl WmoGroupVis {
    /// The tag of a batch of the GameObject `object`'s WMO that draws group `group`.
    pub fn of_object(object: Entity, group: u16) -> Self {
        Self {
            instance: object,
            groups: Arc::from([group].as_slice()),
        }
    }
}

type PlacedObject = (
    Entity,
    &'static WmoObject,
    Ref<'static, Transform>,
    Option<&'static Visibility>,
    (Has<ObjectHidden>, Has<MovedObject>),
    Option<&'static mut WmoPortalInstance>,
    Option<&'static mut WmoMovedPlacement>,
    Option<&'static WmoObjectDef>,
    Option<&'static WmoPlacementId>,
);

/// Keeps each WMO GameObject's placement: made when its model stands, moved with the object
/// (`0x7b67b0`), and taken down while the object is hidden, as every walk of the defs skips flag
/// `0x20` (`0x7d59b0`, `0x7b6110`). A [`MovedObject`]'s carries the flag `0x400` (`0x7b64f0`).
pub(crate) fn place_wmo_objects(
    mut commands: Commands,
    wmos: Res<Assets<WmoModel>>,
    map: Option<Res<FacetMap>>,
    mut placements: ResMut<Placements>,
    mut objects: Query<PlacedObject>,
    mut gone: RemovedComponents<WmoObject>,
) {
    for (entity, object, at, visibility, (hidden, moves), instance, marked, def, id) in &mut objects
    {
        let hidden = hidden || visibility == Some(&Visibility::Hidden);
        let model = wmos.get(&object.model).filter(|_| !hidden);
        let Some(model) = model else {
            if instance.is_some() {
                commands.entity(entity).queue_silenced(lift);
                placements.note_object_change();
            }
            continue;
        };
        let part = object.state.unwrap_or(0);
        let uid = map
            .as_ref()
            .and_then(|m| m.wmo_object_uid(object.guid, part));
        if id.map(|i| i.0) != uid {
            match uid {
                Some(uid) => commands.entity(entity).try_insert(WmoPlacementId(uid)),
                None => commands.entity(entity).try_remove::<WmoPlacementId>(),
            };
        }
        let world_from_local = at.compute_affine();
        if let Some(mut standing) = instance.filter(|i| i.handle == object.model) {
            if moves != marked.is_some() {
                mark(&mut commands.entity(entity), moves);
                placements.note_object_change();
            }
            if standing.world_from_local != world_from_local {
                // A move is told by the mark: the instance's own change re-judges every batch that
                // stands still.
                match marked {
                    Some(mut marked) => {
                        marked.set_changed();
                        standing.bypass_change_detection().world_from_local = world_from_local;
                    }
                    None => standing.world_from_local = world_from_local,
                }
                commands
                    .entity(entity)
                    .try_insert(WmoFootprint::of(&standing, model));
            }
            continue;
        }
        let def = WmoObjectDef {
            model: object.model.id(),
            order: match def {
                Some(d) if d.model == object.model.id() || object.state.is_some() => d.order,
                _ => WmoPlacementOrder(placements.take_placement_order()),
            },
        };
        let instance = WmoPortalInstance::placed(object.model.clone(), model, world_from_local, 0);
        let mut entity = commands.entity(entity);
        entity.try_insert((WmoFootprint::of(&instance, model), instance, def, def.order));
        mark(&mut entity, moves);
        placements.note_object_change();
    }
    for entity in gone.read() {
        if objects.contains(entity) {
            continue; // it shows another WMO already, which the walk above placed
        }
        if let Ok(mut left) = commands.get_entity(entity) {
            left.queue_silenced(lift).try_remove::<WmoObjectDef>();
        }
        placements.note_object_change();
    }
}

/// Sets or clears a def's flag `0x400`.
fn mark(entity: &mut EntityCommands, moved: bool) {
    if moved {
        entity.try_insert(WmoMovedPlacement);
    } else {
        entity.try_remove::<WmoMovedPlacement>();
    }
}

/// The liquid of a placed [`WmoObject`]'s groups, each surface with its group: world roots, as a
/// placed building's are, which follow the object and go with this.
#[derive(Component)]
#[component(on_replace = drain_pools)]
pub(crate) struct ObjectPools {
    model: AssetId<WmoModel>,
    /// Where the surfaces' footprints were last placed.
    at: bevy::math::Affine3A,
    surfaces: Vec<(Entity, u16)>,
}

/// Gives each WMO GameObject's placement its groups' liquid, as the liquid pass draws a group
/// whatever def it is in (`0x793d20`), and the liquid query reads it where the def stands
/// (`0x7a09d0`); both go with the placement. Its MOLT fixtures get no lights: nothing in 12340 fills
/// a def's light list, which `0x7b5d00` clears.
#[allow(clippy::type_complexity)] // the placed objects and the lifted ones
pub(crate) fn pool_wmo_objects(
    mut commands: Commands,
    wmos: Res<Assets<WmoModel>>,
    liquids: Option<Res<LiquidAssets>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut placed: Query<
        (
            Entity,
            &WmoPortalInstance,
            &Transform,
            &WmoPlacementOrder,
            Option<&mut ObjectPools>,
        ),
        With<WmoObjectDef>,
    >,
    lifted: Query<Entity, (With<ObjectPools>, Without<WmoPortalInstance>)>,
) {
    for entity in &lifted {
        commands.entity(entity).try_remove::<ObjectPools>();
    }
    for (entity, instance, at, order, pools) in &mut placed {
        let Some(model) = wmos.get(&instance.handle) else {
            continue;
        };
        let pool = |group: u16| {
            WmoPool::new(
                Some(WmoRoom {
                    instance: entity,
                    group,
                }),
                (order.0, group),
                at,
                model.group_bounds.get(usize::from(group)),
            )
        };
        if let Some(mut pools) = pools {
            if pools.model == instance.handle.id() {
                if pools.at != instance.world_from_local {
                    pools.at = instance.world_from_local;
                    for &(surface, group) in &pools.surfaces {
                        if let Some(Some(lq)) = model.group_liquids.get(usize::from(group)) {
                            commands
                                .entity(surface)
                                .try_insert((*at, WaterChunkInfo::of_pool(lq, at, pool(group))));
                        }
                    }
                }
                continue;
            }
        }
        let mut surfaces = Vec::new();
        for (group, lq) in model.group_liquids.iter().enumerate() {
            let Some(lq) = lq else { continue };
            let group = group as u16;
            let mut spawned = Vec::new();
            spawn_wmo_liquids(
                &mut commands,
                std::iter::once(lq),
                liquids.as_deref(),
                &mut meshes,
                *at,
                model
                    .group_bounds
                    .get(usize::from(group))
                    .is_some_and(|g| g.interior),
                pool(group),
                &model.material_diff_color,
                &mut spawned,
            );
            for surface in spawned {
                commands
                    .entity(surface)
                    .insert(WmoGroupVis::of_object(entity, group));
                surfaces.push((surface, group));
            }
        }
        commands.entity(entity).try_insert(ObjectPools {
            model: instance.handle.id(),
            at: instance.world_from_local,
            surfaces,
        });
    }
}

fn drain_pools(mut world: DeferredWorld, ctx: HookContext) {
    let surfaces = world
        .get::<ObjectPools>(ctx.entity)
        .map(|p| p.surfaces.clone())
        .unwrap_or_default();
    let mut commands = world.commands();
    for (surface, _) in surfaces {
        commands.entity(surface).try_despawn();
    }
}

/// Takes the placement down, leaving the object.
fn lift(mut entity: EntityWorldMut) {
    entity.remove::<(
        WmoPortalInstance,
        WmoFootprint,
        WmoPlacementId,
        WmoPlacementOrder,
        WmoMovedPlacement,
    )>();
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    /// A ship, whose transform updates place it, at a point.
    fn ship_world() -> (World, Entity) {
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<Placements>();
        let model = world
            .resource_mut::<Assets<WmoModel>>()
            .add(WmoModel::default());
        let entity = world
            .spawn((
                WmoObject {
                    model,
                    guid: 7,
                    state: None,
                },
                MovedObject,
                Transform::from_xyz(1.0, 2.0, 3.0),
                Visibility::default(),
            ))
            .id();
        (world, entity)
    }

    fn step(world: &mut World) {
        world.run_system_once(place_wmo_objects).unwrap();
    }

    /// A GameObject's WMO joins the defs where the object stands and moves with it (`0x7b67b0`);
    /// a transport's carries the moved flag (`0x7b64f0`).
    #[test]
    fn a_wmo_object_is_a_placement_that_moves_with_it() {
        let (mut world, entity) = ship_world();
        step(&mut world);
        let at = |world: &World| {
            let inst = world.get::<WmoPortalInstance>(entity).expect("placed");
            Vec3::from(inst.world_from_local.translation)
        };
        assert_eq!(at(&world), Vec3::new(1.0, 2.0, 3.0));
        assert!(world.get::<WmoMovedPlacement>(entity).is_some());
        assert!(world.get::<WmoFootprint>(entity).is_some());
        world.get_mut::<Transform>(entity).unwrap().translation.x = 9.0;
        step(&mut world);
        assert_eq!(at(&world), Vec3::new(9.0, 2.0, 3.0));
    }

    /// The flag `0x400` comes with the first transform update after a building was made, a rebuilt
    /// one's (`0x70e50e` -> `0x7b64f0`), and a move under it leaves the instance's change mark be.
    #[test]
    fn a_moves_mark_is_the_flags_and_not_the_instances() {
        let (mut world, entity) = ship_world();
        world.entity_mut(entity).remove::<MovedObject>();
        step(&mut world);
        assert!(world.get::<WmoMovedPlacement>(entity).is_none());
        world.entity_mut(entity).insert(MovedObject);
        step(&mut world);
        assert!(world.get::<WmoMovedPlacement>(entity).is_some());

        world.clear_trackers();
        world.get_mut::<Transform>(entity).unwrap().translation.x = 9.0;
        step(&mut world);
        let changed = |world: &World| {
            let entity = world.entity(entity);
            (
                entity.get_ref::<WmoPortalInstance>().unwrap().is_changed(),
                entity.get_ref::<WmoMovedPlacement>().unwrap().is_changed(),
            )
        };
        assert_eq!(changed(&world), (false, true));
    }

    /// Hidden, its def is skipped by every walk (flag `0x20`) and keeps its place in the list.
    #[test]
    fn a_hidden_wmo_object_is_no_placement_and_comes_back_to_its_place() {
        let (mut world, entity) = ship_world();
        step(&mut world);
        let order = *world.get::<WmoPlacementOrder>(entity).unwrap();
        world.resource_mut::<Placements>().take_placement_order();
        *world.get_mut::<Visibility>(entity).unwrap() = Visibility::Hidden;
        step(&mut world);
        assert!(world.get::<WmoPortalInstance>(entity).is_none());
        assert!(world.get::<WmoPlacementOrder>(entity).is_none());
        *world.get_mut::<Visibility>(entity).unwrap() = Visibility::Inherited;
        world.entity_mut(entity).insert(ObjectHidden);
        step(&mut world);
        assert!(world.get::<WmoPortalInstance>(entity).is_none());
        world.entity_mut(entity).remove::<ObjectHidden>();
        step(&mut world);
        assert!(world.get::<WmoPortalInstance>(entity).is_some());
        assert_eq!(world.get::<WmoPlacementOrder>(entity), Some(&order));
    }

    /// One that shows another WMO is a new def at the list's end, as fast as its model stands; one
    /// that shows none leaves.
    #[test]
    fn a_swapped_wmo_object_is_a_new_def() {
        let (mut world, entity) = ship_world();
        let mut place = bevy::ecs::schedule::Schedule::default();
        place.add_systems(place_wmo_objects);
        place.run(&mut world);
        let first = world.get::<WmoPlacementOrder>(entity).unwrap().0;
        let model = world
            .resource_mut::<Assets<WmoModel>>()
            .add(WmoModel::default());
        world.entity_mut(entity).remove::<WmoObject>();
        world.entity_mut(entity).insert(WmoObject {
            model: model.clone(),
            guid: 7,
            state: None,
        });
        place.run(&mut world);
        let standing = world.get::<WmoPortalInstance>(entity).expect("placed");
        assert_eq!(standing.handle, model);
        assert!(world.get::<WmoPlacementOrder>(entity).unwrap().0 > first);
        world.entity_mut(entity).remove::<WmoObject>();
        place.run(&mut world);
        assert!(world.get::<WmoPortalInstance>(entity).is_none());
        assert!(world.get::<WmoObjectDef>(entity).is_none());
    }

    /// A model with one flat 10-yd pool in its one group, and the assets that draw it.
    fn pooled_world() -> (World, Entity) {
        let (mut world, entity) = ship_world();
        world.init_resource::<Assets<Mesh>>();
        world.insert_resource(crate::liquid::LiquidAssets::drawing_still());
        let positions = [[0.0, 0.0], [10.0, 0.0], [0.0, 10.0], [10.0, 10.0]];
        let pool = benilla_formats::LiquidMesh {
            grid: [2, 2],
            wet: vec![true],
            shared: vec![false],
            positions: positions.map(|[x, y]| [x, y, 1.0]).to_vec(),
            uvs: vec![[0.0; 2]; 4],
            depths: vec![1.0; 4],
            indices: vec![0, 1, 2, 2, 1, 3],
            liquid_type: 1,
            material_id: None,
            height_range: None,
            kind: benilla_formats::LiquidKind::Still,
        };
        let model = world.get::<WmoObject>(entity).unwrap().model.clone();
        world
            .resource_mut::<Assets<WmoModel>>()
            .get_mut(&model)
            .unwrap()
            .group_liquids = vec![Some(pool)];
        (world, entity)
    }

    fn pool_step(world: &mut World) {
        step(world);
        world.run_system_once(pool_wmo_objects).unwrap();
    }

    /// The liquid pass draws a GameObject's groups as a building's (`0x793d20`), and the liquid
    /// query reads them where the def stands (`0x7a09d0`).
    #[test]
    fn a_wmo_objects_pool_follows_it_and_goes_with_its_placement() {
        let (mut world, entity) = pooled_world();
        pool_step(&mut world);
        let surfaces = |world: &mut World| {
            world
                .query::<(&WaterChunkInfo, &Transform, &WmoGroupVis)>()
                .iter(world)
                .map(|(info, at, room)| {
                    assert_eq!(room.instance, entity);
                    let [x, y, _] = benilla_assets::coords::bevy_to_wow(at.translation);
                    (at.translation, info.surface_z_at(x + 5.0, y + 5.0))
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            surfaces(&mut world),
            [(Vec3::new(1.0, 2.0, 3.0), Some(3.0))],
            "a yard over the object's own height"
        );
        let moved = Vec3::new(101.0, 7.0, -40.0);
        world.get_mut::<Transform>(entity).unwrap().translation = moved;
        pool_step(&mut world);
        assert_eq!(surfaces(&mut world), [(moved, Some(8.0))]);
        *world.get_mut::<Visibility>(entity).unwrap() = Visibility::Hidden;
        pool_step(&mut world);
        assert!(surfaces(&mut world).is_empty(), "a hidden def has none");
        *world.get_mut::<Visibility>(entity).unwrap() = Visibility::Inherited;
        pool_step(&mut world);
        assert_eq!(surfaces(&mut world).len(), 1);
        world.despawn(entity);
        assert!(surfaces(&mut world).is_empty(), "nor has a removed one");
    }
}
