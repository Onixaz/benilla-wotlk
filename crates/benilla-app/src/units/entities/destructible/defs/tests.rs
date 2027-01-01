use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use benilla_assets::WmoModel;
use benilla_formats::{DestructibleModels, GameObjectCatalog};
use benilla_movement::doodad;
use benilla_movement::floor::{self, Floor};
use benilla_movement::map::{query_facets, MapData};
use benilla_movement::math::{Bounds, Vec3 as MVec3};
use benilla_protocol::field::{FIELD_GAMEOBJECT_BYTES_1, FIELD_GAMEOBJECT_FLAGS};
use benilla_protocol::{EntityKind, ObjectFields};
use benilla_world::schedule::WorldStage;
use benilla_world::terrain_stream::{FacetModels, FacetObject, FacetWmoObjects, WorldFacets};

use super::super::Destructibles;
use super::*;
use crate::game_loop::{IdleHandler, IdleWork};
use crate::game_world::go_templates::GameObjectTemplates;
use crate::player::{idle_update, stand_at};
use crate::sound::footsteps::tests::{hull_at, Hull};
use crate::units::entities::GameObjects;
use benilla_session::char_select::{ClientState, InWorldGated};
use benilla_session::net::MoveKind;

const ENTRY: u32 = 190_219;
const GUID: u64 = 0xf110_0000_0000_0001 | (ENTRY as u64) << 24;
const ROW: u32 = 31;
/// The displays of the four states. Display `n` is a level floor `n` yards up in a box 9 yards
/// high, whose terrain type is `n` too, so what a query meets names the state.
const DISPLAYS: [u32; 4] = [1, 2, 3, 4];
/// `GAMEOBJECT_FLAGS` of the four states.
const FLAGS: [u32; 4] = [0, 0x200, 0x400, 0x600];

/// The models read so far, by path.
#[derive(Resource, Default)]
struct Read(HashMap<String, Hull>);

impl FacetModels for Read {
    fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
        None
    }
    fn wmo(&self, name: &str) -> Option<&WmoModel> {
        self.0.get(name)?.wmo(name)
    }
}

/// What the map answers over the building: the terrain type of the floor under a unit 8 yards up,
/// which only a shown def gives, and how high the faces a body meets lie, which only a solid one
/// gives, lowest first.
#[derive(Clone, Debug, Default, PartialEq)]
struct Meets {
    floor: Option<u32>,
    faces: Vec<f32>,
}

fn meets(map: &FacetMap) -> Meets {
    let floor = match floor::under(map.map_objects(), MVec3::new(1.0, 2.0, 8.0), None) {
        Floor::Wmo(kind) => kind,
        Floor::Ground => None,
    };
    let column = Bounds::new(MVec3::new(0.0, 1.0, -50.0), MVec3::new(2.0, 3.0, 50.0));
    let (mut facets, mut ids) = (Vec::new(), Vec::new());
    query_facets(map, &column, &column, 0x10_0111, &mut facets, &mut ids);
    assert!(
        ids.iter().all(|&id| id == GUID),
        "the faces name the object"
    );
    let mut faces: Vec<f32> = facets
        .iter()
        .map(|f| (f.v[0].z * 10.0).round() / 10.0)
        .collect();
    faces.sort_by(f32::total_cmp);
    faces.dedup();
    Meets { floor, faces }
}

/// What a state alone gives.
fn state(display: u32) -> Meets {
    Meets {
        floor: Some(display),
        faces: vec![display as f32],
    }
}

/// What our mover met in the frame, and what the frame left.
#[derive(Resource, Default)]
struct Frame {
    mover: Meets,
    after: Meets,
}

fn row(wmo: [u32; 3], heal_effect: i32) -> DestructibleModel {
    DestructibleModel {
        wmo: [0, wmo[0], wmo[1], wmo[2]],
        heal_effect,
        // A yard a second, so a building 9 yards high rises for 9 seconds.
        heal_effect_speed: 3,
        ..Default::default()
    }
}

/// The client's frame as far as the building goes: the loop with its idle walk, the system under
/// test and the publisher in their places, a feed that hands a changed list to the map as the map's
/// own does, and a mover that asks what it meets where our control does.
fn client(row: Option<DestructibleModel>) -> App {
    let catalog = DISPLAYS
        .iter()
        .map(|&d| (d, format!("w{d}.wmo")))
        .collect::<HashMap<_, _>>();
    let mut app = App::new();
    app.add_plugins((
        bevy::state::app::StatesPlugin,
        crate::game_loop::GameLoopPlugin,
        crate::game_world::facet_objects::FacetObjectsPlugin,
    ))
    .insert_state(ClientState::InWorld)
    .insert_resource(GameObjects::of(GameObjectCatalog::from_models(catalog)))
    .insert_resource(Destructibles(DestructibleModels::from_rows(
        row.into_iter().map(|r| (ROW, r)).collect(),
    )))
    .insert_resource(FacetMap::new(false, |_, _| false))
    .init_resource::<Time>()
    .init_resource::<GameObjectTemplates>()
    .init_resource::<Read>()
    .init_resource::<Frame>()
    .add_systems(
        Update,
        (|mut map: ResMut<FacetMap>, list: Res<FacetWmoObjects>, read: Res<Read>| {
            if list.is_changed() || read.is_changed() {
                map.set_wmo_objects(&list.0, &*read);
            }
        })
        .in_set(WorldStage::Stream),
    )
    .add_systems(
        IdleWork(IdleHandler::Movement),
        (|map: Res<FacetMap>, mut frame: ResMut<Frame>| frame.mover = meets(&map))
            .in_set(crate::player::PlayerControlSet)
            .in_set(WorldStage::Input)
            .in_set(InWorldGated),
    )
    .add_systems(Last, |map: Res<FacetMap>, mut frame: ResMut<Frame>| {
        frame.after = meets(&map);
    });
    crate::game_loop::register_idle(app.world_mut(), IdleHandler::Movement);
    app
}

fn land_template(app: &mut App) {
    let mut data = [0; 24];
    data[18] = ROW as i32;
    app.world_mut()
        .resource_mut::<GameObjectTemplates>()
        .insert(ENTRY, 33, DISPLAYS[0], "Wall".into(), &data);
}

fn read_models(app: &mut App, displays: &[u32]) {
    let mut read = app.world_mut().resource_mut::<Read>();
    for &d in displays {
        read.0.insert(format!("w{d}.wmo"), hull_at(d, d as f32));
    }
}

fn fields(flags: u32) -> ObjectStore {
    ObjectStore(ObjectFields::from_pairs(&[
        (FIELD_GAMEOBJECT_FLAGS, flags),
        (FIELD_GAMEOBJECT_BYTES_1, 33 << 8),
    ]))
}

fn arrive(app: &mut App, flags: u32) -> Entity {
    app.world_mut()
        .spawn((
            Guid(GUID),
            NetEntity {
                kind: EntityKind::GameObject,
                display_id: Some(DISPLAYS[0]),
                scale: 1.0,
            },
            fields(flags),
            Transform::default(),
            Visibility::Inherited,
            WirePosition::next([0.0; 3], 0.0),
            DestructibleBuilding,
        ))
        .id()
}

/// A client with every model read and the building in it, in `flags`' state.
fn standing(row: Option<DestructibleModel>, flags: u32) -> (App, Entity) {
    let mut app = client(row);
    land_template(&mut app);
    read_models(&mut app, &DISPLAYS);
    let building = arrive(&mut app, flags);
    app.update();
    (app, building)
}

/// Runs a frame `secs` later.
fn frame(app: &mut App, secs: f32) -> [Meets; 2] {
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(Duration::from_secs_f32(secs));
    app.update();
    let f = app.world().resource::<Frame>();
    [f.mover.clone(), f.after.clone()]
}

fn turn(app: &mut App, building: Entity, flags: u32) {
    app.world_mut().entity_mut(building).insert(fields(flags));
}

/// A building that arrives in any state holds that state's model and no other, from the frame it
/// arrives where the models are read.
#[test]
fn a_building_arrives_in_the_state_its_flags_pick() {
    for (flags, display) in FLAGS.into_iter().zip(DISPLAYS) {
        let (mut app, _) = standing(Some(row([2, 3, 4], 4)), flags);
        let after = &app.world().resource::<Frame>().after;
        assert_eq!(*after, state(display), "flags {flags:#x}");
        assert_eq!(frame(&mut app, 0.1), [state(display), state(display)]);
        let list = &app.world().resource::<FacetWmoObjects>().0;
        let parts: Vec<_> = list.iter().map(|o| (o.part, o.model.as_str())).collect();
        let want = [
            (0, "w1.wmo"),
            (1, "w2.wmo"),
            (2, "w3.wmo"),
            (3, "w4.wmo"),
            (4, "w1.wmo"),
        ];
        assert_eq!(parts, want, "in the order 12340 makes them");
    }
}

/// The heights over the building that a decal lands at, lowest first.
fn decals(app: &mut App) -> Vec<f32> {
    use benilla_world::decal::{DecalFrame, WorldDecal};
    use bevy::ecs::system::RunSystemOnce;
    let project = |decals: WorldDecal| {
        let frame = DecalFrame {
            center: Vec3::ZERO,
            sin: 0.0,
            cos: 1.0,
            min_x: -1.0,
            max_x: 1.0,
            min_z: -1.0,
            max_z: 1.0,
            min_y: -50.0,
            max_y: 50.0,
            down_faces: false,
            lifts: false,
        };
        let mut out = Vec::new();
        decals.project(&mut out, &frame, |_| 1.0, |x, z| [x, z]);
        out
    };
    let verts = app.world_mut().run_system_once(project).unwrap();
    let mut at: Vec<f32> = verts
        .iter()
        .map(|v| (v.pos[1] * 10.0).round() / 10.0)
        .collect();
    at.sort_by(f32::total_cmp);
    at.dedup();
    at
}

/// A decal on a building lies on the state shown, from the frame the flags change (`0x7a6a11`):
/// on none of the states hidden, nor on the intact model a rise keeps solid.
#[test]
fn a_decal_lies_on_the_state_shown() {
    let (mut app, building) = standing(Some(row([2, 3, 4], 4)), 0);
    assert_eq!(decals(&mut app), [1.0]);
    for i in [1, 2, 0] {
        turn(&mut app, building, FLAGS[i]);
        frame(&mut app, 0.1);
        assert_eq!(decals(&mut app), [DISPLAYS[i] as f32], "in state {i}");
    }
    app.world_mut()
        .entity_mut(building)
        .insert(Visibility::Hidden);
    frame(&mut app, 0.1);
    assert!(decals(&mut app).is_empty(), "the client hides it");
}

/// A unit that stands on a building meets the new state's floor in the frame the flags change,
/// ahead of its own move, and the old one's no more (`0x70e01a`-`0x70e047`).
#[test]
fn a_change_of_state_swaps_the_floor_ahead_of_the_mover() {
    let (mut app, building) = standing(Some(row([2, 3, 4], 4)), 0);
    for i in [1, 2, 3, 0, 2, 0] {
        turn(&mut app, building, FLAGS[i]);
        let now = state(DISPLAYS[i]);
        assert_eq!(frame(&mut app, 0.1), [now.clone(), now], "into state {i}");
    }
    // The hit flag is no state.
    turn(&mut app, building, 0x100);
    assert_eq!(frame(&mut app, 0.1), [state(1), state(1)]);
}

/// A state the row gives no display, or one the client does not know, keeps the model of the state
/// before it (`0x710d11`-`0x710d19`).
#[test]
fn a_state_without_a_display_of_its_own_is_solid_as_the_one_before() {
    for wmo in [[0, 3, 0], [99, 3, 99]] {
        let (mut app, building) = standing(Some(row(wmo, 4)), 0);
        for (flags, display) in FLAGS.into_iter().zip([1, 1, 3, 3]) {
            turn(&mut app, building, flags);
            let now = state(display);
            assert_eq!(
                frame(&mut app, 0.1),
                [now.clone(), now],
                "{wmo:?} {flags:#x}"
            );
        }
    }
}

/// Without a row the later states have no model, so one that arrives in them holds nothing, and a
/// change of the flags changes nothing (`0x70e6a6`).
#[test]
fn a_building_without_a_row_keeps_the_state_it_came_in() {
    for (came, holds) in [(0, state(1)), (0x200, Meets::default())] {
        let (mut app, building) = standing(None, came);
        for flags in [came, 0x400, 0, 0x200] {
            turn(&mut app, building, flags);
            let got = frame(&mut app, 0.1);
            assert_eq!(got, [holds.clone(), holds.clone()], "{came:#x} {flags:#x}");
        }
    }
}

/// A building holds nothing before its template lands, nor a state before its model is read, and
/// then the state its flags pick by that time.
#[test]
fn nothing_is_solid_before_the_template_and_the_model_are_there() {
    let none = Meets::default();
    let mut app = client(Some(row([2, 3, 4], 4)));
    read_models(&mut app, &[1]);
    let building = arrive(&mut app, 0);
    assert_eq!(frame(&mut app, 0.1), [none.clone(), none.clone()]);
    land_template(&mut app);
    // It joins the map at the end of the frame, as any model does.
    assert_eq!(frame(&mut app, 0.1), [none.clone(), state(1)]);
    turn(&mut app, building, 0x200);
    assert_eq!(frame(&mut app, 0.1), [none.clone(), none.clone()]);
    read_models(&mut app, &[2]);
    assert_eq!(frame(&mut app, 0.1), [none, state(2)]);
}

/// A building the client hides is neither shown nor solid (`0x70b6e0`), whatever state it takes
/// meanwhile, and comes back in that state (`0x70b6a0`). One that leaves takes every def along.
#[test]
fn a_hidden_or_gone_building_is_not_solid() {
    let none = Meets::default();
    let (mut app, building) = standing(Some(row([2, 3, 4], 4)), 0);
    let show = |app: &mut App, v: Visibility| {
        *app.world_mut().get_mut::<Visibility>(building).unwrap() = v;
    };
    show(&mut app, Visibility::Hidden);
    assert_eq!(frame(&mut app, 0.1), [none.clone(), none.clone()]);
    turn(&mut app, building, 0x200);
    assert_eq!(frame(&mut app, 0.1), [none.clone(), none.clone()]);
    show(&mut app, Visibility::Inherited);
    assert_eq!(frame(&mut app, 0.1), [state(2), state(2)]);
    app.world_mut().despawn(building);
    assert_eq!(frame(&mut app, 0.1)[1], none);
    assert!(app.world().resource::<FacetWmoObjects>().0.is_empty());
    assert!(app.world().resource::<FacetMap>().map_objects().is_empty());
}

/// While a state rises, the intact model is solid at rest beside it, and the state left where the
/// heal effect keeps it up; at the end the new state alone is (`0x70eaf1`-`0x70ebf7`).
#[test]
fn a_rise_is_solid_as_its_models_stand() {
    // Halfway through: the new state (its floor 4 yards up) an eighth of its 9 yards down, or for
    // effect 0 all of them, the old one (3 yards up) at rest, sunk an eighth, sunk whole or gone.
    for (effect, faces) in [
        (0, vec![-6.0, -5.0, 1.0]),
        (1, vec![1.0, 2.9, 3.0]),
        (2, vec![1.0, 1.9, 2.9]),
        (3, vec![1.0, 2.9]),
    ] {
        let (mut app, building) = standing(Some(row([2, 3, 4], effect)), 0x400);
        turn(&mut app, building, 0x600);
        // The new state starts a whole height down.
        let start = frame(&mut app, 0.1);
        assert!(start[0].faces.contains(&-5.0), "effect {effect}: {start:?}");
        assert!(start[0].faces.contains(&1.0), "effect {effect}: {start:?}");
        let half = frame(&mut app, 4.5);
        assert_eq!(half[0].faces, faces, "effect {effect}");
        assert_eq!(half[1].faces, faces, "effect {effect}");
        // It is over 9 seconds after it began.
        assert_eq!(frame(&mut app, 4.6), [state(4), state(4)]);
        assert_eq!(frame(&mut app, 4.6), [state(4), state(4)]);
        let list = &app.world().resource::<FacetWmoObjects>().0;
        let moved: Vec<bool> = list.iter().map(|o| o.moved).collect();
        assert_eq!(moved, [false, false, true, true, false], "effect {effect}");
        // The state left stands at rest again for the next change.
        turn(&mut app, building, 0x400);
        assert_eq!(frame(&mut app, 0.1), [state(3), state(3)]);
    }
}

/// Only a change into the intact or the rebuilding state rises, and only with its model read; a
/// change during a rise ends it.
#[test]
fn a_rise_needs_its_state_and_its_model() {
    let (mut app, building) = standing(Some(row([2, 3, 4], 1)), 0);
    turn(&mut app, building, 0x200);
    assert_eq!(frame(&mut app, 0.1), [state(2), state(2)], "into damaged");
    turn(&mut app, building, 0);
    frame(&mut app, 0.1);
    assert_eq!(frame(&mut app, 1.0)[0].faces.len(), 3, "rises");
    turn(&mut app, building, 0x400);
    assert_eq!(frame(&mut app, 0.1), [state(3), state(3)], "cut short");

    let mut app = client(Some(row([2, 3, 4], 1)));
    land_template(&mut app);
    read_models(&mut app, &[1, 2, 3]);
    let building = arrive(&mut app, 0x400);
    app.update();
    turn(&mut app, building, 0x600);
    let none = Meets::default();
    assert_eq!(frame(&mut app, 0.1), [none.clone(), none.clone()]);
    read_models(&mut app, &[4]);
    assert_eq!(frame(&mut app, 0.1), [none, state(4)], "at rest at once");
}

/// An object on a building links into the state shown (`0x7c2c25`): a change hands it from the state
/// left to the new one, and the intact model that is solid through a rise, but hidden, takes none.
#[test]
fn an_object_on_a_building_links_into_the_state_shown() {
    let (mut app, building) = standing(Some(row([2, 3, 4], 1)), 0);
    let put = |app: &mut App, x: f32| {
        let chest = FacetObject {
            guid: 2,
            model: "chest.m2".into(),
            position: [x, 2.0, 5.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: 1.0,
            go_type: 3,
            id: 2,
            solid: true,
            doodad: false,
            room: None,
        };
        let mut map = app.world_mut().resource_mut::<FacetMap>();
        map.set_objects(&[chest], &|_| None);
    };
    let on = |app: &App| -> Vec<usize> {
        let map = app.world().resource::<FacetMap>();
        let defs = map.map_objects().iter();
        defs.map(|d| d.groups[0].objects.len()).collect()
    };
    put(&mut app, 1.0);
    assert_eq!(on(&app), [1, 0, 0, 0, 0]);
    turn(&mut app, building, 0x200);
    frame(&mut app, 0.1);
    assert_eq!(on(&app), [0, 1, 0, 0, 0]);
    turn(&mut app, building, 0x400);
    frame(&mut app, 0.1);
    assert_eq!(on(&app), [0, 0, 1, 0, 0]);
    turn(&mut app, building, 0x600);
    frame(&mut app, 0.1);
    let faces = frame(&mut app, 4.5)[0].faces.clone();
    assert_eq!(faces.len(), 3, "the intact model is solid: {faces:?}");
    put(&mut app, 1.5);
    assert_eq!(on(&app), [0, 0, 1, 1, 0], "in the middle of the rise");
    frame(&mut app, 4.6);
    assert_eq!(on(&app), [0, 0, 0, 1, 0], "over");
}

/// A building that stands leaves the list as it is: no frame publishes it again.
#[test]
fn a_standing_building_publishes_nothing() {
    #[derive(Resource, Default)]
    struct Changes(u32);
    let (mut app, building) = standing(Some(row([2, 3, 4], 4)), 0);
    app.init_resource::<Changes>().add_systems(
        PostUpdate,
        |list: Res<FacetWmoObjects>, mut n: ResMut<Changes>| n.0 += u32::from(list.is_changed()),
    );
    let changes = |app: &mut App| {
        app.world_mut().resource_mut::<Changes>().0 = 0;
        frame(app, 0.1);
        app.world().resource::<Changes>().0
    };
    changes(&mut app);
    assert_eq!(changes(&mut app), 0);
    turn(&mut app, building, 0x200);
    assert_eq!(changes(&mut app), 1);
    assert_eq!(changes(&mut app), 0);
}

/// What our mover's events sent in the frame.
#[derive(Resource, Default)]
struct Told(Vec<MoveKind>);

/// How high the four states' floors lie where only the destroyed one is low.
const FLOORS: [f32; 4] = [8.0, 8.0, 2.0, 8.0];

/// A building in `flags`' state, its states' floors `floors` up, and our mover at rest 8 yards up
/// in it, moved by its own update where our control runs it.
fn rested_on(
    row: Option<DestructibleModel>,
    floors: [f32; 4],
    flags: u32,
    edit: impl Fn(&mut Player),
) -> (App, Entity) {
    let mut app = client(row);
    let mut player = Player::default();
    stand_at(&mut player, [1.0, 2.0, 8.0]);
    edit(&mut player);
    app.insert_resource(player)
        .init_resource::<Told>()
        .add_systems(
            IdleWork(IdleHandler::Movement),
            (|mut player: ResMut<Player>,
              facets: WorldFacets,
              clock: AsyncClock,
              mut told: ResMut<Told>| {
                told.0 = idle_update(&mut player, clock.now(), &mut facets.source());
            })
            .in_set(crate::player::PlayerControlSet)
            .in_set(WorldStage::Input)
            .in_set(InWorldGated),
        );
    land_template(&mut app);
    let mut read = app.world_mut().resource_mut::<Read>();
    for (d, z) in DISPLAYS.into_iter().zip(floors) {
        read.0.insert(format!("w{d}.wmo"), hull_at(d, z));
    }
    let building = arrive(&mut app, flags);
    for _ in 0..3 {
        assert!(told(&mut app).is_empty(), "at rest");
    }
    assert_eq!(height(&app), 8.0);
    (app, building)
}

/// Runs a frame a tenth of a second long: what our mover sent in it.
fn told(app: &mut App) -> Vec<MoveKind> {
    frame(app, 0.1);
    std::mem::take(&mut app.world_mut().resource_mut::<Told>().0)
}

fn height(app: &App) -> f32 {
    app.world().resource::<Player>().driven.block.position.z
}

fn falls(app: &App) -> bool {
    let block = &app.world().resource::<Player>().driven.block;
    block.flags & benilla_movement::flags::FALLING != 0
}

fn settle(app: &mut App) -> f32 {
    for _ in 0..20 {
        frame(app, 0.1);
    }
    assert!(!falls(app), "landed");
    height(app)
}

/// Our mover, at rest on a building destroyed under it, falls from the frame the flags change to the
/// floor that is left (`0x70e053`-`0x70e137`), a unit we possess as our own body.
#[test]
fn a_mover_at_rest_falls_when_its_floor_goes() {
    for (from, unit) in [(0, None), (1, None), (0, Some(9))] {
        let edit = |p: &mut Player| p.foreign_mover = unit;
        let (mut app, building) = rested_on(Some(row([2, 3, 4], 4)), FLOORS, FLAGS[from], edit);
        turn(&mut app, building, FLAGS[2]);
        assert_eq!(told(&mut app), [MoveKind::Heartbeat], "from {from}");
        assert!(falls(&app), "from {from}");
        let z = settle(&mut app);
        assert!((z - 2.0).abs() < 0.05, "from {from}: at rest at {z}");
    }
}

/// With a floor still there the fall tried ends where it began.
#[test]
fn a_mover_whose_floor_stays_lands_where_it_stands() {
    let (mut app, building) = rested_on(Some(row([2, 3, 4], 4)), FLOORS, FLAGS[0], |_| {});
    turn(&mut app, building, FLAGS[1]);
    assert_eq!(told(&mut app), [MoveKind::Heartbeat]);
    let z = settle(&mut app);
    assert!((z - 8.0).abs() < 0.05, "at rest at {z}");
}

/// No other change tries a fall, whatever it does to the floor: one back down or into the rebuilt
/// state (`0x70e059`-`0x70e06c`), one of a building without a row, which has none, and a building
/// that leaves (`0x70b6e0`). The mover stays where it was until it moves, as in 12340.
#[test]
fn a_mover_at_rest_stays_up_through_any_other_change() {
    let stays = |app: &mut App, what: &str| {
        for _ in 0..5 {
            assert!(told(app).is_empty(), "{what}");
        }
        assert_eq!(height(app), 8.0, "{what}");
    };
    for (from, to) in [
        (0, 3),
        (1, 3),
        (2, 3),
        (1, 0),
        (2, 0),
        (2, 1),
        (3, 0),
        (3, 1),
        (3, 2),
    ] {
        let mut floors = [8.0; 4];
        floors[to] = 2.0;
        let (mut app, building) = rested_on(Some(row([2, 3, 4], 0)), floors, FLAGS[from], |_| {});
        turn(&mut app, building, FLAGS[to]);
        stays(&mut app, &format!("{from} to {to}"));
    }
    let (mut app, building) = rested_on(None, FLOORS, FLAGS[0], |_| {});
    turn(&mut app, building, FLAGS[2]);
    stays(&mut app, "no row");
    let (mut app, building) = rested_on(Some(row([2, 3, 4], 4)), FLOORS, FLAGS[0], |_| {});
    app.world_mut().despawn(building);
    stays(&mut app, "gone");
}

/// Nor does a change drop a mover it does not reach: one that flies, one held by a root, whose executor
/// drops the try (`0x6ef967`), and one whose control is lost.
#[test]
fn a_mover_that_flies_or_is_held_stays_up() {
    use benilla_movement::flags::{FLYING, ROOT};
    let edits: [fn(&mut Player); 3] = [
        |p| p.driven.block.flags = FLYING,
        |p| p.driven.block.flags = ROOT,
        |p| p.control_lost = true,
    ];
    for (i, edit) in edits.into_iter().enumerate() {
        let (mut app, building) = rested_on(Some(row([2, 3, 4], 4)), FLOORS, FLAGS[0], edit);
        turn(&mut app, building, FLAGS[2]);
        for _ in 0..5 {
            frame(&mut app, 0.1);
            assert!(!falls(&app), "edit {i}");
        }
        assert_eq!(height(&app), 8.0, "edit {i}");
    }
}
