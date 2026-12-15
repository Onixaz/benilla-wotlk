//! The streamed game objects the map's facet query links and answers (`0x7c2e70`, `0x4f6560`):
//! each GameObject with an M2 display, its placement as the reference builds its matrix
//! (`0x70cbe0`), whether its type may be solid now, and whether it is placed as a doodad of its own
//! (a transport or trapdoor, `0x711a10`), and the WMO group its link cast hit; and each GameObject
//! with a WMO display, which the map places as a map object of its own (`0x783500`). Published
//! ahead of the world's stream stage in the order the objects came.

use benilla_assets::coords::{bevy_rotation_to_wow, bevy_to_wow};
use benilla_movement::math::{Matrix, Vec3 as MVec3};
use benilla_movement::object::object_matrix;
use benilla_world::terrain_stream::{FacetObject, FacetObjects, FacetWmoObject, FacetWmoObjects};
use benilla_world::wmo_portal::{UnitWmoRoom, WmoPlacementId};
use bevy::prelude::*;

use crate::entities::GameObjects;
use crate::net::{Guid, NetEntity, ObjectStore};
use crate::transport::DeckPassenger;
use benilla_protocol::EntityKind;

/// GameObject types (`GameObjects.dbc` type ids) the facet query reads by kind.
const DOOR: u32 = 0;
const TRANSPORT: u32 = 11;
const MO_TRANSPORT: u32 = 15;
const DESTRUCTIBLE_BUILDING: u32 = 33;
const TRAPDOOR: u32 = 35;
/// A GameObject state: ready, a door's closed (`0x70d8d0` against anim state 1).
const STATE_READY: u32 = 1;

/// A GameObject's create block: its position and facing as the wire gave them, in WoW
/// coordinates, and its place in the order the creates came, the order the reference links them in
/// (`0x781a10`).
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct WirePosition {
    pub(crate) at: [f32; 3],
    pub(crate) facing: f32,
    pub(crate) order: u64,
}

impl WirePosition {
    /// The next create's.
    pub(crate) fn next(at: [f32; 3], facing: f32) -> Self {
        static ORDER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let order = ORDER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self { at, facing, order }
    }
}

pub(crate) struct FacetObjectsPlugin;

impl Plugin for FacetObjectsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FacetObjects>()
            .init_resource::<FacetWmoObjects>()
            .add_systems(
                Update,
                // In the area of interest (`0x780860` at `0x783209`), ahead of the facet map's feed.
                publish_facet_objects
                    .in_set(crate::game_loop::StreamStep::Interest)
                    .before(benilla_world::schedule::WorldStage::Stream),
            );
    }
}

/// Whether an object of `go_type` in `state` may be solid (`0x70d8d0`, `0x427a90`, `0x8a1420`): a
/// door while closed, never a transport's, a trapdoor's or a destructible building's world
/// object, any other type always.
fn solid(go_type: u32, state: Option<u32>) -> bool {
    match go_type {
        DOOR => state == Some(STATE_READY),
        TRANSPORT | MO_TRANSPORT | DESTRUCTIBLE_BUILDING | TRAPDOOR => false,
        _ => true,
    }
}

/// Whether a model path names an M2, which a map entity or doodad can hold.
fn is_m2(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".m2") || p.ends_with(".mdx") || p.ends_with(".mdl")
}

/// Whether a model path names a WMO, which the map places as a map object (`0x783500` compares
/// the extension past the last dot).
fn is_wmo(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("wmo"))
}

/// Whether a GameObject type moves its world object itself and gives it its guid (`0x711a10`): a
/// lift, a ship or a trapdoor, whose def follows the object's own matrix (`0x77fdd0`).
pub(crate) fn moves_world_object(go_type: u32) -> bool {
    matches!(go_type, TRANSPORT | MO_TRANSPORT | TRAPDOOR)
}

/// A moving world object's matrix (`0x7b67b0`): the object's pose as drawn, its position and its
/// rotation, with no scale.
pub(crate) fn world_object_matrix(t: &Transform) -> Matrix {
    let [x, y, z] = bevy_to_wow(t.translation);
    object_matrix(MVec3::new(x, y, z), bevy_rotation_to_wow(t.rotation), 1.0)
}

/// A WMO GameObject's def: a moving one by its own matrix and with its guid as the faces' id; any
/// other at its create position turned about z by its facing (`0x7bf120`), id 0. A destructible
/// building places none here (`0x711a10` skips type 33).
fn wmo_object(
    guid: u64,
    model: &str,
    go_type: u32,
    transform: &Transform,
    wire: Option<&WirePosition>,
) -> Option<FacetWmoObject> {
    if go_type == DESTRUCTIBLE_BUILDING {
        return None;
    }
    let (matrix, id) = match wire {
        Some(w) if !moves_world_object(go_type) => {
            let (s, c) = (w.facing * 0.5).sin_cos();
            let [x, y, z] = w.at;
            (object_matrix(MVec3::new(x, y, z), [0.0, 0.0, s, c], 1.0), 0)
        }
        _ => (
            world_object_matrix(transform),
            if moves_world_object(go_type) { guid } else { 0 },
        ),
    };
    Some(FacetWmoObject {
        guid,
        model: model.to_string(),
        matrix,
        id,
    })
}

/// What a streamed object is read by.
type StreamedObject = (
    &'static Guid,
    &'static NetEntity,
    &'static ObjectStore,
    &'static Transform,
    Option<&'static WirePosition>,
    Option<&'static DeckPassenger>,
    Option<&'static UnitWmoRoom>,
);

/// The game objects as they stand, in the order they came.
fn publish_facet_objects(
    mut out: ResMut<FacetObjects>,
    mut out_wmos: ResMut<FacetWmoObjects>,
    mut order: Local<Vec<u64>>,
    gos: Option<Res<GameObjects>>,
    objects: Query<StreamedObject>,
    placements: Query<&WmoPlacementId>,
) {
    let Some(gos) = gos else { return };
    let mut now: Vec<(u64, FacetObject)> = Vec::new();
    let mut wmos: Vec<(u64, FacetWmoObject)> = Vec::new();
    for (guid, net, store, transform, wire, deck, room) in &objects {
        if net.kind != EntityKind::GameObject || deck.is_some() {
            continue;
        }
        let Some(model) = net.display_id.and_then(|d| gos.model_path(d)) else {
            continue;
        };
        let fields = &store.0;
        let go_type = fields.gameobject_type_id() as u32;
        if is_wmo(model) {
            if let Some(o) = wmo_object(guid.0, model, go_type, transform, wire) {
                wmos.push((wire.map_or(u64::MAX, |w| w.order), o));
            }
            continue;
        }
        if !is_m2(model) {
            continue;
        }
        // A lift moves along its path: its place is where the transport tick put it.
        let position = match (go_type, wire) {
            (TRANSPORT, _) | (_, None) => bevy_to_wow(transform.translation),
            (_, Some(w)) => w.at,
        };
        now.push((
            wire.map_or(u64::MAX, |w| w.order),
            FacetObject {
                guid: guid.0,
                model: model.to_string(),
                position,
                rotation: fields.gameobject_rotation().unwrap_or([0.0, 0.0, 0.0, 1.0]),
                scale: net.scale,
                go_type,
                id: guid.0,
                solid: solid(go_type, fields.gameobject_state()),
                doodad: matches!(go_type, TRANSPORT | TRAPDOOR),
                // The group its link cast hit (`0x7c28f0`), by its placement's unique id.
                room: room.and_then(UnitWmoRoom::room).and_then(|r| {
                    let id = placements.get(r.instance).ok()?;
                    Some((id.0, u32::from(r.group)))
                }),
            },
        ));
    }
    // The order they came: those held keep theirs, new ones follow in create order.
    now.sort_by_key(|(order, _)| *order);
    let present: std::collections::HashSet<u64> = now.iter().map(|(_, o)| o.guid).collect();
    order.retain(|g| present.contains(g));
    for (_, o) in &now {
        if !order.contains(&o.guid) {
            order.push(o.guid);
        }
    }
    let by_guid: std::collections::HashMap<u64, FacetObject> =
        now.into_iter().map(|(_, o)| (o.guid, o)).collect();
    let list: Vec<FacetObject> = order
        .iter()
        .filter_map(|g| by_guid.get(g).cloned())
        .collect();
    if out.0 != list {
        out.0 = list;
    }
    // The defs join the map's list in the order the objects came (`0x7bf120` links each to the
    // tail).
    wmos.sort_by_key(|(order, _)| *order);
    let wmos: Vec<FacetWmoObject> = wmos.into_iter().map(|(_, o)| o).collect();
    if out_wmos.0 != wmos {
        out_wmos.0 = wmos;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_door_is_solid_only_while_closed_and_a_world_object_never() {
        assert!(solid(DOOR, Some(STATE_READY)));
        assert!(!solid(DOOR, Some(0)));
        assert!(!solid(TRANSPORT, Some(STATE_READY)));
        assert!(!solid(TRAPDOOR, Some(STATE_READY)));
        assert!(solid(3, Some(0)));
    }

    #[test]
    fn a_wmo_display_is_a_map_object_and_a_transport_gives_its_guid() {
        assert!(is_wmo("World\\wmo\\transports\\ship.WMO"));
        assert!(!is_wmo("World\\Generic\\Door.m2"));
        let t =
            Transform::from_translation(benilla_assets::coords::wow_to_bevy([10.0, 20.0, 30.0]))
                .with_rotation(Quat::from_rotation_y(0.5));
        let wire = WirePosition::next([1.0, 2.0, 3.0], 0.5);
        let ship = wmo_object(7, "ship.wmo", MO_TRANSPORT, &t, Some(&wire)).unwrap();
        assert_eq!(ship.id, 7);
        assert_eq!(&ship.matrix.rows[3][..3], &[10.0, 20.0, 30.0]);
        let still = wmo_object(8, "hut.wmo", 5, &t, Some(&wire)).unwrap();
        assert_eq!(still.id, 0);
        assert_eq!(&still.matrix.rows[3][..3], &[1.0, 2.0, 3.0]);
        assert!(wmo_object(9, "wall.wmo", DESTRUCTIBLE_BUILDING, &t, Some(&wire)).is_none());
    }

    #[test]
    fn only_an_m2_display_is_linked() {
        assert!(is_m2("World\\Generic\\Door.MDX"));
        assert!(is_m2("x.m2"));
        assert!(!is_m2("World\\wmo\\transports\\ship.wmo"));
    }
}
