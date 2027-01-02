use std::time::Duration;

use bevy::ecs::system::RunSystemOnce;

use benilla_protocol::field::{FIELD_UNIT_BYTES_2, FIELD_UNIT_FLAGS};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};

use super::*;

const ENTRY: u32 = 182_173;
const STATE: u32 = 2_476;
const A: u64 = 0xF110_02C7_9D00_0001;
const B: u64 = 0xF110_02C7_9D00_0002;

fn data(radius: i32, state: i32) -> [i32; 24] {
    let mut data = [0; 24];
    data[0] = radius;
    data[2] = state;
    data
}

fn create(guid: u64) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::GameObject,
        display_id: None,
        position: [10.0, 0.0, 0.0],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: false,
        fields: ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_OBJECT_ENTRY, ENTRY)])
            .into_created(ObjectType::GameObject),
    }
}

fn template() -> SessionEvent {
    SessionEvent::GameObjectInfo {
        entry: ENTRY,
        type_id: 29,
        display_id: 0,
        name: "Banner".into(),
        cursor_name: String::new(),
        open_text: String::new(),
        close_text: String::new(),
        data: data(40, STATE as i32),
        quest_items: [0; 6],
        size: 1.0,
    }
}

fn listed(world: &World) -> Vec<u64> {
    let mut guids: Vec<u64> = world
        .resource::<CapturePoints>()
        .points
        .iter()
        .map(|p| p.guid)
        .collect();
    guids.sort_unstable();
    guids
}

fn state(world: &World) -> i32 {
    world.resource::<WorldStates>().get(STATE)
}

fn set_state(world: &mut World, value: u32) {
    world.resource_mut::<WorldStates>().write(&[(STATE, value)]);
}

/// The list follows the objects through the packet handlers: a create ahead of the template, the
/// template's answer, a create behind it, out of range, the revive, and destroy.
#[test]
fn the_list_follows_the_objects_and_clears_the_state() {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let w = app.world_mut();
    let send = |w: &mut World, ev| crate::net::handlers::dispatch(w, vec![ev]);
    send(w, create(A));
    assert!(listed(w).is_empty(), "no template yet");
    send(w, template());
    assert_eq!(listed(w), [A]);
    send(w, create(B));
    assert_eq!(listed(w), [A, B]);
    set_state(w, 1);

    send(w, SessionEvent::ObjectsRemoved(vec![A]));
    assert_eq!(listed(w), [B]);
    assert_eq!(state(w), 1, "B names the same state");
    send(w, SessionEvent::ObjectsNear(vec![A]));
    assert_eq!(listed(w), [A, B], "a revive lists it again");

    send(w, SessionEvent::ObjectDestroyed(A));
    send(w, SessionEvent::ObjectsRemoved(vec![B]));
    assert!(listed(w).is_empty());
    assert_eq!(state(w), 0, "the last point cleared it");
}

/// `0x5285f0`: the clear fires `UPDATE_WORLD_STATES` behind the map refresh, and neither a shared
/// state nor one already 0 fires anything.
#[test]
fn only_the_last_point_of_a_nonzero_state_clears_it_with_the_event() {
    let mut world = World::new();
    world.init_resource::<WorldStates>();
    world.init_resource::<UiEvents>();
    world.init_resource::<CapturePoints>();
    let list = |world: &mut World, guids: &[u64]| {
        world.resource_mut::<CapturePoints>().points = guids
            .iter()
            .map(|&guid| CapturePoint {
                guid,
                radius_sq: 1600,
                world_state: STATE,
            })
            .collect();
    };
    let fired = |world: &mut World| world.resource_mut::<UiEvents>().set_aside().names();

    list(&mut world, &[A, B]);
    set_state(&mut world, 1);
    object_disabled(&mut world, A);
    assert_eq!((state(&world), fired(&mut world)), (1, vec![]));
    object_disabled(&mut world, B);
    assert_eq!(state(&world), 0);
    assert_eq!(fired(&mut world), ["<write>", "UPDATE_WORLD_STATES"]);

    list(&mut world, &[A]);
    object_disabled(&mut world, A);
    assert!(fired(&mut world).is_empty(), "already 0");

    list(&mut world, &[A]);
    set_state(&mut world, 1);
    leave_world(&mut world);
    object_disabled(&mut world, A);
    assert_eq!(state(&world), 1, "the world leave only empties the list");
}

/// A world with our player at the origin and one point of radius 40 at `point`.
fn warning_world(point: Vec3) -> (World, Entity) {
    let mut world = World::new();
    world.init_resource::<UiEvents>();
    world.init_resource::<Time<Real>>();
    let mut entered = LeavingWorldArmed::default();
    entered.arm();
    world.insert_resource(entered);
    let object = world.spawn(Transform::from_translation(point)).id();
    let mut index = GuidIndex::default();
    index.0.insert(A, object);
    world.insert_resource(index);
    world.insert_resource(CapturePoints {
        points: vec![CapturePoint {
            guid: A,
            radius_sq: 1600,
            world_state: STATE,
        }],
        next_warning: None,
    });
    let me = world
        .spawn((
            SelfPlayer,
            Transform::default(),
            ObjectStore(ObjectFields::from_pairs(&[])),
        ))
        .id();
    (world, me)
}

fn due(world: &mut World) -> bool {
    world.run_system_once(warning_due).unwrap()
}

#[test]
fn the_warning_needs_no_pvp_flag_and_no_taxi() {
    let (mut world, me) = warning_world(Vec3::new(10.0, 0.0, 0.0));
    let fields = |world: &mut World, field: u16, value: u32| {
        world
            .entity_mut(me)
            .insert(ObjectStore(ObjectFields::from_pairs(&[(field, value)])));
    };
    assert!(due(&mut world));
    let entered = world.remove_resource::<LeavingWorldArmed>().unwrap();
    world.init_resource::<LeavingWorldArmed>();
    assert!(!due(&mut world), "the UI is not in the world");
    world.insert_resource(entered);
    fields(&mut world, FIELD_UNIT_BYTES_2, 0x1 << 8);
    assert!(!due(&mut world), "flagged for PvP");
    fields(&mut world, FIELD_UNIT_BYTES_2, 0x4 << 8);
    assert!(due(&mut world), "FFA alone is not the flag");
    fields(&mut world, FIELD_UNIT_FLAGS, 0x0010_0000);
    assert!(!due(&mut world), "on a taxi");
}

#[test]
fn the_warning_radius_is_strict_and_counts_height() {
    for (point, expected) in [
        (Vec3::new(39.9, 0.0, 0.0), true),
        (Vec3::new(40.0, 0.0, 0.0), false),
        (Vec3::new(30.0, 30.0, 0.0), false),
        (Vec3::new(0.0, 41.0, 0.0), false),
    ] {
        let (mut world, _) = warning_world(point);
        assert_eq!(due(&mut world), expected, "{point}");
    }
}

#[test]
fn the_warning_prints_at_most_once_in_five_minutes() {
    let (mut world, _) = warning_world(Vec3::ZERO);
    assert!(due(&mut world));
    let now = world.resource::<Time<Real>>().elapsed();
    warn_unflagged(&mut world);
    assert_eq!(
        world.resource::<CapturePoints>().next_warning,
        Some(now + Duration::from_secs(300))
    );
    let advance = |world: &mut World, ms| {
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(ms));
    };
    advance(&mut world, 299_999);
    assert!(!due(&mut world));
    advance(&mut world, 1);
    assert!(due(&mut world), "at its time");
}
