//! The streamed game objects the map's facet query links and answers (`0x7c2e70`, `0x4f6560`):
//! each GameObject with an M2 display, its placement as the reference builds its matrix
//! (`0x70cbe0`), whether its type may be solid now, and whether it is placed as a doodad of its own
//! (a transport or trapdoor, `0x711a10`), and the WMO group its link cast hit; and each GameObject
//! with a WMO display, which the map places as a map object of its own (`0x783500`), a
//! destructible building as one for each damage state ([`BuildingDefs`]). Published ahead of the
//! world's stream stage in the order the objects came.

use benilla_assets::coords::{bevy_rotation_to_wow, bevy_to_wow, wow_to_bevy};
use benilla_movement::math::{Matrix, Vec3 as MVec3};
use benilla_movement::object::object_matrix;
use benilla_world::decal::ModelFaces;
use benilla_world::terrain_stream::{
    FacetMap, FacetObject, FacetObjects, FacetWmoObject, FacetWmoObjects,
};
use benilla_world::wmo_portal::{UnitWmoRoom, WmoPlacementId};
use benilla_world::world_unit::MovedObject;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::collections::HashMap;

use crate::game_world::transport::DeckPassenger;
use crate::units::entities::destructible::{
    tend_building_defs, BuildingDefs, DestructibleBuilding,
};
use crate::units::entities::GameObjects;
use benilla_protocol::field::{gameobject_state_of, FIELD_GAMEOBJECT_BYTES_1};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::EntityKind;
use benilla_session::net::{FieldChanged, Guid, NetEntity, ObjectStore};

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
            .add_message::<FieldChanged>()
            // In the poll, ahead of the movement idle, whose mover reads the door set.
            .add_systems(
                Update,
                set_door_solid_bits.in_set(crate::game_loop::NetStep::Handlers),
            )
            .add_systems(
                Update,
                // In the area of interest (`0x780860` at `0x783209`), ahead of the facet map's feed.
                publish_facet_objects
                    .in_set(crate::game_loop::StreamStep::Interest)
                    .before(benilla_world::schedule::WorldStage::Stream),
            )
            .add_systems(
                Update,
                // The mark goes on the lift's doodad as it is made (`0x711a10`, at `0x711a64`):
                // beside the feed above that hands the map that doodad, so both arrive together.
                attach_lift_faces
                    .in_set(crate::game_loop::StreamStep::Interest)
                    .before(benilla_world::schedule::WorldStage::Stream),
            )
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
                // The packets' handlers swap a building's defs (`0x70dfa0`), so our mover, which
                // runs in the movement idle after them, meets the state they left.
                tend_building_defs
                    .before(benilla_world::schedule::WorldStage::Input)
                    .run_if(any_with_component::<DestructibleBuilding>),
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

/// Sets a door's solid bit in its state change (`0x70d8ec`), on the object the map holds; one yet to
/// join comes with its state.
fn set_door_solid_bits(
    mut edges: MessageReader<FieldChanged>,
    doors: Query<(&Guid, &ObjectStore)>,
    mut map: ResMut<FacetMap>,
) {
    for e in edges.read() {
        if e.kind != ObjectType::GameObject || e.index != FIELD_GAMEOBJECT_BYTES_1 {
            continue;
        }
        let state = gameobject_state_of(e.new);
        if state == gameobject_state_of(e.old) {
            continue;
        }
        let Ok((guid, store)) = doors.get(e.entity) else {
            continue;
        };
        if store.0.gameobject_type_id() as u32 == DOOR {
            map.set_door_solid(guid.0, solid(DOOR, Some(state)));
        }
    }
}

/// Whether a model path names an M2, which a map entity or doodad can hold.
fn is_m2(path: &str) -> bool {
    has_ext(path, ".m2") || has_ext(path, ".mdx") || has_ext(path, ".mdl")
}

/// Whether `path` ends in `ext`, ASCII case ignored.
fn has_ext(path: &str, ext: &str) -> bool {
    let (p, e) = (path.as_bytes(), ext.as_bytes());
    p.len() >= e.len() && p[p.len() - e.len()..].eq_ignore_ascii_case(e)
}

/// Whether a model path names a WMO, which the map places as a map object (`0x783500` compares
/// the extension past the last dot).
pub(crate) fn is_wmo(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("wmo"))
}

/// The model-local faces of a lift's drawn model, by model path, read once each: `None` for one
/// that does not read or has none.
#[derive(Default)]
struct LiftFaces(HashMap<String, Option<ModelFaces>>);

impl LiftFaces {
    fn of(&mut self, assets: &benilla_assets::WorldAssets, path: &str) -> Option<&ModelFaces> {
        use benilla_assets::LockRecover;
        self.0
            .entry(path.to_owned())
            .or_insert_with(|| {
                let mut chain = assets.chain.lock_recover();
                let faces = benilla_formats::load_m2_lift_decal_faces(&mut chain, path)
                    .map_err(|e| warn!("lift decal faces of {path}: {e:#}"))
                    .ok()?;
                lift_faces(&faces)
            })
            .as_ref()
    }
}

/// Faces in raw model space as a model's in Bevy's space; `None` for none.
fn lift_faces(faces: &benilla_formats::CollisionMesh) -> Option<ModelFaces> {
    let corner = |i: u32| wow_to_bevy(faces.positions[i as usize]);
    let tris = faces.indices.as_chunks::<3>().0;
    ModelFaces::new(tris.iter().map(|t| t.map(corner)).collect())
}

/// Gives each lift whose model is an M2 the faces its decal pass draws (`0x829aa0`), which the
/// decals with bit 0 of their mode land on where the map lists the lift in a building
/// ([`benilla_world::decal::LiftDecalSurface`]). Only a lift's own M2 carries the map's mark for
/// it (`0x711a5b` -> `0x77fe00`); one that turns into another type or display loses or changes
/// them.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn attach_lift_faces(
    mut commands: Commands,
    assets: Option<Res<benilla_assets::WorldAssets>>,
    gos: Option<Res<GameObjects>>,
    mut faces: Local<LiftFaces>,
    objects: Query<
        (
            Entity,
            &Guid,
            &NetEntity,
            &ObjectStore,
            Option<&benilla_world::decal::LiftDecalSurface>,
        ),
        Or<(Changed<NetEntity>, Changed<ObjectStore>)>,
    >,
) {
    let (Some(assets), Some(gos)) = (assets, gos) else {
        return;
    };
    for (entity, guid, net, store, held) in &objects {
        let model = (net.kind == EntityKind::GameObject
            && store.0.gameobject_type_id() == TRANSPORT as i32)
            .then(|| net.display_id.and_then(|d| gos.model_path(d)))
            .flatten()
            .filter(|path| is_m2(path));
        let surface = model.and_then(|path| faces.of(&assets, path));
        match (surface, held) {
            (Some(surface), held) => {
                // The same faces again leave the projections made on them alone.
                if held.is_none_or(|h| !h.faces.is(surface)) {
                    commands
                        .entity(entity)
                        .insert(benilla_world::decal::LiftDecalSurface {
                            guid: guid.0,
                            faces: surface.clone(),
                        });
                }
            }
            (None, Some(_)) => {
                commands
                    .entity(entity)
                    .remove::<benilla_world::decal::LiftDecalSurface>();
            }
            (None, None) => {}
        }
    }
}

/// Whether a GameObject type moves its world object itself and gives it its guid (`0x711a10`): a
/// lift, a ship or a trapdoor, whose def follows the object's own matrix (`0x77fdd0`).
pub(crate) fn moves_world_object(go_type: u32) -> bool {
    matches!(go_type, TRANSPORT | MO_TRANSPORT | TRAPDOOR)
}

/// Marks an object whose type places its model again as it is made ([`moves_world_object`]): a lift
/// (`0x70b5c0`), a ship (`0x711b50`) and a trapdoor (`0x70d980`) from their create on, whether they
/// ever move or not.
pub(crate) fn tag_moved(entity: &mut EntityCommands, kind: EntityKind, type_id: i32) {
    if kind == EntityKind::GameObject && u32::try_from(type_id).is_ok_and(moves_world_object) {
        entity.insert(MovedObject);
    }
}

/// A moving world object's matrix (`0x7b67b0`): the object's pose as drawn, its position and its
/// rotation, with no scale.
pub(crate) fn world_object_matrix(t: &Transform) -> Matrix {
    let [x, y, z] = bevy_to_wow(t.translation);
    object_matrix(MVec3::new(x, y, z), bevy_rotation_to_wow(t.rotation), 1.0)
}

/// The matrix of a def that stays where its object was created: that position turned about z by the
/// facing (`0x7bf120`).
pub(crate) fn placed_matrix(wire: &WirePosition) -> Matrix {
    let (s, c) = (wire.facing * 0.5).sin_cos();
    let [x, y, z] = wire.at;
    object_matrix(MVec3::new(x, y, z), [0.0, 0.0, s, c], 1.0)
}

/// A GameObject's own matrix where the server created it (`0x70cbe0`): its rotation whole, not the
/// facing alone, and its scale.
pub(crate) fn own_matrix(wire: &WirePosition, store: &ObjectStore, scale: f32) -> Matrix {
    let [x, y, z] = wire.at;
    let rotation = store.0.gameobject_rotation();
    object_matrix(
        MVec3::new(x, y, z),
        rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]),
        scale,
    )
}

/// The def of a WMO GameObject that has one, as its matrix and the faces' id: a moving one by its
/// own matrix and with its guid as the id; any other where it was created, id 0.
fn wmo_pose(guid: u64, go_type: u32, transform: &Transform, wire: &WirePosition) -> (Matrix, u64) {
    if moves_world_object(go_type) {
        (world_object_matrix(transform), guid)
    } else {
        (placed_matrix(wire), 0)
    }
}

/// One M2 game object as read this frame, its model borrowed until it lands in the list.
struct Seen<'a> {
    order: u64,
    model: &'a str,
    o: FacetObject,
}

/// One def of a WMO game object as read this frame, its columns [`FacetWmoObject`]'s.
struct SeenWmo<'a> {
    order: u64,
    guid: u64,
    part: u8,
    model: &'a str,
    matrix: Matrix,
    id: u64,
    hidden: bool,
    solid: bool,
    moved: bool,
}

/// What a streamed object is read by.
type StreamedObject = (
    &'static Guid,
    &'static NetEntity,
    &'static ObjectStore,
    &'static Transform,
    &'static WirePosition,
    Option<&'static DeckPassenger>,
    Option<&'static UnitWmoRoom>,
    Option<&'static Visibility>,
    Option<&'static BuildingDefs>,
);

/// What the published objects are read from, as it changed since the last run. Every streamed
/// GameObject has a [`WirePosition`], and nothing else does.
#[derive(SystemParam)]
struct Published<'w, 's> {
    #[allow(clippy::type_complexity)]
    changed: Query<
        'w,
        's,
        (),
        (
            With<WirePosition>,
            Or<(
                Added<WirePosition>,
                Changed<NetEntity>,
                Changed<ObjectStore>,
                Changed<DeckPassenger>,
                Added<BuildingDefs>,
            )>,
        ),
    >,
    /// The ones that only moved, whose link did, or that only hid or showed.
    #[allow(clippy::type_complexity)]
    moved: Query<
        'w,
        's,
        StreamedObject,
        (
            With<WirePosition>,
            Or<(
                Changed<Transform>,
                Changed<UnitWmoRoom>,
                Changed<Visibility>,
            )>,
        ),
    >,
    /// The buildings whose defs changed state, or climb or sink.
    buildings: Query<'w, 's, &'static BuildingDefs, (With<WirePosition>, Changed<BuildingDefs>)>,
    gone: RemovedComponents<'w, 's, WirePosition>,
    off_deck: RemovedComponents<'w, 's, DeckPassenger>,
}

impl Published<'_, '_> {
    /// Whether an object came, went or is another than it was.
    fn changed(&mut self) -> bool {
        // Both queues are read out, whatever the first answer.
        let gone = self.gone.read().count() + self.off_deck.read().count();
        gone != 0 || !self.changed.is_empty()
    }
}

/// Whether the client hides an object, which its def says (`0x783a60`).
pub(crate) fn hides(shown: Option<&Visibility>) -> bool {
    shown == Some(&Visibility::Hidden)
}

/// The group an object's link cast hit (`0x7c28f0`), by its placement's unique id.
fn room_of(room: Option<&UnitWmoRoom>, placements: &Query<&WmoPlacementId>) -> Option<(u32, u32)> {
    let r = room.and_then(UnitWmoRoom::room)?;
    Some((placements.get(r.instance).ok()?.0, u32::from(r.group)))
}

/// Where an M2 object stands: a lift moves along its path, so where the transport tick put it, and
/// any other where the server created it.
fn stands_at(go_type: u32, transform: &Transform, wire: &WirePosition) -> [f32; 3] {
    match go_type {
        TRANSPORT => bevy_to_wow(transform.translation),
        _ => wire.at,
    }
}

/// The game objects as they stand, in the order they came, when one of them came, went, moved, hid,
/// showed or changed: the map links an object then (`0x780240` -> `0x7a1bc0`), and one that stands
/// costs nothing. Both lists are written in place, and a frame where some only moved, hid or showed
/// writes theirs alone.
#[allow(clippy::too_many_arguments)]
fn publish_facet_objects(
    mut out: ResMut<FacetObjects>,
    mut out_wmos: ResMut<FacetWmoObjects>,
    mut order: Local<Vec<u64>>,
    mut slot: Local<HashMap<u64, usize>>,
    mut held: Local<Vec<bool>>,
    gos: Option<Res<GameObjects>>,
    objects: Query<StreamedObject>,
    placements: Query<&WmoPlacementId>,
    mut published: Published,
    // Where each M2 object stands in the list.
    mut place: Local<HashMap<u64, usize>>,
) {
    let Some(gos) = gos else { return };
    if !published.changed() && !gos.is_added() {
        for (guid, _, store, transform, wire, deck, room, shown, building) in &published.moved {
            if deck.is_some() {
                continue;
            }
            if let Some(&at) = place.get(&guid.0) {
                let Some(o) = out.list.get_mut(at) else {
                    continue;
                };
                let now = (
                    stands_at(o.go_type, transform, wire),
                    room_of(room, &placements),
                );
                if (o.position, o.room) != now {
                    (o.position, o.room) = now;
                    out.moved(at);
                }
            } else if building.is_none() {
                let list = &mut out_wmos.bypass_change_detection().0;
                let Some(o) = list.iter_mut().find(|o| o.guid == guid.0) else {
                    continue;
                };
                let matrix = if moves_world_object(store.0.gameobject_type_id() as u32) {
                    world_object_matrix(transform)
                } else {
                    o.matrix
                };
                let now = (matrix, hides(shown));
                if (o.matrix, o.hidden) != now {
                    (o.matrix, o.hidden) = now;
                    out_wmos.set_changed();
                }
            }
        }
        for d in published.buildings.iter().flat_map(|b| &b.defs) {
            let list = &mut out_wmos.bypass_change_detection().0;
            let held = list
                .iter_mut()
                .find(|o| (o.guid, o.part) == (d.guid, d.part));
            if let Some(o) = held.filter(|o| *o != d) {
                o.clone_from(d);
                out_wmos.set_changed();
            }
        }
        return;
    }
    let mut now: Vec<Seen> = Vec::new();
    let mut wmos: Vec<SeenWmo> = Vec::new();
    for (guid, net, store, transform, wire, deck, room, shown, building) in &objects {
        if net.kind != EntityKind::GameObject || deck.is_some() {
            continue;
        }
        let came = wire.order;
        wmos.extend(building.into_iter().flat_map(|b| &b.defs).map(|d| SeenWmo {
            order: came,
            guid: d.guid,
            part: d.part,
            model: &d.model,
            matrix: d.matrix,
            id: d.id,
            hidden: d.hidden,
            solid: d.solid,
            moved: d.moved,
        }));
        let Some(model) = net.display_id.and_then(|d| gos.model_path(d)) else {
            continue;
        };
        let fields = &store.0;
        let go_type = fields.gameobject_type_id() as u32;
        if is_wmo(model) {
            // A building's defs come with its template (`0x712400` -> `0x710be0`), none before it.
            if go_type != DESTRUCTIBLE_BUILDING {
                let (matrix, id) = wmo_pose(guid.0, go_type, transform, wire);
                wmos.push(SeenWmo {
                    order: came,
                    guid: guid.0,
                    part: 0,
                    model,
                    matrix,
                    id,
                    hidden: hides(shown),
                    solid: true,
                    // It takes the object's own matrix from the start (`0x711cc1`).
                    moved: moves_world_object(go_type),
                });
            }
            continue;
        }
        if !is_m2(model) {
            continue;
        }
        now.push(Seen {
            order: came,
            model,
            o: FacetObject {
                guid: guid.0,
                model: String::new(),
                position: stands_at(go_type, transform, wire),
                rotation: fields.gameobject_rotation().unwrap_or([0.0, 0.0, 0.0, 1.0]),
                scale: net.scale,
                go_type,
                id: guid.0,
                solid: solid(go_type, fields.gameobject_state()),
                doodad: matches!(go_type, TRANSPORT | TRAPDOOR),
                room: room_of(room, &placements),
            },
        });
    }
    if write_objects(&mut out.list, &mut now, &mut order, &mut slot, &mut held) {
        out.changed();
        place.clear();
        place.extend(out.list.iter().enumerate().map(|(i, o)| (o.guid, i)));
    }
    if write_wmos(&mut out_wmos.bypass_change_detection().0, &mut wmos) {
        out_wmos.set_changed();
    }
}

/// Writes this frame's WMO objects into `list` in place, in the order they came, as their defs join
/// the map's list (`0x7bf120` links each to the tail). Whether anything in the list changed.
fn write_wmos(list: &mut Vec<FacetWmoObject>, now: &mut [SeenWmo]) -> bool {
    now.sort_by_key(|s| s.order);
    let mut changed = list.len() != now.len();
    list.truncate(now.len());
    for (k, s) in now.iter().enumerate() {
        let Some(o) = list.get_mut(k) else {
            list.push(FacetWmoObject {
                guid: s.guid,
                part: s.part,
                model: s.model.to_owned(),
                matrix: s.matrix,
                id: s.id,
                hidden: s.hidden,
                solid: s.solid,
                moved: s.moved,
            });
            continue;
        };
        if o.model != s.model {
            o.model.clear();
            o.model.push_str(s.model);
            changed = true;
        }
        let now = (s.guid, s.part, s.matrix, s.id, s.hidden, s.solid, s.moved);
        if (o.guid, o.part, o.matrix, o.id, o.hidden, o.solid, o.moved) != now {
            (o.guid, o.part, o.matrix, o.id, o.hidden, o.solid, o.moved) = now;
            changed = true;
        }
    }
    changed
}

/// Writes this frame's M2 objects into `list` in place, in the order they came: those held keep
/// theirs (`order`), new ones follow in create order. Whether anything in the list changed.
fn write_objects(
    list: &mut Vec<FacetObject>,
    now: &mut [Seen],
    order: &mut Vec<u64>,
    slot: &mut HashMap<u64, usize>,
    held: &mut Vec<bool>,
) -> bool {
    now.sort_by_key(|s| s.order);
    slot.clear();
    slot.extend(now.iter().enumerate().map(|(i, s)| (s.o.guid, i)));
    order.retain(|g| slot.contains_key(g));
    held.clear();
    held.resize(now.len(), false);
    for g in order.iter() {
        held[slot[g]] = true;
    }
    for (s, &kept) in now.iter().zip(held.iter()) {
        if !kept {
            order.push(s.o.guid);
        }
    }
    let mut changed = list.len() != order.len();
    list.truncate(order.len());
    for (k, g) in order.iter().enumerate() {
        let s = &mut now[slot[g]];
        match list.get_mut(k) {
            Some(o) => {
                // The held string is reused: rewritten only when the model changed.
                let mut model = std::mem::take(&mut o.model);
                if model != s.model {
                    model.clear();
                    model.push_str(s.model);
                    changed = true;
                }
                changed |= *o != s.o;
                s.o.model = model;
                std::mem::swap(o, &mut s.o);
            }
            None => {
                s.o.model = s.model.to_owned();
                list.push(s.o.clone());
                changed = true;
            }
        }
    }
    changed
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

    /// A door opens and closes on the map in its state's change, with no list published again; a
    /// chest stays solid through the same change.
    #[test]
    fn a_doors_change_of_state_makes_it_passable_at_once() {
        use benilla_movement::doodad::Model;
        use benilla_movement::math::{Bounds, Vec3 as WowVec3};
        const CHEST: u32 = 3;
        let half = |s: f32| WowVec3::new(s, s, s);
        let hull = std::sync::Arc::new(Model {
            bounds: Bounds::new(half(-1.0), half(1.0)),
            collision_box: Bounds::new(half(-1.0), half(1.0)),
            vertices: vec![half(-1.0), half(1.0), WowVec3::new(1.0, -1.0, 1.0)],
            indices: vec![0, 1, 2],
            normals: vec![WowVec3::new(0.0, 0.0, 1.0)],
        });
        let object = |guid, go_type| FacetObject {
            guid,
            model: "door.m2".into(),
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: 1.0,
            go_type,
            id: guid,
            solid: true,
            doodad: false,
            room: None,
        };
        let mut map = FacetMap::default();
        map.set_objects(&[object(1, DOOR), object(2, CHEST)], &|_| {
            Some(hull.clone())
        });
        let mut app = App::new();
        app.add_message::<FieldChanged>()
            .insert_resource(map)
            .add_systems(Update, set_door_solid_bits);
        let word = |go_type: u32, state: u32| go_type << 8 | state;
        let ids = [(1, DOOR), (2, CHEST)].map(|(guid, go_type)| {
            let bytes = [(FIELD_GAMEOBJECT_BYTES_1, word(go_type, STATE_READY))];
            let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&bytes));
            (
                app.world_mut().spawn((Guid(guid), store)).id(),
                guid,
                go_type,
            )
        });
        let mut turn = |old: u32, new: u32| {
            for (entity, guid, go_type) in ids {
                app.world_mut().write_message(FieldChanged {
                    entity,
                    guid,
                    kind: ObjectType::GameObject,
                    index: FIELD_GAMEOBJECT_BYTES_1,
                    old: word(go_type, old),
                    new: word(go_type, new),
                });
            }
            app.update();
            let map = app.world().resource::<FacetMap>();
            [map.object_solid(1), map.object_solid(2)]
        };
        assert_eq!(turn(STATE_READY, 0), [Some(false), Some(true)], "opened");
        assert_eq!(turn(0, STATE_READY), [Some(true), Some(true)], "closed");
    }

    #[test]
    fn a_wmo_display_is_a_map_object_and_a_transport_gives_its_guid() {
        assert!(is_wmo("World\\wmo\\transports\\ship.WMO"));
        assert!(!is_wmo("World\\Generic\\Door.m2"));
        let t =
            Transform::from_translation(benilla_assets::coords::wow_to_bevy([10.0, 20.0, 30.0]))
                .with_rotation(Quat::from_rotation_y(0.5));
        let wire = WirePosition::next([1.0, 2.0, 3.0], 0.5);
        let (matrix, id) = wmo_pose(7, MO_TRANSPORT, &t, &wire);
        assert_eq!(id, 7);
        assert_eq!(&matrix.rows[3][..3], &[10.0, 20.0, 30.0]);
        let (matrix, id) = wmo_pose(8, 5, &t, &wire);
        assert_eq!(id, 0);
        assert_eq!(&matrix.rows[3][..3], &[1.0, 2.0, 3.0]);
    }

    fn seen(order: u64, guid: u64, model: &str, x: f32) -> Seen<'_> {
        Seen {
            order,
            model,
            o: FacetObject {
                guid,
                model: String::new(),
                position: [x, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: 1.0,
                go_type: 5,
                id: guid,
                solid: true,
                doodad: false,
                room: None,
            },
        }
    }

    #[test]
    fn the_list_keeps_the_held_order_and_reports_only_a_real_change() {
        let (mut list, mut order, mut slot, mut held) =
            (Vec::new(), Vec::new(), HashMap::new(), Vec::new());
        let mut w = |list: &mut Vec<FacetObject>, now: &mut [Seen]| {
            write_objects(list, now, &mut order, &mut slot, &mut held)
        };
        let guids = |list: &[FacetObject]| list.iter().map(|o| o.guid).collect::<Vec<_>>();
        assert!(w(
            &mut list,
            &mut [seen(2, 20, "b.m2", 0.0), seen(1, 10, "a.m2", 0.0)]
        ));
        assert_eq!(guids(&list), [10, 20]);
        assert_eq!(list[0].model, "a.m2");
        // The same objects again: nothing changed.
        assert!(!w(
            &mut list,
            &mut [seen(1, 10, "a.m2", 0.0), seen(2, 20, "b.m2", 0.0)]
        ));
        // One moved: written in place.
        assert!(w(
            &mut list,
            &mut [seen(1, 10, "a.m2", 0.0), seen(2, 20, "b.m2", 5.0)]
        ));
        assert_eq!(list[1].position[0], 5.0);
        // A new one created earlier than both still follows those held.
        assert!(w(
            &mut list,
            &mut [
                seen(1, 10, "a.m2", 0.0),
                seen(2, 20, "b.m2", 5.0),
                seen(0, 30, "c.m2", 0.0)
            ]
        ));
        assert_eq!(guids(&list), [10, 20, 30]);
        // One gone, one changing its model.
        assert!(w(
            &mut list,
            &mut [seen(2, 20, "d.m2", 5.0), seen(0, 30, "c.m2", 0.0)]
        ));
        assert_eq!(guids(&list), [20, 30]);
        assert_eq!(
            (list[0].model.as_str(), list[1].model.as_str()),
            ("d.m2", "c.m2")
        );
        assert!(!w(
            &mut list,
            &mut [seen(2, 20, "d.m2", 5.0), seen(0, 30, "c.m2", 0.0)]
        ));
    }

    /// A map object reaches the map's list as the client shows it (`0x783a60`), a ship and one that
    /// never moves alike, and a change of that alone is a change of the list, in the frame it
    /// comes; a frame without one is none.
    #[test]
    fn a_map_object_the_client_hides_is_hidden_in_the_list() {
        // The gunship of Orgrim's Hammer.
        const DISPLAY: u32 = 8253;
        const GENERIC: u32 = 5;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        #[derive(Resource, Default)]
        struct Changes(u32);
        for go_type in [MO_TRANSPORT, GENERIC] {
            let catalog = benilla_formats::load_gameobject_catalog(&mut chain).expect("displays");
            let gos = GameObjects::of(catalog);
            assert!(is_wmo(gos.model_path(DISPLAY).expect("the ship's display")));
            let mut app = App::new();
            app.add_plugins(FacetObjectsPlugin)
                .init_resource::<Changes>()
                .init_resource::<FacetMap>()
                .insert_resource(gos)
                .add_systems(
                    PostUpdate,
                    |list: Res<FacetWmoObjects>, mut seen: ResMut<Changes>| {
                        seen.0 += u32::from(list.is_changed());
                    },
                );
            let bytes = [(
                benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                go_type << 8,
            )];
            let object = app
                .world_mut()
                .spawn((
                    Guid(5),
                    NetEntity {
                        kind: EntityKind::GameObject,
                        display_id: Some(DISPLAY),
                        scale: 1.0,
                    },
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&bytes)),
                    Transform::default(),
                    Visibility::Inherited,
                    WirePosition::next([0.0; 3], 0.0),
                ))
                .id();
            app.update();
            for (shown, hidden) in [
                (Visibility::Hidden, true),
                (Visibility::Inherited, false),
                (Visibility::Hidden, true),
                (Visibility::Visible, false),
            ] {
                *app.world_mut().get_mut::<Visibility>(object).unwrap() = shown;
                for changes in [1, 0] {
                    app.world_mut().resource_mut::<Changes>().0 = 0;
                    app.update();
                    let world = app.world();
                    let list = &world.resource::<FacetWmoObjects>().0;
                    assert_eq!(list.len(), 1);
                    let got = (list[0].guid, list[0].hidden, world.resource::<Changes>().0);
                    assert_eq!(got, (5, hidden, changes), "type {go_type}, {shown:?}");
                }
            }
        }
    }

    /// The types whose object places its model as it is made; a destructible building's does not.
    #[test]
    fn a_lift_a_ship_and_a_trapdoor_are_moved_from_their_create() {
        let mut world = World::new();
        let mut moved = |kind, type_id| {
            let e = world.spawn_empty().id();
            tag_moved(&mut world.commands().entity(e), kind, type_id);
            world.flush();
            world.get::<MovedObject>(e).is_some()
        };
        let types: Vec<i32> = (-1..=35)
            .filter(|&t| moved(EntityKind::GameObject, t))
            .collect();
        assert_eq!(types, [11, 15, 35]);
        assert!(!moved(EntityKind::Unit, 11));
    }

    /// A lift (type 11) whose display is an M2 carries the faces its decal pass draws, read once
    /// for every lift of that model, with its guid; a lift whose display is a WMO, another type of
    /// the same M2 and a unit carry none, and a lift that turns into another type loses them
    /// (`0x711a5b` -> `0x77fe00`).
    #[test]
    fn a_lift_with_an_m2_display_carries_its_decal_faces() {
        use benilla_world::decal::LiftDecalSurface;
        const ELEVATOR: u32 = 1;
        const SHIP: u32 = 2;
        let data = benilla_formats::wow_data_or_skip!();
        let chain = benilla_formats::open_chain(&data).expect("open chain");
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let light = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let models = [
            (
                ELEVATOR,
                "World\\Generic\\Undead\\Passive Doodads\\UndercityElevators\\UndeadElevator.mdx",
            ),
            (SHIP, "World\\wmo\\transports\\ship.wmo"),
        ]
        .into_iter()
        .map(|(id, path)| (id, path.to_owned()))
        .collect();
        let mut app = App::new();
        app.insert_resource(benilla_assets::WorldAssets::open(chain, light.into()))
            .insert_resource(GameObjects::of(
                benilla_formats::GameObjectCatalog::from_models(models),
            ))
            .add_systems(Update, attach_lift_faces);
        let store = |go_type: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                go_type << 8,
            )]))
        };
        let mut spawn = |guid: u64, kind: EntityKind, display: u32, go_type: u32| {
            app.world_mut()
                .spawn((
                    Guid(guid),
                    NetEntity {
                        kind,
                        display_id: Some(display),
                        scale: 1.0,
                    },
                    store(go_type),
                ))
                .id()
        };
        let lift = spawn(7, EntityKind::GameObject, ELEVATOR, TRANSPORT);
        let other_lift = spawn(8, EntityKind::GameObject, ELEVATOR, TRANSPORT);
        let ship = spawn(9, EntityKind::GameObject, SHIP, TRANSPORT);
        let chest = spawn(10, EntityKind::GameObject, ELEVATOR, 3);
        let unit = spawn(11, EntityKind::Unit, ELEVATOR, TRANSPORT);
        app.update();
        let surface = |app: &App, e: Entity| {
            app.world()
                .get::<LiftDecalSurface>(e)
                .map(|s| (s.guid, s.faces.tris().len(), s.faces.tris().as_ptr()))
        };
        let (guid, tris, shared) = surface(&app, lift).expect("the lift's faces");
        assert_eq!((guid, tris), (7, 257), "the Undercity's lift");
        let (guid, _, again) = surface(&app, other_lift).expect("the other lift's");
        assert_eq!(guid, 8);
        assert_eq!(shared, again, "read once");
        for (e, what) in [(ship, "a WMO lift"), (chest, "a chest"), (unit, "a unit")] {
            assert!(surface(&app, e).is_none(), "{what}");
        }
        app.world_mut().entity_mut(lift).insert(store(3));
        app.update();
        assert!(surface(&app, lift).is_none(), "no longer a lift");
        assert!(
            surface(&app, other_lift).is_some(),
            "the other one keeps them"
        );
    }

    #[test]
    fn only_an_m2_display_is_linked() {
        assert!(is_m2("World\\Generic\\Door.MDX"));
        assert!(is_m2("x.m2"));
        assert!(!is_m2("World\\wmo\\transports\\ship.wmo"));
    }
}
