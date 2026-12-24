//! A GameObject whose model is a WMO as a placement: 12340 makes it a map object def in the same
//! list as the map's own (`0x711a10` -> `0x7bf120`, tail-linked at `0x7bf1a5`), so the locate, the
//! cull, the room walk and the down-rays go over it as over a building.

use std::sync::Arc;

use bevy::prelude::*;

use benilla_assets::WmoModel;

use super::{
    WmoFootprint, WmoGroupVis, WmoMovedPlacement, WmoPlacementId, WmoPlacementOrder,
    WmoPortalInstance,
};
use crate::terrain_stream::{FacetMap, Placements};
use crate::world_unit::ObjectHidden;

/// The WMO a GameObject shows, on its entity, which becomes the placement.
#[derive(Component, Clone, PartialEq, Debug)]
pub struct WmoObject {
    pub model: Handle<WmoModel>,
    pub guid: u64,
    /// A transform update places it (`0x7b67b0`, for types 11, 15 and 35), which sets its def's
    /// flag `0x400` (`0x7b64f0`).
    pub moves: bool,
}

/// The place [`WmoObject`]'s def took in the defs' order, by its model: kept while the object is
/// hidden, as hiding leaves the def in the list with its flag `0x20` set.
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
    Has<ObjectHidden>,
    Option<&'static mut WmoPortalInstance>,
    Option<&'static WmoObjectDef>,
    Option<&'static WmoPlacementId>,
);

/// Keeps each WMO GameObject's placement: made when its model stands, moved with the object
/// (`0x7b67b0`), and taken down while the object is hidden, as every walk of the defs skips flag
/// `0x20` (`0x7d59b0`, `0x7b6110`).
pub(crate) fn place_wmo_objects(
    mut commands: Commands,
    wmos: Res<Assets<WmoModel>>,
    map: Option<Res<FacetMap>>,
    mut placements: ResMut<Placements>,
    mut objects: Query<PlacedObject>,
    mut gone: RemovedComponents<WmoObject>,
) {
    for (entity, object, at, visibility, hidden, instance, def, id) in &mut objects {
        let hidden = hidden || visibility == Some(&Visibility::Hidden);
        let model = wmos.get(&object.model).filter(|_| !hidden);
        let Some(model) = model else {
            if instance.is_some() {
                commands.entity(entity).queue_silenced(lift);
                placements.note_object_change();
            }
            continue;
        };
        let uid = map.as_ref().and_then(|m| m.wmo_object_uid(object.guid));
        if id.map(|i| i.0) != uid {
            match uid {
                Some(uid) => commands.entity(entity).try_insert(WmoPlacementId(uid)),
                None => commands.entity(entity).try_remove::<WmoPlacementId>(),
            };
        }
        let world_from_local = at.compute_affine();
        if let Some(mut standing) = instance.filter(|i| i.handle == object.model) {
            if standing.world_from_local != world_from_local {
                standing.world_from_local = world_from_local;
                commands
                    .entity(entity)
                    .try_insert(WmoFootprint::of(&standing, model));
            }
            continue;
        }
        let def = match def.filter(|d| d.model == object.model.id()) {
            Some(def) => *def,
            None => WmoObjectDef {
                model: object.model.id(),
                order: WmoPlacementOrder(placements.take_placement_order()),
            },
        };
        let instance = WmoPortalInstance::placed(object.model.clone(), model, world_from_local, 0);
        let mut entity = commands.entity(entity);
        entity.try_insert((WmoFootprint::of(&instance, model), instance, def, def.order));
        if object.moves {
            entity.try_insert(WmoMovedPlacement);
        } else {
            entity.try_remove::<WmoMovedPlacement>();
        }
        placements.note_object_change();
    }
    for entity in gone.read() {
        if let Ok(mut left) = commands.get_entity(entity) {
            left.queue_silenced(lift).try_remove::<WmoObjectDef>();
        }
        placements.note_object_change();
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

    fn world_with(object: impl Fn(Handle<WmoModel>) -> WmoObject) -> (World, Entity) {
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<Placements>();
        let model = world
            .resource_mut::<Assets<WmoModel>>()
            .add(WmoModel::default());
        let entity = world
            .spawn((
                object(model),
                Transform::from_xyz(1.0, 2.0, 3.0),
                Visibility::default(),
            ))
            .id();
        (world, entity)
    }

    fn ship(model: Handle<WmoModel>) -> WmoObject {
        WmoObject {
            model,
            guid: 7,
            moves: true,
        }
    }

    fn step(world: &mut World) {
        world.run_system_once(place_wmo_objects).unwrap();
    }

    /// A GameObject's WMO joins the defs where the object stands and moves with it (`0x7b67b0`);
    /// a transport's carries the moved flag (`0x7b64f0`).
    #[test]
    fn a_wmo_object_is_a_placement_that_moves_with_it() {
        let (mut world, entity) = world_with(ship);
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

    /// Hidden, its def is skipped by every walk (flag `0x20`) and keeps its place in the list.
    #[test]
    fn a_hidden_wmo_object_is_no_placement_and_comes_back_to_its_place() {
        let (mut world, entity) = world_with(ship);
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
}
