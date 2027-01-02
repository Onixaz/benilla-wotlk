//! Characterization of vehicles (#1287): the seat events, the mover's slider events and the vehicle
//! data events, each with the vehicle verbs' answers at it, through whole frames with the stock UI.
//! The vehicles are the install's own rows: the Wintergrasp Demolisher (106: a mechanical control
//! seat with the vehicle UI, two passenger seats) and the Traveler's Tundra Mammoth (312: a player
//! vehicle with two passenger seats).

use benilla_protocol::field::{
    FIELD_PLAYER_FARSIGHT, FIELD_UNIT_CHARM, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_FACTIONTEMPLATE,
    FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH,
};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use bevy::prelude::*;

use super::characterization_tests::{pin, self_values, Rig, Seen, ME, OBJECT_TYPE_PLAYER};
use super::input_characterization_tests as input;
use crate::player::move_queue::MoveEvent;
use benilla_session::net::MoveKind;

/// A Wintergrasp Demolisher (`Vehicle.dbc` 106).
pub(super) const DEMOLISHER: u64 = 0xF150_0000_0000_0106;
pub(super) const DEMOLISHER_ID: u32 = 106;
/// The Traveler's Tundra Mammoth (`Vehicle.dbc` 312), a player's own vehicle.
const MAMMOTH_ID: u32 = 312;
/// A party member.
const P1: u64 = 0x21;

/// Every vehicle event.
const EVENTS: &[&str] = &[
    "UNIT_ENTERING_VEHICLE",
    "UNIT_ENTERED_VEHICLE",
    "UNIT_EXITING_VEHICLE",
    "UNIT_EXITED_VEHICLE",
    "VEHICLE_PASSENGERS_CHANGED",
    "VEHICLE_UPDATE",
    "VEHICLE_ANGLE_SHOW",
    "VEHICLE_POWER_SHOW",
    "VEHICLE_ANGLE_UPDATE",
    "PLAYER_GAINS_VEHICLE_DATA",
    "PLAYER_LOSES_VEHICLE_DATA",
];

/// The seat verbs read at each event.
const SEAT_VERBS: &[&str] = &[
    "veh", "inveh", "ctlveh", "vui", "vskin", "vseats", "canexit", "vehui",
];

/// The mover's aim verbs.
const AIM_VERBS: &[&str] = &["aimadj", "poweradj", "aimang"];

/// A creature at our feet holding vehicle `id`, charmed by `charmer`.
pub(super) fn vehicle_create(guid: u64, id: u32, charmer: u64) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Unit,
        display_id: None,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: Some((id, 0.0)),
        attack_target: None,
        spawned: false,
        fields: ObjectFields::from_pairs(&[
            (2, 0x9),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_LEVEL, 80),
            (FIELD_UNIT_FACTIONTEMPLATE, 1),
            (FIELD_UNIT_CHARMEDBY, charmer as u32),
            (FIELD_UNIT_CHARMEDBY + 1, (charmer >> 32) as u32),
        ])
        .into_created(ObjectType::Unit),
    }
}

/// A player in view beside us.
fn player_create(guid: u64) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: None,
        position: [-8948.0, -132.493, 83.5312],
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
        fields: ObjectFields::from_pairs(&[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_LEVEL, 80),
            (FIELD_UNIT_FACTIONTEMPLATE, 1),
        ])
        .into_created(ObjectType::Player),
    }
}

/// Our `UNIT_FIELD_CHARM`.
fn charm(guid: u64) -> SessionEvent {
    self_values(&[
        (FIELD_UNIT_CHARM, guid as u32),
        (FIELD_UNIT_CHARM + 1, (guid >> 32) as u32),
    ])
}

/// Our `PLAYER_FARSIGHT`, which a server sets to the vehicle it seats us in.
fn farsight(guid: u64) -> SessionEvent {
    self_values(&[
        (FIELD_PLAYER_FARSIGHT, guid as u32),
        (FIELD_PLAYER_FARSIGHT + 1, (guid >> 32) as u32),
    ])
}

fn control(mover: u64) -> SessionEvent {
    SessionEvent::ClientControl {
        mover,
        allow_move: true,
    }
}

/// The movement's last update no later than the frame's clock, as the input pass finds it.
fn clock_is_the_last_update(rig: &mut Rig) {
    let world = rig.app.world_mut();
    let now = crate::runtime::async_clock::frame_now(world);
    world.resource_mut::<crate::player::Player>().driven.last_ms = Some(now);
}

/// The bar a server sends for the vehicle we take, the vehicle its head.
fn pet_bar(guid: u64) -> SessionEvent {
    use benilla_protocol::messages::{PetSpells, PET_STATE_VEHICLE};
    SessionEvent::PetSpells(Box::new(PetSpells {
        pet_guid: guid,
        state: PET_STATE_VEHICLE,
        ..Default::default()
    }))
}

/// A party of us and `P1`.
fn party() -> SessionEvent {
    SessionEvent::GroupList {
        group_type: 0,
        own_flags: 0,
        own_assignments: 0,
        own_roles: 0,
        members: vec![benilla_protocol::messages::GroupMemberEntry {
            name: "Galas".into(),
            guid: P1,
            status: 1,
            flags: 0,
            roles: 0,
        }],
        leader: ME,
        loot: Some(benilla_protocol::messages::GroupLootInfo {
            method: 3,
            master: 0,
            threshold: 2,
        }),
        difficulties: None,
        lfg_restricted: false,
        lfg_status: 0,
        lfg_slot: 0,
        battleground: false,
        group_guid: 0,
        counter: 0,
    }
}

/// Each section's label, then its lines.
fn sections(parts: &[(&str, Vec<String>)]) -> Vec<String> {
    parts
        .iter()
        .flat_map(|(label, lines)| std::iter::once(format!("-- {label}")).chain(lines.clone()))
        .collect()
}

/// The entity `guid` names.
fn entity(rig: &Rig, guid: u64) -> Entity {
    *rig.app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0
        .get(&guid)
        .expect("held")
}

/// `guid`'s movement transport becomes seat `seat` of `vehicle`, or nothing, as a transport change
/// with no server move lands; then `frames` frames.
pub(super) fn ride(rig: &mut Rig, guid: u64, on: Option<(u64, i8)>, frames: usize) -> Vec<Seen> {
    let e = entity(rig, guid);
    rig.take();
    match on {
        Some((vehicle, seat)) => {
            rig.app.world_mut().entity_mut(e).insert(
                crate::game_world::transport::TransportRider {
                    transport_guid: vehicle,
                    local_pos: [0.0; 3],
                    local_orientation: 0.0,
                    seat,
                },
            );
        }
        None => {
            rig.app
                .world_mut()
                .entity_mut(e)
                .remove::<crate::game_world::transport::TransportRider>();
        }
    }
    rig.run(frames);
    rig.take()
}

/// Run `chunk` with the `World` lent, as a click's script call, and answer what it returns.
fn call(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk))
        .expect("a VM")
        .expect("the chunk runs")
}

/// A Demolisher in view, ours to take.
fn demolisher_rig() -> Option<Rig> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    rig.packets(vec![vehicle_create(DEMOLISHER, DEMOLISHER_ID, ME)], 2);
    Some(rig)
}

/// Boarding the Demolisher's control seat: the seat's events, then the mover handed to the
/// vehicle; leaving it: the mover handed back, then the seat's events. Against the feeds this
/// replaced, each seat change we make as the mover first runs the state setter's slider update for
/// our own body, which holds no vehicle: both shows bare and no angle (`0x748eae` -> `0x74c5a0`).
/// Off the seat we are under no vehicle, so no `VEHICLE_PASSENGERS_CHANGED` tells us (`0x74c6ae`).
/// The mover's events fire from its setter (`0x729010` -> `0x747f40`), as they did.
#[test]
fn boarding_and_leaving_a_demolisher() {
    let Some(mut rig) = demolisher_rig() else {
        return;
    };
    let verbs: Vec<&str> = SEAT_VERBS.iter().chain(AIM_VERBS).copied().collect();
    let board = ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    let take = rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    let give = rig.packets(vec![charm(0), control(ME), farsight(0)], 3);
    let leave = ride(&mut rig, ME, None, 2);
    let lines = |seen: &[Seen]| pin(seen, EVENTS, &verbs);
    let at = |event: &str, verbs: &str| format!("{event} | {verbs}");
    let seated = "veh=0xF150000000000106 inveh=1 ctlveh=false vui=true vskin=Mechanical vseats=3 \
                  canexit=1 vehui=1 aimadj=1 poweradj=nil aimang=0.000";
    let driving = seated.replace("ctlveh=false", "ctlveh=true");
    let out = "veh=nil inveh=nil ctlveh=false vui=false vskin=nil vseats=0 canexit=nil vehui=0 \
               aimadj=nil poweradj=nil aimang=0.000";
    assert_eq!(
        sections(&[
            ("board", lines(&board)),
            ("take", lines(&take)),
            ("give", lines(&give)),
            ("leave", lines(&leave)),
        ]),
        [
            "-- board".to_string(),
            at("VEHICLE_ANGLE_SHOW", seated),
            at("VEHICLE_POWER_SHOW", seated),
            at(
                "UNIT_ENTERING_VEHICLE player true Mechanical VehicleMount true 222",
                seated,
            ),
            at(
                "UNIT_ENTERED_VEHICLE player true Mechanical VehicleMount true 222",
                seated,
            ),
            at("VEHICLE_PASSENGERS_CHANGED", seated),
            "-- take".to_string(),
            at("VEHICLE_UPDATE", &driving),
            at("VEHICLE_ANGLE_SHOW 1", &driving),
            at("VEHICLE_POWER_SHOW", &driving),
            at("VEHICLE_ANGLE_UPDATE -0.12500537931919 0", &driving),
            "-- give".to_string(),
            at("VEHICLE_UPDATE", seated),
            at("VEHICLE_ANGLE_SHOW", seated),
            at("VEHICLE_POWER_SHOW", seated),
            "-- leave".to_string(),
            at("VEHICLE_ANGLE_SHOW", out),
            at("VEHICLE_POWER_SHOW", out),
            at("UNIT_EXITING_VEHICLE player", out),
            at("UNIT_EXITED_VEHICLE player VehicleDismount", out),
        ]
    );
}

/// Our own seat's change to cleared syncs the mover inside the state setter (`0x7489c0`, our unit at
/// `0x748fd1`, states 0 and 3 at `0x748ff4`), ahead of the transition's events its caller raises
/// (`0x749650`): a held key's stopped move starts there, its loot close ahead of the seat-to-none
/// step's `UNIT_EXITING_VEHICLE` and `UNIT_EXITED_VEHICLE`.
#[test]
fn our_seat_cleared_syncs_the_mover_ahead_of_its_signals() {
    let Some(mut rig) = demolisher_rig() else {
        return;
    };
    ride(&mut rig, ME, Some((DEMOLISHER, 1)), 2);
    input::held_but_stopped(&mut rig);
    input::looting(&mut rig);
    let leave = ride(&mut rig, ME, None, 2);
    assert_eq!(
        (
            input::among(
                &leave,
                &["UNIT_EXITING_VEHICLE", "LOOT_CLOSED", "UNIT_EXITED_VEHICLE"]
            ),
            input::started(&rig)
        ),
        (
            vec!["LOOT_CLOSED", "UNIT_EXITING_VEHICLE", "UNIT_EXITED_VEHICLE"],
            [1, 0, 0, 0]
        )
    );
}

/// A player vehicle's data, gained and lost by `SMSG_PLAYER_VEHICLE_DATA` (`0x716db0`).
#[test]
fn a_player_vehicle_s_data_comes_and_goes() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let verbs = &["vseats", "vseat2", "inveh"];
    let gain = rig.packets(
        vec![SessionEvent::PlayerVehicleData {
            guid: ME,
            vehicle_id: MAMMOTH_ID,
        }],
        2,
    );
    let lose = rig.packets(
        vec![SessionEvent::PlayerVehicleData {
            guid: ME,
            vehicle_id: 0,
        }],
        2,
    );
    assert_eq!(
        sections(&[
            ("gain", pin(&gain, EVENTS, verbs)),
            ("lose", pin(&lose, EVENTS, verbs)),
        ]),
        [
            "-- gain",
            "PLAYER_GAINS_VEHICLE_DATA player 225 | vseats=2 vseat2=None/nil inveh=nil",
            "-- lose",
            "PLAYER_LOSES_VEHICLE_DATA player | vseats=0 vseat2=nil inveh=nil",
        ]
    );
}

/// A party member boarding and leaving our mammoth's first seat. Against the feeds this replaced,
/// each change on our vehicle, which is the mover, first runs the state setter's slider update for
/// it (`0x748eae` -> `0x74c5a0`): a record that neither aims nor powers shows both bare, and the
/// angle over ±π/2 follows, since the mover holds a vehicle (`0x5fa910`).
#[test]
fn a_party_member_boards_our_mammoth() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            party(),
            player_create(P1),
            SessionEvent::PlayerVehicleData {
                guid: ME,
                vehicle_id: MAMMOTH_ID,
            },
        ],
        2,
    );
    let verbs = &["vseats", "vseat2", "p1veh", "p1vui"];
    let on = ride(&mut rig, P1, Some((ME, 0)), 2);
    let off = ride(&mut rig, P1, None, 2);
    let on_seat = "vseats=2 vseat2=None/nil p1veh=1 p1vui=false";
    let off_seat = "vseats=2 vseat2=None/nil p1veh=nil p1vui=false";
    let at = |event: &str, verbs: &str| format!("{event} | {verbs}");
    assert_eq!(
        sections(&[
            ("on", pin(&on, EVENTS, verbs)),
            ("off", pin(&off, EVENTS, verbs))
        ]),
        [
            "-- on".to_string(),
            at("VEHICLE_ANGLE_SHOW", on_seat),
            at("VEHICLE_POWER_SHOW", on_seat),
            at("VEHICLE_ANGLE_UPDATE 0.5 0", on_seat),
            at("UNIT_ENTERING_VEHICLE party1 false   false 225", on_seat),
            at("UNIT_ENTERED_VEHICLE party1 false   false 225", on_seat),
            at("VEHICLE_PASSENGERS_CHANGED", on_seat),
            "-- off".to_string(),
            at("VEHICLE_ANGLE_SHOW", off_seat),
            at("VEHICLE_POWER_SHOW", off_seat),
            at("VEHICLE_ANGLE_UPDATE 0.5 0", off_seat),
            at("UNIT_EXITING_VEHICLE party1", off_seat),
            at("UNIT_EXITED_VEHICLE party1 ", off_seat),
            at("VEHICLE_PASSENGERS_CHANGED", off_seat),
        ]
    );
}

/// A `/reload` with a vehicle held runs the world entry's vehicle step (`0x52829e` -> `0x757180`):
/// the bare shows, then the gain again, which the feed this replaced never re-fired on a reload.
#[test]
fn a_reload_in_a_vehicle_hides_the_sliders_and_gains_it_again() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![SessionEvent::PlayerVehicleData {
            guid: ME,
            vehicle_id: MAMMOTH_ID,
        }],
        2,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "PLAYER_ENTERING_WORLD",
                "VEHICLE_ANGLE_SHOW",
                "VEHICLE_POWER_SHOW",
                "PLAYER_GAINS_VEHICLE_DATA"
            ],
            &["vseats"]
        ),
        [
            "PLAYER_ENTERING_WORLD | vseats=2",
            "VEHICLE_ANGLE_SHOW | vseats=2",
            "VEHICLE_POWER_SHOW | vseats=2",
            "PLAYER_GAINS_VEHICLE_DATA player 225 | vseats=2",
        ]
    );
}

/// The verbs that ask or set act inside their call: the launch power (`0x5f9f10`), and the exit
/// (`0x5fb660` -> `0x74c7f0`), the controlled vehicle's dismiss on its queue before the call returns
/// (`0x6ef540`), which its movement idle sends.
#[test]
fn the_exit_and_the_power_act_inside_their_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![vehicle_create(DEMOLISHER, DEMOLISHER_ID, ME)], 2);
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    rx.try_iter().count();
    let power = call(
        &mut rig,
        "VehicleAimSetNormPower(0.5) return string.format('%.2f', VehicleAimGetNormPower())",
    );
    // The exit is the pet's dismiss, which needs the vehicle at the head of our pets (`0x5d46fa`).
    call(&mut rig, "VehicleExit() return 'x'");
    assert_eq!(input::queued(&rig), []);
    rig.packets(vec![pet_bar(DEMOLISHER)], 1);
    rx.try_iter().count();
    let exit = call(&mut rig, "VehicleExit() return 'x'");
    let queued = input::queued(&rig);
    let at_once = input::moves(&rx);
    rig.run(1);
    assert_eq!((power, exit), ("0.50".into(), "x".into()));
    assert_eq!(queued, [MoveEvent::LeaveVehicle { to: None }]);
    assert_eq!(at_once, []);
    assert_eq!(input::moves(&rx), [MoveKind::DismissVehicle]);
}

/// Leaving the vehicle we drive with its keys held (`0x5d46f0`): the input's stop ends the move and
/// takes it up again (`0x5fbf10`), then the request halts the vehicle unsent and tells of it at
/// rest (`0x6f06ab`); our stopped seat then holds it (`0x74bad3`), so the next key moves nothing. A
/// change of seats goes the same way with the seat asked for (`0x6f06d2`). Asked in the input pass,
/// after the frame's clock is stored (`0x47f10d`), so the request queues behind the stops. With no
/// ground under it the vehicle falls, so the stop itself waits for a landing (`0x98c8d0`).
#[test]
fn leaving_the_vehicle_we_drive_halts_it_and_holds_it() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    input::uncovered(&mut rig);
    rig.packets(vec![vehicle_create(DEMOLISHER, DEMOLISHER_ID, ME)], 2);
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    rig.packets(
        vec![
            charm(DEMOLISHER),
            control(DEMOLISHER),
            farsight(DEMOLISHER),
            pet_bar(DEMOLISHER),
        ],
        3,
    );
    input::key_body(&mut rig, "MOVEFORWARD");
    rig.run(2);
    assert_eq!(input::started(&rig), [1, 0, 0, 0], "it drives");
    let told = |rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>| {
        rx.try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::Move { kind, flags, .. } => Some((
                    kind,
                    flags.intersects(crate::units::creature_anim::move_flags::FORWARD),
                )),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    told(&rx);
    clock_is_the_last_update(&mut rig);
    call(&mut rig, "VehicleExit() return 'x'");
    rig.run(1);
    assert_eq!(
        told(&rx),
        [
            (MoveKind::Stop, true),
            (MoveKind::StartForward, true),
            (MoveKind::DismissVehicle, false),
        ]
    );
    input::key_body(&mut rig, "STRAFELEFT");
    rig.run(1);
    assert_eq!(told(&rx), [(MoveKind::Stop, false)], "its seat stopped");
    assert_eq!(input::started(&rig), [0; 4]);
    call(&mut rig, "VehicleNextSeat() return 'x'");
    rig.run(1);
    let next = MoveKind::ChangeSeats {
        vehicle: 0,
        seat: 1,
    };
    assert_eq!(told(&rx), [(next, false)]);
}

/// A rooted vehicle whose server turns it as it takes the reins: the root refuses the path and leaves
/// its facing (`0x6eb6a1`), which the vehicle's block keeps while no mover steers it, whatever the
/// turn toward it shows (`0x735f60`).
#[test]
fn a_vehicle_no_one_steers_keeps_the_facing_its_server_gave_it() {
    use benilla_protocol::MoverState;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut create = vehicle_create(DEMOLISHER, DEMOLISHER_ID, ME);
    if let SessionEvent::ObjectCreate { mover, .. } = &mut create {
        *mover = Some(MoverState {
            flags: crate::units::creature_anim::move_flags::ROOT,
            pitch: 0.0,
            flags2: 0,
        });
    }
    rig.packets(vec![create], 2);
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    let e = entity(&rig, DEMOLISHER);
    let at = |rig: &Rig| {
        let world = rig.app.world();
        let shown = world.get::<bevy::prelude::Transform>(e).expect("held");
        (
            world
                .resource::<crate::player::Player>()
                .driven
                .block
                .facing,
            shown.rotation.to_euler(bevy::prelude::EulerRot::YXZ).0,
        )
    };
    let start = [-8949.95, -132.493, 83.5312];
    rig.packets(
        vec![
            SessionEvent::ClientControl {
                mover: DEMOLISHER,
                allow_move: false,
            },
            SessionEvent::MonsterMove {
                guid: DEMOLISHER,
                transport: None,
                seat: -1,
                exit_voluntary: false,
                start,
                spline_id: 9,
                path: vec![start, start],
                facing: benilla_protocol::MonsterMoveFacing::Angle(2.0),
                stop: false,
                duration_ms: 1,
                flying: false,
                run_mode: true,
                arc: None,
                facing_fixed: false,
                falling: false,
                animation: None,
                cycle: None,
                spline_flags: 0,
                waypoints: vec![start],
            },
        ],
        1,
    );
    let mut turning = false;
    for _ in 0..6 {
        let (facing, shown) = at(&rig);
        assert_eq!(facing, 2.0);
        turning |= shown != 2.0;
        rig.run(1);
    }
    assert!(turning, "it shows the turn");
}

/// The mover handed back to us and our move to another seat in one poll, the vehicle turned since we
/// boarded: our body is taken on its own block, facing as its seat on the vehicle does (`0x717ec0`),
/// not as it did before it boarded, though it stands and faces just as the vehicle.
#[test]
fn our_body_taken_back_on_a_seat_faces_as_the_vehicle_we_turned() {
    let Some(mut rig) = demolisher_rig() else {
        return;
    };
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    let facing = |rig: &Rig| rig.app.world().resource::<crate::player::Player>().facing();
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .hold_seat(None, 1.0);
    rig.run(2);
    let turned = facing(&rig);
    assert!(
        (turned - 1.0).abs() < 1.0e-3,
        "the vehicle turned: {turned}"
    );
    rig.packets(
        vec![
            control(ME),
            charm(0),
            farsight(0),
            SessionEvent::MonsterMove {
                guid: ME,
                transport: Some(DEMOLISHER),
                seat: 1,
                exit_voluntary: false,
                start: [0.0; 3],
                spline_id: 9,
                path: vec![[0.0; 3], [0.0; 3]],
                facing: benilla_protocol::MonsterMoveFacing::Angle(0.0),
                stop: false,
                duration_ms: 1,
                flying: false,
                run_mode: true,
                arc: None,
                facing_fixed: false,
                falling: false,
                animation: None,
                cycle: None,
                spline_flags: 0x80_0000,
                waypoints: vec![[0.0; 3]],
            },
        ],
        5,
    );
    let rider = *rig
        .app
        .world()
        .get::<crate::game_world::transport::TransportRider>(entity(&rig, ME))
        .expect("aboard");
    assert_eq!(rider.seat, 1);
    let there = crate::units::creature_anim::wrap_pi(rider.local_orientation);
    let now = facing(&rig);
    assert!(
        there.abs() < 1.0e-3 && (now - turned).abs() < 1.0e-3,
        "{there} on the seat, {now} in the world, the vehicle {turned}"
    );
}

/// A member out of view whose party stats move its seat: the dispatch's seat arm (`0x6cf740`)
/// runs on the stored record's change, its seat id against the new one (`0x6cfd79` -> `0x6cba60`),
/// not on the packet's flag. A first seat of 0 and a seat sent again are no change; a seat id
/// enters the seat with no vehicle record (`0x6cf988`); a full packet without the seat zeroes the
/// record, which leaves it (`0x6cf9a3`). The feeds this replaced fired nothing. `UnitInVehicle`
/// reads the record's status bit, which these packets leave.
#[test]
fn an_unheld_member_s_seat_from_the_party_stats() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![party()], 2);
    let stats = |full: bool, seat: Option<u32>| SessionEvent::PartyMemberStats {
        guid: P1,
        full,
        info: Box::new(benilla_protocol::messages::PartyMemberStatsInfo {
            vehicle_seat: seat,
            ..Default::default()
        }),
    };
    let verbs = &["p1veh", "p1vui"];
    let none = rig.packets(vec![stats(true, Some(0))], 2);
    let on = rig.packets(vec![stats(false, Some(1554))], 2);
    let again = rig.packets(vec![stats(false, Some(1554))], 2);
    let off = rig.packets(vec![stats(true, None)], 2);
    assert_eq!(
        sections(&[
            ("none", pin(&none, EVENTS, verbs)),
            ("on", pin(&on, EVENTS, verbs)),
            ("again", pin(&again, EVENTS, verbs)),
            ("off", pin(&off, EVENTS, verbs)),
        ]),
        [
            "-- none",
            "-- on",
            "UNIT_ENTERING_VEHICLE party1 true Mechanical VehicleMount true 0 | p1veh=nil p1vui=true",
            "UNIT_ENTERED_VEHICLE party1 true Mechanical VehicleMount true 0 | p1veh=nil p1vui=true",
            "-- again",
            "-- off",
            "UNIT_EXITING_VEHICLE party1 | p1veh=nil p1vui=false",
            "UNIT_EXITED_VEHICLE party1  | p1veh=nil p1vui=false",
        ]
    );
}

/// The seat's zoom as each frame's movement idle saw it, read just ahead of our control.
#[derive(bevy::prelude::Resource, Default)]
struct ControlSeesZoom(Vec<String>);

fn zoom_line(zoom: &crate::player::camera_zoom::VehicleSeatZoom) -> String {
    format!("{:?} {:?} {}", zoom.range, zoom.ask, zoom.vehicle)
}

fn capture_zoom(
    zoom: bevy::prelude::Res<crate::player::camera_zoom::VehicleSeatZoom>,
    mut seen: bevy::prelude::ResMut<ControlSeesZoom>,
) {
    seen.0.push(zoom_line(&zoom));
}

/// A seat's zoom reaches our control a frame after the seat sets it: the vehicle camera's state is
/// the camera update's (`0x607b00` calls `0x606f90` at `0x607b71`, it `0x600970` at `0x606fe0`, it
/// `0x75af40` at `0x600984`), in the world update, and the movement idle (`0x6f1490`) that runs our
/// control comes ahead of the world update.
#[test]
fn a_seats_zoom_reaches_our_control_the_next_frame() {
    use bevy::prelude::IntoScheduleConfigs;
    let Some(mut rig) = demolisher_rig() else {
        return;
    };
    rig.app.init_resource::<ControlSeesZoom>().add_systems(
        crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
        capture_zoom.before(crate::player::PlayerControlSet),
    );
    let at_end = |rig: &Rig| {
        zoom_line(
            rig.app
                .world()
                .resource::<crate::player::camera_zoom::VehicleSeatZoom>(),
        )
    };
    let before = at_end(&rig);
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 0);
    // Each frame: what control read, and the seat's zoom at the frame's end.
    let mut frames = Vec::new();
    for _ in 0..6 {
        rig.run(1);
        let control = rig
            .app
            .world()
            .resource::<ControlSeesZoom>()
            .0
            .last()
            .cloned()
            .expect("the movement idle ran");
        frames.push((control, at_end(&rig)));
    }
    let first = frames
        .iter()
        .position(|f| f.1 != before)
        .unwrap_or_else(|| panic!("the seat sets its zoom: {frames:?}"));
    assert_eq!(
        frames[first].0, before,
        "control reads the old zoom: {frames:?}"
    );
    assert_eq!(
        frames[first + 1].0,
        frames[first].1,
        "the next frame's control reads the seat's: {frames:?}"
    );
}

/// A seat change whose motion runs out posts its events from the next frame's passengers' walk
/// (`0x74b07a`; `0x74b130` at `0x4fa7ae`, `0x74b0b0` -> `0x74af70`), in the world update, after the
/// frame's `OnUpdate` pass (`0x4a8720` paints the UI's layer update ahead of the world's). Ours to
/// the ground changes no passengers of a vehicle we are under (`0x74c6ae`).
#[test]
fn a_seat_change_that_runs_out_posts_after_the_frames_on_update() {
    let Some(mut rig) = demolisher_rig() else {
        return;
    };
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    call(
        &mut rig,
        r#"local f = CreateFrame("Frame")
        f:SetScript("OnUpdate", function() CHARZ_LOG[#CHARZ_LOG + 1] = "ONUPDATE\t\t" end)
        return "" "#,
    );
    rig.run(1);
    // Our exit's motion, due already.
    let e = entity(&rig, ME);
    let seat = *rig
        .app
        .world()
        .get::<crate::units::vehicle::Passenger>(e)
        .expect("seated");
    // Off the transport, as the exit's packet leaves it, so the passengers' track keeps the motion.
    rig.app
        .world_mut()
        .entity_mut(e)
        .remove::<crate::game_world::transport::TransportRider>();
    rig.app.world_mut().entity_mut(e).insert((
        crate::units::vehicle::Passenger { state: 5, ..seat },
        crate::units::vehicle::Transit {
            end_s: Some(0.0),
            ..crate::units::vehicle::Transit::at(0.0)
        },
    ));
    rig.take();
    rig.run(2);
    let seen = rig.take();
    assert_eq!(
        pin(
            &seen,
            &[
                "ONUPDATE",
                "UNIT_EXITED_VEHICLE",
                "VEHICLE_PASSENGERS_CHANGED"
            ],
            &[]
        ),
        [
            "ONUPDATE",
            "ONUPDATE",
            "UNIT_EXITED_VEHICLE player VehicleDismount",
        ]
    );
}

/// Each unit keeps its own move queue and the movers walk runs it as that unit's (`0x6f13e0` ->
/// `0x6f09f0` at `0x6f147f`), skipping a unit on a path (`0x6f1421`): a root queued on our body
/// under its path waits there, the mover setter skips the flush (`0x7290c7`-`0x7290d8`), and the
/// root stays our body's across the store (`0x72910a`), never run on the vehicle taken. The control
/// update, the root and the path come in one poll and the far sight that hands the vehicle over in
/// the next; the root is acked from our own rooted status once our path runs out, and the
/// vehicle's block takes no root.
#[test]
fn a_root_left_on_our_body_at_a_skipped_flush_stays_our_bodys() {
    use crate::units::creature_anim::move_flags::ROOT;
    use benilla_protocol::messages::MoveMode;
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![vehicle_create(DEMOLISHER, DEMOLISHER_ID, ME)], 2);
    input::uncovered(&mut rig);
    rig.run(1);
    input::key_body(&mut rig, "MOVEFORWARD");
    rig.run(1);
    rx.try_iter().for_each(drop);
    let start = benilla_assets::coords::bevy_to_wow(input::pos(&rig));
    let end = [start[0] + 1.0, start[1], start[2]];
    let line = |c: ClientCommand| match c {
        ClientCommand::Move { kind, flags, .. } => {
            Some(format!("{kind:?} rooted={}", flags.contains(ROOT)))
        }
        ClientCommand::MoveModeAck {
            guid, mode, flags, ..
        } => Some(format!(
            "ack {mode:?} {} rooted={}",
            if guid == ME { "ours" } else { "theirs" },
            flags.contains(ROOT)
        )),
        ClientCommand::SetActiveMover { guid } => Some(format!(
            "set {}",
            if guid == ME { "ours" } else { "vehicle" }
        )),
        ClientCommand::NotActiveMover { .. } => Some("not".into()),
        _ => None,
    };
    rig.packets(
        vec![
            control(DEMOLISHER),
            SessionEvent::MonsterMove {
                guid: ME,
                transport: None,
                seat: -1,
                exit_voluntary: false,
                start,
                spline_id: 9,
                path: vec![start, end],
                facing: benilla_protocol::MonsterMoveFacing::None,
                stop: false,
                duration_ms: 1500,
                flying: false,
                run_mode: true,
                arc: None,
                facing_fixed: false,
                falling: false,
                animation: None,
                cycle: None,
                spline_flags: 0,
                waypoints: vec![end],
            },
            SessionEvent::MoveMode {
                guid: ME,
                counter: 4,
                mode: MoveMode::Root,
                apply: true,
            },
        ],
        1,
    );
    rig.packets(vec![charm(DEMOLISHER), farsight(DEMOLISHER)], 1);
    let mut sent: Vec<String> = Vec::new();
    // The path runs on the clock, so the frames wait it out.
    for _ in 0..600 {
        sent.extend(rx.try_iter().filter_map(line));
        if sent.iter().any(|s| s.starts_with("ack")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.run(1);
    }
    sent.extend(rx.try_iter().filter_map(line));
    let driven_rooted = rig
        .app
        .world()
        .resource::<crate::player::Player>()
        .driven
        .block
        .flags
        & benilla_movement::flags::ROOT
        != 0;
    let ack = sent.iter().position(|s| s.starts_with("ack"));
    let set = sent.iter().position(|s| s == "set vehicle");
    assert_eq!(
        (
            sent.first().cloned(),
            ack.is_some_and(|a| set.is_some_and(|s| a > s)),
            sent.iter()
                .filter(|s| s.starts_with("ack"))
                .cloned()
                .collect::<Vec<_>>(),
            sent.iter()
                .filter(|s| !s.starts_with("ack") && s.contains("rooted=true"))
                .count(),
            driven_rooted,
        ),
        (
            Some("set vehicle".to_string()),
            true,
            vec!["ack Root ours rooted=true".to_string()],
            0,
            false
        ),
        "{sent:?}"
    );
}

/// A monster move on our body while the vehicle is the mover is our body's own (`0x73c8e0`): it
/// flushes our body's queue at its head (`0x73c90b` -> `0x6ed7e0`), so a root waiting under our
/// body's long path goes to its ack at once, and the stop ends that path rather than leaving it to
/// hold the queue until it would have run out (`0x6f1421`).
#[test]
fn a_stop_on_our_body_off_the_mover_flushes_its_queue() {
    use benilla_protocol::messages::MoveMode;
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![vehicle_create(DEMOLISHER, DEMOLISHER_ID, ME)], 2);
    input::uncovered(&mut rig);
    rig.run(1);
    rx.try_iter().for_each(drop);
    let start = benilla_assets::coords::bevy_to_wow(input::pos(&rig));
    let end = [start[0] + 50.0, start[1], start[2]];
    let line = |c: ClientCommand| match c {
        ClientCommand::MoveModeAck { guid, mode, .. } => Some(format!(
            "ack {mode:?} {}",
            if guid == ME { "ours" } else { "theirs" }
        )),
        ClientCommand::SetActiveMover { guid } => Some(format!(
            "set {}",
            if guid == ME { "ours" } else { "vehicle" }
        )),
        ClientCommand::MoveSplineDone { spline_id, .. } => Some(format!("done {spline_id}")),
        _ => None,
    };
    let path = |stop: bool, id: u32| SessionEvent::MonsterMove {
        guid: ME,
        transport: None,
        seat: -1,
        exit_voluntary: false,
        start,
        spline_id: id,
        path: if stop { Vec::new() } else { vec![start, end] },
        facing: benilla_protocol::MonsterMoveFacing::None,
        stop,
        duration_ms: if stop { 0 } else { 60_000 },
        flying: false,
        run_mode: true,
        arc: None,
        facing_fixed: false,
        falling: false,
        animation: None,
        cycle: None,
        spline_flags: 0,
        waypoints: if stop { Vec::new() } else { vec![end] },
    };
    rig.packets(
        vec![
            control(DEMOLISHER),
            path(false, 9),
            SessionEvent::MoveMode {
                guid: ME,
                counter: 4,
                mode: MoveMode::Root,
                apply: true,
            },
        ],
        1,
    );
    rig.packets(vec![charm(DEMOLISHER), farsight(DEMOLISHER)], 1);
    let mut sent: Vec<String> = Vec::new();
    for _ in 0..20 {
        sent.extend(rx.try_iter().filter_map(line));
        rig.run(1);
    }
    sent.extend(rx.try_iter().filter_map(line));
    let held = sent.clone();
    rig.packets(vec![path(true, 10)], 1);
    for _ in 0..5 {
        rig.run(1);
    }
    sent.extend(rx.try_iter().filter_map(line));
    assert_eq!(
        (held, sent),
        (
            vec!["set vehicle".to_string()],
            vec!["set vehicle".to_string(), "ack Root ours".to_string()]
        )
    );
}

/// A root read ahead of a path on our body runs at the path's own head (`0x73c90b` -> `0x6ed7e0`),
/// so it refuses that path (`0x6eb6a1`), whose done our body, the mover, sends at once (`0x6eaecb`).
#[test]
fn a_root_ahead_of_a_path_on_our_body_refuses_it() {
    use benilla_protocol::messages::MoveMode;
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    input::uncovered(&mut rig);
    rig.run(1);
    rx.try_iter().for_each(drop);
    let start = benilla_assets::coords::bevy_to_wow(input::pos(&rig));
    let end = [start[0] + 50.0, start[1], start[2]];
    rig.packets(
        vec![
            SessionEvent::MoveMode {
                guid: ME,
                counter: 4,
                mode: MoveMode::Root,
                apply: true,
            },
            SessionEvent::MonsterMove {
                guid: ME,
                transport: None,
                seat: -1,
                exit_voluntary: false,
                start,
                spline_id: 9,
                path: vec![start, end],
                facing: benilla_protocol::MonsterMoveFacing::None,
                stop: false,
                duration_ms: 60_000,
                flying: false,
                run_mode: true,
                arc: None,
                facing_fixed: false,
                falling: false,
                animation: None,
                cycle: None,
                spline_flags: 0,
                waypoints: vec![end],
            },
        ],
        2,
    );
    let sent: Vec<String> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::MoveModeAck { mode, .. } => Some(format!("ack {mode:?}")),
            ClientCommand::MoveSplineDone { spline_id, .. } => Some(format!("done {spline_id}")),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["ack Root", "done 9"]);
}

/// A path on our rooted body while the vehicle is the mover is refused by its own root
/// (`0x6eb6a1`), so the move takes its no-path leg: our body faces as it says and is put at the
/// path's end (`0x73d199`: `0x6ee510` at `0x73d218`, `0x6f11b0` at `0x73d233`), nothing walking it
/// there, and owes no done off the mover (`0x6eaecb`).
#[test]
fn a_path_our_rooted_body_refuses_off_the_mover_puts_it_at_the_end() {
    use benilla_protocol::messages::MoveMode;
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![vehicle_create(DEMOLISHER, DEMOLISHER_ID, ME)], 2);
    input::uncovered(&mut rig);
    rig.run(1);
    let start = benilla_assets::coords::bevy_to_wow(input::pos(&rig));
    let end = [start[0] + 50.0, start[1], start[2]];
    rig.packets(
        vec![SessionEvent::MoveMode {
            guid: ME,
            counter: 4,
            mode: MoveMode::Root,
            apply: true,
        }],
        3,
    );
    rig.packets(vec![control(DEMOLISHER)], 1);
    rig.packets(vec![charm(DEMOLISHER), farsight(DEMOLISHER)], 3);
    rx.try_iter().for_each(drop);
    rig.packets(
        vec![SessionEvent::MonsterMove {
            guid: ME,
            transport: None,
            seat: -1,
            exit_voluntary: false,
            start,
            spline_id: 9,
            path: vec![start, end],
            facing: benilla_protocol::MonsterMoveFacing::Angle(1.0),
            stop: false,
            duration_ms: 60_000,
            flying: false,
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            animation: None,
            cycle: None,
            spline_flags: 0,
            waypoints: vec![end],
        }],
        1,
    );
    for _ in 0..5 {
        rig.run(1);
    }
    let dones = rx
        .try_iter()
        .filter(|c| matches!(c, ClientCommand::MoveSplineDone { .. }))
        .count();
    let world = rig.app.world_mut();
    let mut q = world
        .query_filtered::<(&Transform, Option<&crate::net::Spline>), With<benilla_session::net::SelfPlayer>>(
        );
    let (t, spline) = q.single(world).expect("our body");
    let at = benilla_assets::coords::bevy_to_wow(t.translation);
    let yaw = t.rotation.to_euler(EulerRot::YXZ).0;
    assert_eq!(
        (
            (at[0] - end[0]).abs() < 0.01 && (at[1] - end[1]).abs() < 0.01,
            (yaw - 1.0).abs() < 1e-4,
            spline.is_some(),
            dones,
        ),
        (true, true, false, 0),
        "at {at:?} facing {yaw}"
    );
}

/// The order of one frame's `OnUpdate`s and a pitching mover's angle report: the world frame's
/// hooked `OnUpdate`, a `UIParent` child's, and `VEHICLE_ANGLE_UPDATE`.
fn pitch_frame(rig: &mut Rig) -> String {
    rig.run(1);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>("local t = table.concat(CHARZ_PITCH, ', '); CHARZ_PITCH = {}; return t")
    })
    .expect("a VM")
    .expect("the log")
}

/// The Demolisher's create block grants `ALWAYS_ALLOW_PITCHING` (`0x20`), which the movement
/// layer's pitch start needs on land (`0x989220`).
fn grant_always_allow_pitching(rig: &mut Rig) {
    let e = entity(rig, DEMOLISHER);
    rig.app
        .world_mut()
        .entity_mut(e)
        .insert(crate::units::vehicle::MoveFlags2(0x20));
}

/// The Demolisher in our control, its aim's up key held (`VehicleAimUpStart`): each frame's angle
/// report (`0x5fa910`, the input control's step at `0x4fa33c` -> `0x5fac4b`) comes after the world
/// frame's own `OnUpdate` (`0x4fa052`) and ahead of a `UIParent` child's, later in the walk.
#[test]
fn a_pitching_movers_angle_against_the_frames_on_updates() {
    let Some(mut rig) = demolisher_rig() else {
        return;
    };
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    grant_always_allow_pitching(&mut rig);
    rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            r#"CHARZ_PITCH = {}
               WorldFrame:HookScript("OnUpdate", function()
                   CHARZ_PITCH[#CHARZ_PITCH + 1] = "WorldFrame"
               end)
               local child = CreateFrame("Frame", nil, UIParent)
               child:SetScript("OnUpdate", function()
                   CHARZ_PITCH[#CHARZ_PITCH + 1] = "child"
               end)
               local e = CreateFrame("Frame")
               e:RegisterEvent("VEHICLE_ANGLE_UPDATE")
               e:SetScript("OnEvent", function(_, ev) CHARZ_PITCH[#CHARZ_PITCH + 1] = ev end)"#,
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    pitch_frame(&mut rig);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("VehicleAimUpStart()"))
        .expect("a VM")
        .expect("the key");
    let frames = [pitch_frame(&mut rig), pitch_frame(&mut rig)];
    assert_eq!(
        frames,
        [
            "WorldFrame, VEHICLE_ANGLE_UPDATE, child",
            "WorldFrame, VEHICLE_ANGLE_UPDATE, child",
        ]
    );
}

/// The Demolisher in our control with a Lua log of `WorldFrame`'s hooked `OnUpdate` ("wf"), a
/// `WorldFrame` child's ("wfchild") and each `VEHICLE_ANGLE_UPDATE` with its first argument.
fn aiming_demolisher() -> Option<Rig> {
    let mut rig = demolisher_rig()?;
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    grant_always_allow_pitching(&mut rig);
    rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            r#"CHARZ_AIM = {}
               WorldFrame:HookScript("OnUpdate", function() CHARZ_AIM[#CHARZ_AIM + 1] = "wf" end)
               local child = CreateFrame("Frame", nil, WorldFrame)
               child:SetScript("OnUpdate", function() CHARZ_AIM[#CHARZ_AIM + 1] = "wfchild" end)
               local e = CreateFrame("Frame")
               e:RegisterEvent("VEHICLE_ANGLE_UPDATE")
               e:SetScript("OnEvent", function(_, _, a)
                   CHARZ_AIM[#CHARZ_AIM + 1] = string.format("angle %.4f", a)
               end)"#,
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    Some(rig)
}

/// One frame's log from [`aiming_demolisher`].
fn aim_frame(rig: &mut Rig) -> Vec<String> {
    rig.run(1);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Vec<String>>("local t = CHARZ_AIM; CHARZ_AIM = {}; return t")
    })
    .expect("a VM")
    .expect("the log")
}

/// The held aim's angle report (`0x5fa910`, from the input control's per-frame step at `0x4fa33c`
/// -> `0x5fac4b`) is the world frame's work: after its own `OnUpdate` (`0x4fa052`) and ahead of its
/// children's (stratum WORLD, `0x4fad83`).
#[test]
fn a_held_aims_angle_comes_between_the_world_frame_and_its_child() {
    let Some(mut rig) = aiming_demolisher() else {
        return;
    };
    aim_frame(&mut rig);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("VehicleAimUpStart()"))
        .expect("a VM")
        .expect("the key");
    let shape = |f: Vec<String>| -> Vec<String> {
        f.into_iter()
            .map(|l| {
                if l.starts_with("angle") {
                    "angle".into()
                } else {
                    l
                }
            })
            .collect()
    };
    let frames = [shape(aim_frame(&mut rig)), shape(aim_frame(&mut rig))];
    assert_eq!(
        frames,
        [["wf", "angle", "wfchild"], ["wf", "angle", "wfchild"]],
    );
}

/// The aim's pitch is the mover's movement pitch: the key's press queues the pitch-to-angle event
/// (`0x6f1310` -> `0x6ef490`, event `0x36`), the movement idle turns it and queues the stop at the
/// limit (`0x6ef7a0`, event `0x33`), and the input control's per-frame step (`0x5fac35`-`0x5fac4b`)
/// reports the pitch every pitching frame for any vehicle record, with no `0x400` gate.
#[test]
fn the_aim_pitch_turns_in_the_movement_layer_and_reports_every_frame() {
    let Some(mut rig) = demolisher_rig() else {
        return;
    };
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    grant_always_allow_pitching(&mut rig);
    rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
    {
        let world = rig.app.world_mut();
        let mut catalog = (*world
            .resource::<crate::units::vehicle::VehicleTables>()
            .catalog)
            .clone();
        let rec = catalog.vehicles.get_mut(&DEMOLISHER_ID).expect("the row");
        rec.flags = 0x40;
        rec.pitch_min = -1.0;
        rec.pitch_max = 1.0;
        world
            .resource_mut::<crate::units::vehicle::VehicleTables>()
            .catalog = std::sync::Arc::new(catalog);
        let p = &mut *world.resource_mut::<crate::player::Player>();
        // A headless rig streams no terrain, so the settle hold never releases on its own, and
        // the activation's fall (`0x6efc7a`) found no floor under the body: the rig stands it on
        // its ground, where a seated demolisher is.
        p.settling = false;
        p.driven.block.flags &= !benilla_movement::flags::FALLING;
        p.driven.block.pitch_rate = std::f32::consts::PI;
        p.driven.block.pitch = 0.0;
    }
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            r#"CHARZ_MOVE = {}
               local e = CreateFrame("Frame")
               e:RegisterEvent("VEHICLE_ANGLE_UPDATE")
               e:SetScript("OnEvent", function(_, _, norm, a)
                   CHARZ_MOVE[#CHARZ_MOVE + 1] = string.format("%.3f %.3f", norm, a)
               end)"#,
        )
    })
    .expect("a VM")
    .expect("the chunk runs");
    rig.run(1);
    rig.take();
    let _ = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Vec<String>>("CHARZ_MOVE = {} return CHARZ_MOVE")
    });
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("VehicleAimUpStart()"))
        .expect("a VM")
        .expect("the key");
    {
        let world = rig.app.world();
        let p = world.resource::<crate::player::Player>();
        assert_eq!(
            p.driven.queue.timed().last().map(|q| q.1),
            Some(crate::player::move_queue::MoveEvent::PitchToAngle(1.0)),
            "the key queues the pitch-to-angle target at the record's limit"
        );
        assert_eq!(
            p.driven.block.flags & benilla_movement::flags::PITCH_UP,
            0,
            "nothing turns until the movement idle runs the event"
        );
        assert_eq!(p.driven.block.pitch, 0.0);
    }
    let frame_log = |rig: &mut Rig| -> (Vec<String>, f32, u32) {
        rig.run(1);
        let angles = super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<Vec<String>>("local t = CHARZ_MOVE CHARZ_MOVE = {} return t")
        })
        .expect("a VM")
        .expect("the log");
        let world = rig.app.world();
        let p = world.resource::<crate::player::Player>();
        (angles, p.driven.block.pitch, p.driven.block.flags)
    };
    // The frame the event runs starts the pitch; it may move nothing until the next span.
    let (angles, mut prev, flags) = frame_log(&mut rig);
    assert_ne!(flags & benilla_movement::flags::PITCH_UP, 0);
    let norm = (prev + 1.0) / 2.0;
    assert_eq!(
        angles,
        [format!("{norm:.3} {prev:.3}")],
        "one report for the record with no 0x400"
    );
    for _ in 0..2 {
        let (angles, pitch, _) = frame_log(&mut rig);
        let norm = (pitch + 1.0) / 2.0;
        assert_eq!(
            angles,
            [format!("{norm:.3} {pitch:.3}")],
            "one report for the record with no 0x400 each pitching frame"
        );
        assert!(
            pitch > prev,
            "the movement layer turned the pitch: {prev} -> {pitch}"
        );
        prev = pitch;
    }
}

/// Mouselook's vehicle pitch is the relative move's (`0x5fba60` at `0x512ce7` -> `0x5fb3a0` at
/// `0x5fbb9d`; the camera route `0x5fbbb4` -> `0x6023d0` -> `0x5fbe70` at `0x6025f4`), set ahead of
/// the movement idle (`0x6f1490`) so the pitch event it queues at the move's clock runs in that
/// frame's movement idle: one frame with vertical mouse motion applies the mover's pitch.
#[test]
fn a_mouse_aimed_pitch_turns_in_the_same_frames_movement_idle() {
    let Some(mut rig) = demolisher_rig() else {
        return;
    };
    super::input_characterization_tests::uncovered(&mut rig);
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
    {
        let world = rig.app.world_mut();
        let mut catalog = (*world
            .resource::<crate::units::vehicle::VehicleTables>()
            .catalog)
            .clone();
        let rec = catalog.vehicles.get_mut(&DEMOLISHER_ID).expect("the row");
        rec.flags = 0x40;
        rec.pitch_min = -1.0;
        rec.pitch_max = 1.0;
        rec.mouse_look_offset_pitch = 0.0;
        world
            .resource_mut::<crate::units::vehicle::VehicleTables>()
            .catalog = std::sync::Arc::new(catalog);
    }
    rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    {
        let world = rig.app.world_mut();
        world.resource_mut::<crate::player::Player>().settling = false;
        let mut q = world.query::<&mut bevy::window::Window>();
        for mut w in q.iter_mut(world) {
            w.focused = true;
        }
    }
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("MouselookStart()"))
        .expect("a VM")
        .expect("the chunk runs");
    // A look session is up and the aim's first camera pitch is seen.
    rig.run(2);
    let pitch = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::player::Player>()
            .driven
            .block
            .pitch
    };
    assert_eq!(pitch(&rig), 0.0, "no motion, no pitch yet");
    rig.app
        .world_mut()
        .write_message(bevy::input::mouse::MouseMotion {
            delta: Vec2::new(0.0, 100.0),
        });
    rig.run(1);
    let p = rig.app.world().resource::<crate::player::Player>();
    assert!(
        (p.driven.block.pitch - p.mouse_aim_pitch()).abs() < 1e-5 && p.mouse_aim_pitch() < -0.1,
        "the move's pitch set ran in this frame's movement idle: aim {}, block {}",
        p.mouse_aim_pitch(),
        p.driven.block.pitch
    );
}

/// The Demolisher in our control, looking, with a row whose `flags` pick mouselook's aim route and
/// whose `offset` is its `MouseLookOffsetPitch`.
fn aim_mouse_rig(flags: u32, offset: f32) -> Option<Rig> {
    let mut rig = demolisher_rig()?;
    super::input_characterization_tests::uncovered(&mut rig);
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ));
    {
        let world = rig.app.world_mut();
        let mut catalog = (*world
            .resource::<crate::units::vehicle::VehicleTables>()
            .catalog)
            .clone();
        let rec = catalog.vehicles.get_mut(&DEMOLISHER_ID).expect("the row");
        rec.flags = 0x40 | flags;
        rec.pitch_min = -1.0;
        rec.pitch_max = 1.0;
        rec.mouse_look_offset_pitch = offset;
        world
            .resource_mut::<crate::units::vehicle::VehicleTables>()
            .catalog = std::sync::Arc::new(catalog);
    }
    rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    {
        let world = rig.app.world_mut();
        world.resource_mut::<crate::player::Player>().settling = false;
        let mut q = world.query::<&mut bevy::window::Window>();
        for mut w in q.iter_mut(world) {
            w.focused = true;
        }
    }
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("MouselookStart()"))
        .expect("a VM")
        .expect("the chunk runs");
    rig.run(2);
    Some(rig)
}

/// The input pass's move queue, read after the bindings and before the movement idle drains it.
#[derive(Resource, Default)]
struct InputQueue(Vec<(u32, crate::player::move_queue::MoveEvent)>);

fn snapshot_input_queue(mut snap: ResMut<InputQueue>, player: Res<crate::player::Player>) {
    snap.0 = player.driven.queue.timed();
}

/// The camera rig's pitch, for the aim route's tests.
fn cam_pitch(rig: &mut Rig) -> f32 {
    let world = rig.app.world_mut();
    let mut q = world.query_filtered::<&crate::player::FlyCam, With<Camera>>();
    q.single(world).expect("the camera").pitch()
}

/// Each relative move sets the mover's pitch at its own clock read (`0x5fbb94` in the suppressed
/// route, `0x6025aa` in the camera route, `0x5fbe70` at `0x6025f4`), not one summed set in the
/// poll: two moves around a key whose binding holds 20 ms queue two sets, each at its move's time
/// and value.
#[test]
fn mouse_aim_sets_the_pitch_at_each_moves_own_clock() {
    use crate::game_loop::GameLoop;
    use crate::player::move_queue::MoveEvent;
    use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
    use bevy::input::mouse::MouseMotion;
    use bevy::prelude::IntoScheduleConfigs;
    use bevy::window::WindowEvent;
    const HOLD_MS: u32 = 20;
    const OFFSET: f32 = 0.25;
    #[derive(Resource, Default)]
    struct Burst(bool);
    fn deliver(
        mut burst: ResMut<Burst>,
        mut plane: ResMut<ButtonInput<KeyCode>>,
        mut keys: MessageWriter<KeyboardInput>,
        mut moves: MessageWriter<MouseMotion>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        if !std::mem::take(&mut burst.0) {
            return;
        }
        let motion = MouseMotion {
            delta: Vec2::new(0.0, 20.0),
        };
        let key = KeyboardInput {
            key_code: KeyCode::F7,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: bevy::input::ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        };
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
        plane.press(KeyCode::F7);
        keys.write(key.clone());
        window.write(WindowEvent::KeyboardInput(key));
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
    }
    let Some(mut rig) = aim_mouse_rig(0, OFFSET) else {
        return;
    };
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::Automatic)
        .init_resource::<Burst>()
        .init_resource::<InputQueue>()
        .add_systems(
            PreUpdate,
            deliver.after(crate::ui_host::loading_screen::input::CoverInput),
        )
        .add_systems(
            Update,
            snapshot_input_queue
                .in_set(GameLoop::Input)
                .after(crate::runtime::bindings::BindingSet),
        );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(&format!(
            r#"SetBinding("F7", "MOVEFORWARD")
               hooksecurefunc("MoveForwardStart", function()
                   local t = debugprofilestop()
                   while debugprofilestop() - t < {HOLD_MS} do end
               end)"#
        ))
    })
    .expect("a VM")
    .expect("the chunk runs");
    rig.run(1);
    let before = cam_pitch(&mut rig);
    rig.app.world_mut().resource_mut::<Burst>().0 = true;
    rig.run(1);
    let pitches: Vec<(u32, f32)> = rig
        .app
        .world()
        .resource::<InputQueue>()
        .0
        .iter()
        .filter_map(|(t, e)| match e {
            MoveEvent::Pitch(p) => Some((*t, *p)),
            _ => None,
        })
        .collect();
    assert_eq!(
        pitches.len(),
        2,
        "one pitch set per move: {:?}",
        rig.app.world().resource::<InputQueue>().0
    );
    let [(t1, p1), (t2, p2)] = pitches[..] else {
        unreachable!()
    };
    let step = p2 - p1;
    assert!(step < -0.001, "each move turns the aim: {pitches:?}");
    assert!(
        (p1 - (OFFSET + before + step)).abs() < 1e-4,
        "the first move's set is its own step from the start: {pitches:?}, start {before}"
    );
    assert!(
        (p2 - (OFFSET + before + 2.0 * step)).abs() < 1e-4,
        "the second move's set adds its own step: {pitches:?}, start {before}"
    );
    assert!(
        (HOLD_MS - 1..10_000).contains(&t2.wrapping_sub(t1)),
        "each move's set at its own clock: {pitches:?}"
    );
}

/// The aim route is the mover's state at each move (`0x756f00` at `0x5fbb23` and again at
/// `0x6025e1`): a move off land takes the camera route, the camera's pitch changing and the mover
/// set to the row's offset past it, and a move on land takes the suppressed route, the camera's
/// pitch held and the mover set by the move's delta.
#[test]
fn mouse_aim_route_follows_the_movers_flags_on_each_move() {
    use crate::game_loop::GameLoop;
    use crate::units::creature_anim::move_flags::{MoveFlags, SWIMMING};
    use bevy::prelude::IntoScheduleConfigs;
    const OFFSET: f32 = 0.5;
    #[derive(Resource, Default)]
    struct NextFlags(Option<MoveFlags>);
    fn flip(mut next: ResMut<NextFlags>, mut player: ResMut<crate::player::Player>) {
        if let Some(flags) = next.0.take() {
            player.set_move_flags(flags);
        }
    }
    let Some(mut rig) = aim_mouse_rig(0x4_0000, OFFSET) else {
        return;
    };
    rig.app.init_resource::<NextFlags>().add_systems(
        Update,
        flip.in_set(GameLoop::Input)
            .before(crate::runtime::bindings::BindingSet),
    );
    // Off land: the camera's pitch turns and the mover follows it past the row's offset.
    let before = cam_pitch(&mut rig);
    rig.app.world_mut().resource_mut::<NextFlags>().0 = Some(SWIMMING);
    rig.app
        .world_mut()
        .write_message(bevy::input::mouse::MouseMotion {
            delta: Vec2::new(0.0, 20.0),
        });
    rig.run(1);
    let cam = cam_pitch(&mut rig);
    let p = rig.app.world().resource::<crate::player::Player>();
    assert!(
        cam < before - 0.001,
        "a move off land turns the camera's pitch: {before} -> {cam}"
    );
    assert!(
        (p.driven.block.pitch - (OFFSET + p.mouse_aim_pitch())).abs() < 1e-4,
        "the camera route sets the offset past the aim: {} vs {}",
        p.driven.block.pitch,
        OFFSET + p.mouse_aim_pitch()
    );
    let prev = p.driven.block.pitch;
    let delta = cam - before;
    // On land: the camera's pitch stays still and the mover moves by the move's delta.
    rig.app.world_mut().resource_mut::<NextFlags>().0 = Some(MoveFlags::empty());
    rig.app
        .world_mut()
        .write_message(bevy::input::mouse::MouseMotion {
            delta: Vec2::new(0.0, 20.0),
        });
    rig.run(1);
    assert!(
        (cam_pitch(&mut rig) - cam).abs() < 1e-5,
        "a move on land holds the camera's pitch: {} vs {cam}",
        cam_pitch(&mut rig)
    );
    let p = rig.app.world().resource::<crate::player::Player>();
    assert!(
        (p.driven.block.pitch - (prev + delta)).abs() < 1e-4,
        "the suppressed route sets the mover by the delta: {} vs {}",
        p.driven.block.pitch,
        prev + delta
    );
}

/// The camera route runs on every syncing move with the row's offset (`0x5fbee8`): a horizontal
/// move sets the mover back to the camera's aim pitch past the offset even when the camera's
/// pitch did not change, and a vertical move sets the offset past the new aim, as one pitch set
/// per move.
#[test]
fn the_camera_route_sets_the_offset_and_resets_a_key_moved_pitch_on_a_horizontal_move() {
    use crate::game_loop::GameLoop;
    use crate::player::move_queue::MoveEvent;
    use bevy::prelude::IntoScheduleConfigs;
    const OFFSET: f32 = 0.25;
    let Some(mut rig) = aim_mouse_rig(0, OFFSET) else {
        return;
    };
    rig.app.init_resource::<InputQueue>().add_systems(
        Update,
        snapshot_input_queue
            .in_set(GameLoop::Input)
            .after(crate::runtime::bindings::BindingSet),
    );
    // The pitch keys moved the mover away from the camera's aim.
    let aim = cam_pitch(&mut rig);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .driven
        .block
        .pitch = 0.5;
    rig.app
        .world_mut()
        .write_message(bevy::input::mouse::MouseMotion {
            delta: Vec2::new(-30.0, 0.0),
        });
    rig.run(1);
    let pitched = |rig: &Rig| -> Vec<f32> {
        rig.app
            .world()
            .resource::<InputQueue>()
            .0
            .iter()
            .filter_map(|(_, e)| match e {
                MoveEvent::Pitch(p) => Some(*p),
                _ => None,
            })
            .collect()
    };
    let sets = pitched(&rig);
    assert_eq!(sets.len(), 1, "one pitch set for the move: {sets:?}");
    assert!(
        (cam_pitch(&mut rig) - aim).abs() < 1e-5,
        "a horizontal move leaves the camera's pitch: {aim} -> {}",
        cam_pitch(&mut rig)
    );
    let p = rig.app.world().resource::<crate::player::Player>();
    assert!(
        (sets[0] - (OFFSET + p.mouse_aim_pitch())).abs() < 1e-4,
        "the horizontal move sets the camera's aim pitch plus the offset: {sets:?}, aim {}",
        p.mouse_aim_pitch()
    );
    assert!(
        (p.driven.block.pitch - (OFFSET + p.mouse_aim_pitch())).abs() < 1e-4,
        "the horizontal move reset the key-moved pitch: {} vs {}",
        p.driven.block.pitch,
        OFFSET + p.mouse_aim_pitch()
    );
    // A vertical move sets the offset past the camera's new aim pitch.
    rig.app
        .world_mut()
        .write_message(bevy::input::mouse::MouseMotion {
            delta: Vec2::new(0.0, 20.0),
        });
    rig.run(1);
    let sets = pitched(&rig);
    assert_eq!(sets.len(), 1, "one pitch set for the move: {sets:?}");
    let p = rig.app.world().resource::<crate::player::Player>();
    assert!(
        p.mouse_aim_pitch() < aim - 0.001,
        "the camera aim pitched: {aim} -> {}",
        p.mouse_aim_pitch()
    );
    assert!(
        (p.driven.block.pitch - (OFFSET + p.mouse_aim_pitch())).abs() < 1e-4,
        "the vertical move sets the offset past the aim: {} vs {}",
        p.driven.block.pitch,
        OFFSET + p.mouse_aim_pitch()
    );
}

/// The rest of `0x5fa790` refuses the mouse's vehicle pitch: a server path without `0x400`
/// (`0x5fa7ee`-`0x5fa805`), a passenger transition (`0x5fa809` -> `0x74ba40`: the charmer's
/// transition at `0x74baba`, the mover's and its charmer's anim wait at `0x74ba7a`/`0x74bac6`)
/// and an active camera following another unit (`0x5fa85d`-`0x5fa873`).
/// A vertical move sets the mover's pitch with the gate open and queues none in each closed state.
#[test]
fn a_gated_mouse_move_sets_no_vehicle_pitch() {
    use crate::game_loop::GameLoop;
    use crate::player::move_queue::MoveEvent;
    use bevy::prelude::IntoScheduleConfigs;
    let Some(mut rig) = aim_mouse_rig(0, 0.25) else {
        return;
    };
    rig.app.init_resource::<InputQueue>().add_systems(
        Update,
        snapshot_input_queue
            .in_set(GameLoop::Input)
            .after(crate::runtime::bindings::BindingSet),
    );
    let sets = |rig: &mut Rig| -> Vec<f32> {
        rig.app
            .world()
            .resource::<InputQueue>()
            .0
            .iter()
            .filter_map(|(_, e)| match e {
                MoveEvent::Pitch(p) => Some(*p),
                _ => None,
            })
            .collect()
    };
    let move_vertical = |rig: &mut Rig| {
        rig.app
            .world_mut()
            .write_message(bevy::input::mouse::MouseMotion {
                delta: Vec2::new(0.0, 20.0),
            });
        rig.run(1);
    };
    move_vertical(&mut rig);
    assert_eq!(sets(&mut rig).len(), 1, "the open gate pitches the mover");
    // A server path on the mover whose flags lack 0x400.
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .driven
        .path = Some(benilla_movement::spline::Path {
        duration_ms: 60_000,
        ..Default::default()
    });
    move_vertical(&mut rig);
    assert!(
        sets(&mut rig).is_empty(),
        "a path without 0x400 refuses the pitch"
    );
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .driven
        .path = None;
    // Our seat entering: the charmer is in a transition.
    let me = entity(&rig, ME);
    rig.app
        .world_mut()
        .get_mut::<crate::units::vehicle::Passenger>(me)
        .expect("seated")
        .state = 1;
    move_vertical(&mut rig);
    assert!(
        sets(&mut rig).is_empty(),
        "a seat transition refuses the pitch"
    );
    rig.app
        .world_mut()
        .get_mut::<crate::units::vehicle::Passenger>(me)
        .expect("seated")
        .state = 3;
    // The charmer waits for the vehicle's transition anim (`flag 0x200`, `0x748073`).
    let demolisher = entity(&rig, DEMOLISHER);
    rig.app
        .world_mut()
        .entity_mut(me)
        .insert(crate::units::vehicle::TransitWait::for_test(demolisher));
    move_vertical(&mut rig);
    assert!(
        sets(&mut rig).is_empty(),
        "a charmer waiting for the anim refuses the pitch"
    );
    rig.app
        .world_mut()
        .entity_mut(me)
        .remove::<crate::units::vehicle::TransitWait>();
    // The mover waits for its own vehicle's transition anim (`0x74ba6d`-`0x74ba7a`).
    rig.app
        .world_mut()
        .entity_mut(demolisher)
        .insert(crate::units::vehicle::TransitWait::for_test(demolisher));
    move_vertical(&mut rig);
    assert!(
        sets(&mut rig).is_empty(),
        "a mover waiting for its vehicle's anim refuses the pitch"
    );
    rig.app
        .world_mut()
        .entity_mut(demolisher)
        .remove::<crate::units::vehicle::TransitWait>();
    // The active camera follows another unit than the mover.
    rig.app
        .world_mut()
        .resource_mut::<crate::player::far_sight::FarSightCamera>()
        .0 = Some(ME);
    move_vertical(&mut rig);
    assert!(
        sets(&mut rig).is_empty(),
        "a camera following another unit refuses the pitch"
    );
}

/// Our creates around a change of map, as the poll hands them on. The port's load runs at the next
/// pass's timers (`0x481100`), so our create in its batch is of the map we leave and ends no wait
/// for a body (`0x403ba7`). The next map's does, though a control update behind it in the poll already drives
/// a vehicle: a teleport's fall is held no longer.
#[test]
fn the_new_map_s_create_ends_the_wait_for_our_body_under_any_mover() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let port = |map_id| SessionEvent::Worldport {
        map_id,
        position: [1629.36, -4373.39, 31.2564],
        orientation: 0.0,
        needs_ack: true,
    };
    let create = || {
        let mut create = super::characterization_tests::self_create(&[OBJECT_TYPE_PLAYER]);
        if let SessionEvent::ObjectCreate { mover, .. } = &mut create {
            *mover = Some(benilla_protocol::MoverState {
                flags: crate::units::creature_anim::move_flags::MoveFlags::empty(),
                pitch: 0.0,
                flags2: 0,
            });
        }
        create
    };
    // Whether the end of the settle hold starts a fall, which it leaves to an awaited create.
    let falls = |rig: &mut Rig| {
        let mut p = rig.app.world_mut().resource_mut::<crate::player::Player>();
        p.driven.block.stop_falling();
        p.end_settle(true, 0.0);
        p.driven.block.flags & benilla_movement::flags::FALLING != 0
    };
    rig.packets(vec![port(1)], 2);
    assert!(!falls(&mut rig), "no body yet");
    rig.packets(vec![create(), port(0)], 2);
    assert!(!falls(&mut rig), "the create was of the map we left");
    rig.packets(
        vec![
            create(),
            vehicle_create(DEMOLISHER, DEMOLISHER_ID, ME),
            charm(DEMOLISHER),
            control(DEMOLISHER),
            farsight(DEMOLISHER),
        ],
        1,
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::player::Player>()
            .foreign_mover,
        Some(DEMOLISHER)
    );
    assert!(falls(&mut rig), "our body is there again");
}

/// A Demolisher we drive, standing on its ground, its server's second word `flags2` and its
/// `Vehicle.dbc` row's flags `row`, with the tap on what it sends.
fn driven_demolisher(
    flags2: u16,
    row: u32,
) -> Option<(
    Rig,
    crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
)> {
    let (mut rig, rx) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER])?;
    input::uncovered(&mut rig);
    let mut create = vehicle_create(DEMOLISHER, DEMOLISHER_ID, ME);
    if let SessionEvent::ObjectCreate { mover, .. } = &mut create {
        *mover = Some(benilla_protocol::MoverState {
            flags: Default::default(),
            pitch: 0.0,
            flags2,
        });
    }
    rig.packets(vec![create], 2);
    let world = rig.app.world_mut();
    let mut catalog = (*world
        .resource::<crate::units::vehicle::VehicleTables>()
        .catalog)
        .clone();
    let rec = catalog.vehicles.get_mut(&DEMOLISHER_ID).expect("the row");
    rec.flags = row;
    world
        .resource_mut::<crate::units::vehicle::VehicleTables>()
        .catalog = std::sync::Arc::new(catalog);
    ride(&mut rig, ME, Some((DEMOLISHER, 0)), 2);
    rig.packets(
        vec![charm(DEMOLISHER), control(DEMOLISHER), farsight(DEMOLISHER)],
        3,
    );
    let mut p = rig.app.world_mut().resource_mut::<crate::player::Player>();
    // No terrain streams, so it is stood on its ground here.
    p.settling = false;
    p.driven.block.flags &= !benilla_movement::flags::FALLING;
    rig.run(2);
    rx.try_iter().count();
    Some((rig, rx))
}

/// The moves sent in `frames` frames, each with its status's direction, turn, jump and vertical
/// bits.
fn drove(
    rig: &mut Rig,
    rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
    frames: usize,
) -> Vec<(MoveKind, u32)> {
    use benilla_movement::flags as mf;
    let bits = mf::FORWARD
        | mf::BACKWARD
        | mf::STRAFE_LEFT
        | mf::STRAFE_RIGHT
        | mf::LEFT
        | mf::RIGHT
        | mf::ASCENDING
        | mf::DESCENDING;
    rig.run(frames);
    rx.try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::Move { kind, flags, .. }
                if !matches!(kind, MoveKind::Heartbeat) =>
            {
                Some((kind, flags.bits() & bits))
            }
            _ => None,
        })
        .collect()
}

/// A key's press or release with the `World` lent.
fn drive_key(rig: &mut Rig, command: &str, down: bool) {
    input::key_event(rig);
    super::live::with_live_world(rig.app.world_mut(), |s| s.execute_binding(command, down))
        .expect("a VM")
        .expect("the body runs");
}

/// Under `NO_STRAFE` (`0x1`) the strafe start changes no flag, its message still sent as the
/// executor sends it whatever the start answers (`0x6efb2a`), and the turn key turns under the
/// look where it would strafe (`0x5fb0df`).
#[test]
fn a_driven_vehicle_under_no_strafe_does_not_strafe_and_turns_under_the_look() {
    use benilla_movement::flags as mf;
    let run = |flags2| {
        let (mut rig, rx) = driven_demolisher(flags2, 0)?;
        drive_key(&mut rig, "STRAFELEFT", true);
        let strafed = drove(&mut rig, &rx, 2);
        drive_key(&mut rig, "STRAFELEFT", false);
        drove(&mut rig, &rx, 2);
        let mut q = rig.app.world_mut().query::<&mut bevy::window::Window>();
        for mut w in q.iter_mut(rig.app.world_mut()) {
            w.focused = true;
        }
        call(&mut rig, "MouselookStart() return 'x'");
        drove(&mut rig, &rx, 2);
        drive_key(&mut rig, "TURNLEFT", true);
        Some((strafed, drove(&mut rig, &rx, 2)))
    };
    let (Some(free), Some(held)) = (run(0), run(0x1)) else {
        return;
    };
    assert_eq!(
        free,
        (
            vec![(MoveKind::StartStrafeLeft, mf::STRAFE_LEFT)],
            vec![(MoveKind::StartStrafeLeft, mf::STRAFE_LEFT)],
        )
    );
    assert_eq!(
        held,
        (
            vec![(MoveKind::StartStrafeLeft, 0)],
            vec![
                (MoveKind::StartStrafeLeft, 0),
                (MoveKind::StartTurnLeft, mf::LEFT),
            ],
        )
    );
}

/// `NO_JUMPING` (`0x2`) refuses the jump (`0x988447`), and nothing is sent.
#[test]
fn a_driven_vehicle_under_no_jumping_does_not_jump() {
    let run = |flags2| {
        let (mut rig, rx) = driven_demolisher(flags2, 0)?;
        drive_key(&mut rig, "JUMP", true);
        Some(drove(&mut rig, &rx, 2))
    };
    let (Some(free), Some(held), Some(strafeless)) = (run(0), run(0x2), run(0x1)) else {
        return;
    };
    assert_eq!(free, [(MoveKind::Jump, 0)]);
    assert_eq!(held, []);
    assert_eq!(strafeless, [(MoveKind::Jump, 0)]);
}

/// A flying vehicle under `NO_STRAFE` neither ascends nor descends (`0x9898e0`).
#[test]
fn a_driven_flyer_under_no_strafe_neither_ascends_nor_descends() {
    use benilla_movement::flags as mf;
    let run = |flags2| {
        let (mut rig, rx) = driven_demolisher(flags2, 0)?;
        rig.packets(
            vec![SessionEvent::MoveMode {
                guid: DEMOLISHER,
                counter: 1,
                mode: benilla_protocol::messages::MoveMode::CanFly,
                apply: true,
            }],
            2,
        );
        drive_key(&mut rig, "JUMP", true);
        rig.run(2);
        drive_key(&mut rig, "JUMP", false);
        rig.run(2);
        rx.try_iter().count();
        let flags = rig
            .app
            .world()
            .resource::<crate::player::Player>()
            .driven
            .block
            .flags;
        assert_ne!(flags & mf::FLYING, 0, "it flies");
        drive_key(&mut rig, "JUMP", true);
        let up = drove(&mut rig, &rx, 2);
        drive_key(&mut rig, "JUMP", false);
        drove(&mut rig, &rx, 2);
        drive_key(&mut rig, "SITORSTAND", true);
        Some((up, drove(&mut rig, &rx, 2)))
    };
    let (Some(free), Some(held)) = (run(0), run(0x1)) else {
        return;
    };
    assert_eq!(
        free,
        (
            vec![(MoveKind::StartAscend, mf::ASCENDING)],
            vec![(MoveKind::StartDescend, mf::DESCENDING)],
        )
    );
    assert_eq!(held, (vec![], vec![]));
}

/// A vehicle row's `0x80` on the ground drives it forward from the moment we take it
/// (`0x729205`), with no key held, over the backward key and beside a strafe (`0x5fae93`). The
/// row's `0x100` is the swimmer's and flyer's (`0x74bbae`).
#[test]
fn an_always_forward_vehicle_drives_with_no_key_held() {
    use benilla_movement::flags as mf;
    let row = |flags| {
        let (rig, _rx) = driven_demolisher(0, flags)?;
        Some(input::started(&rig)[0])
    };
    let (Some(none), Some(ground), Some(air)) = (row(0), row(0x80), row(0x100)) else {
        return;
    };
    assert_eq!((none, ground, air), (0, 1, 0));

    let Some((mut rig, rx)) = driven_demolisher(0, 0x80) else {
        return;
    };
    drive_key(&mut rig, "MOVEBACKWARD", true);
    assert_eq!(drove(&mut rig, &rx, 2), []);
    drive_key(&mut rig, "STRAFELEFT", true);
    assert_eq!(
        drove(&mut rig, &rx, 2),
        [(MoveKind::StartStrafeLeft, mf::FORWARD | mf::STRAFE_LEFT)]
    );
}

/// A flying vehicle reads its row's `0x100`, not its `0x80` (`0x74bbae`).
#[test]
fn a_flying_always_forward_vehicle_reads_its_air_flag() {
    let run = |row| {
        let (mut rig, _rx) = driven_demolisher(0, row)?;
        rig.packets(
            vec![SessionEvent::MoveMode {
                guid: DEMOLISHER,
                counter: 1,
                mode: benilla_protocol::messages::MoveMode::CanFly,
                apply: true,
            }],
            2,
        );
        drive_key(&mut rig, "JUMP", true);
        rig.run(2);
        drive_key(&mut rig, "JUMP", false);
        rig.run(2);
        Some(input::started(&rig)[0])
    };
    let (Some(ground), Some(air)) = (run(0x80), run(0x100)) else {
        return;
    };
    // The ground flag's run stops as it takes off.
    assert_eq!((ground, air), (0, 1));
}

/// A Click to Move walk's end stops our body, but not one its `UNIT_FIELD_FLAGS_2` `0x40` runs
/// forward: the tracking's stop returns early for it (`0x71aef2`-`0x71af03`). Click to Move
/// refuses a driven vehicle (`0x721f50`), so this arm is our own body's.
#[test]
fn a_walk_s_end_does_not_stop_a_body_forced_forward() {
    use crate::player::AutoMove;
    use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    use bevy::ecs::system::RunSystemOnce;
    let run = |flags2| {
        let (mut rig, rx) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER])?;
        input::uncovered(&mut rig);
        rig.run(2);
        call(&mut rig, r#"SetCVar("AutoInteract", "1") return 'x'"#);
        let at = input::pos(&rig) + bevy::prelude::Vec3::new(30.0, 0.0, 0.0);
        let arms = rig
            .app
            .world_mut()
            .run_system_once(move |mut auto: AutoMove| auto.walk_to_ground(at))
            .expect("the system runs");
        assert!(arms, "the walk arms");
        rig.run(5);
        assert_eq!(input::started(&rig)[0], 0, "a walk holds no key's bit");
        rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, flags2)])], 2);
        rx.try_iter().count();
        rig.app
            .world_mut()
            .resource_mut::<crate::player::Approach>()
            .stop();
        Some(drove(&mut rig, &rx, 3))
    };
    let (Some(free), Some(forced)) = (run(0), run(0x40)) else {
        return;
    };
    assert!(free.iter().any(|m| m.0 == MoveKind::Stop), "{free:?}");
    assert!(!forced.iter().any(|m| m.0 == MoveKind::Stop), "{forced:?}");
}

/// Handing back an always-forward vehicle syncs our own body (`0x729205`), which reads no vehicle
/// flag: no run starts on us.
#[test]
fn our_body_taken_back_from_an_always_forward_vehicle_does_not_run_on() {
    let Some((mut rig, rx)) = driven_demolisher(0, 0x80) else {
        return;
    };
    // Any sync runs the vehicle, so this holds however it was taken.
    drive_key(&mut rig, "TURNLEFT", true);
    drive_key(&mut rig, "TURNLEFT", false);
    rig.run(2);
    assert_eq!(input::started(&rig)[0], 1, "it runs");
    ride(&mut rig, ME, None, 2);
    rx.try_iter().count();
    rig.packets(vec![charm(0), control(ME), farsight(0)], 0);
    let sent = drove(&mut rig, &rx, 3);
    assert!(
        !sent.iter().any(|m| m.0 == MoveKind::StartForward),
        "{sent:?}"
    );
    assert_eq!(input::started(&rig)[0], 0);
}

/// The force-move bit on the vehicle we drive syncs it as it does our own body
/// (`0x73c7eb`-`0x73c817`): it starts and stops with no key.
#[test]
fn the_force_move_bit_on_the_vehicle_we_drive_starts_and_stops_it() {
    use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    let flag = |v| SessionEvent::ObjectValues {
        guid: DEMOLISHER,
        fields: ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS_2, v)]),
    };
    let Some((mut rig, rx)) = driven_demolisher(0, 0) else {
        return;
    };
    rig.packets(vec![flag(0x40)], 0);
    let sent = drove(&mut rig, &rx, 2);
    assert_eq!(input::started(&rig)[0], 1, "{sent:?}");
    rig.packets(vec![flag(0)], 0);
    let sent = drove(&mut rig, &rx, 2);
    assert_eq!(input::started(&rig)[0], 0, "{sent:?}");
}

/// With the active mover out of view the sync, the jump and the run toggle return at once
/// (`0x5fbbed`, `0x5fbfa6`, `0x5fab14`): a key starts nothing on our own body.
#[test]
fn a_key_starts_nothing_while_the_active_mover_is_out_of_view() {
    const UNSEEN: u64 = 0xF150_0000_0000_0777;
    let run = |mover| {
        let (mut rig, rx) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER])?;
        input::uncovered(&mut rig);
        rig.run(2);
        rig.app
            .world_mut()
            .resource_mut::<crate::units::vehicle::MoverGlobal>()
            .0 = mover;
        rx.try_iter().count();
        drive_key(&mut rig, "MOVEFORWARD", true);
        drive_key(&mut rig, "JUMP", true);
        drive_key(&mut rig, "TOGGLERUN", true);
        let p = rig.app.world().resource::<crate::player::Player>();
        let queued = p.driven.queue.timed().len();
        Some((input::started(&rig)[0], queued > 0))
    };
    let (Some(ours), Some(unseen)) = (run(ME), run(UNSEEN)) else {
        return;
    };
    assert_eq!(ours, (1, true));
    assert_eq!(unseen, (0, false));
}

/// A Flying Machine row of type `Fly` (`Vehicle.dbc` 74), tracked.
const FLYER_ID: u32 = 74;
const FLYER: u64 = 0xF150_0000_0000_0074;

/// [`vehicle_create`] `east` yards east of our feet, facing `facing`.
fn listed_create(guid: u64, id: u32, east: f32, facing: f32) -> SessionEvent {
    let mut ev = vehicle_create(guid, id, 0);
    if let SessionEvent::ObjectCreate {
        position,
        orientation,
        ..
    } = &mut ev
    {
        position[1] -= east;
        *orientation = facing;
    }
    ev
}

fn values(guid: u64, pairs: &[(u16, u32)]) -> SessionEvent {
    SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(pairs),
    }
}

/// `GetNumBattlefieldVehicles()` and every value of row `i` with its Lua type, on the map we stand
/// on; the coordinates as whether they lie on it.
fn row(rig: &mut Rig, i: usize) -> String {
    call(
        rig,
        &format!(
            "SetMapToCurrentZone()
            local n = select('#', GetBattlefieldVehicleInfo({i}))
            if n == 0 then return GetNumBattlefieldVehicles() .. ' nothing' end
            local x, y, name, possessed, kind, facing, isPlayer, alive = GetBattlefieldVehicleInfo({i})
            local on = x > 0 and x < 1 and y > 0 and y < 1
            return table.concat({{GetNumBattlefieldVehicles(), n, type(x), tostring(on), type(name),
                tostring(possessed), tostring(kind), string.format('%.3f', facing),
                tostring(isPlayer), tostring(alive)}}, ' ')"
        ),
    )
}

fn x_of(rig: &mut Rig, i: usize) -> String {
    call(
        rig,
        &format!("return tostring((GetBattlefieldVehicleInfo({i})))"),
    )
}

/// The eight values (`0x54c4d0`) for a ground and a flying vehicle, and what changes them: our
/// control (`0x714ac0`), the possessed flag and death.
#[test]
fn the_battlefield_vehicle_verbs_answer_for_the_listed_units() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    assert_eq!(row(&mut rig, 1), "0 nothing");
    rig.packets(
        vec![
            listed_create(DEMOLISHER, DEMOLISHER_ID, 10.0, 1.0),
            listed_create(FLYER, FLYER_ID, 20.0, -1.0),
        ],
        2,
    );
    assert_eq!(
        row(&mut rig, 1),
        "2 8 number true string false Drive 1.000 false true"
    );
    // The facing is the world's, in [0, 2π).
    assert_eq!(
        row(&mut rig, 2),
        "2 8 number true string false Fly 5.283 false true"
    );
    assert_ne!(x_of(&mut rig, 1), x_of(&mut rig, 2));
    for i in ["0", "3", "-1"] {
        let got = call(
            &mut rig,
            &format!("return tostring(select('#', GetBattlefieldVehicleInfo({i})))"),
        );
        assert_eq!(got, "0", "index {i}");
    }
    assert_eq!(x_of(&mut rig, 2), x_of(&mut rig, 2));
    rig.packets(
        vec![
            control(DEMOLISHER),
            values(DEMOLISHER, &[(FIELD_UNIT_FLAGS, 0x0100_0000)]),
            values(FLYER, &[(FIELD_UNIT_HEALTH, 0)]),
        ],
        2,
    );
    assert_eq!(
        row(&mut rig, 1),
        "2 8 number true string true Drive 1.000 true true"
    );
    assert_eq!(
        row(&mut rig, 2),
        "2 8 number true string false Fly 5.283 false false"
    );
    rig.packets(
        vec![SessionEvent::ClientControl {
            mover: DEMOLISHER,
            allow_move: false,
        }],
        2,
    );
    assert_eq!(
        row(&mut rig, 1),
        "2 8 number true string true Drive 1.000 false true"
    );
    // Off the displayed map, and on the world sheet, there is no answer.
    for zoom in ["SetMapZoom(1)", "SetMapZoom(0)"] {
        let got = call(
            &mut rig,
            &format!("{zoom} return tostring(select('#', GetBattlefieldVehicleInfo(1)))"),
        );
        assert_eq!(got, "0", "{zoom}");
    }
}

/// The list keeps append order, drops a unit at its disable (`0x73501d`) and appends it again at
/// its next create, holds 40 (`0x54aba0`), and empties at the UI's world leave (`0x528d46`) but not
/// on a `/reload` (`0x54e333`). A row without the flag is never listed.
#[test]
fn the_battlefield_vehicle_list_follows_its_units() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let listed = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::units::vehicle::TrackedVehicles>()
            .guids()
            .to_vec()
    };
    rig.packets(
        vec![
            listed_create(DEMOLISHER, DEMOLISHER_ID, 10.0, 0.0),
            listed_create(FLYER, FLYER_ID, 20.0, 0.0),
            listed_create(0xF150_0000_0000_0312, MAMMOTH_ID, 5.0, 0.0),
        ],
        2,
    );
    assert_eq!(listed(&rig), [DEMOLISHER, FLYER]);
    // A held unit's create runs no post-init.
    rig.packets(vec![listed_create(DEMOLISHER, DEMOLISHER_ID, 10.0, 0.0)], 2);
    assert_eq!(listed(&rig), [DEMOLISHER, FLYER]);
    rig.packets(vec![SessionEvent::ObjectsRemoved(vec![DEMOLISHER])], 2);
    assert_eq!(listed(&rig), [FLYER]);
    rig.packets(
        vec![
            listed_create(DEMOLISHER, DEMOLISHER_ID, 10.0, 0.0),
            SessionEvent::ObjectUpdateEnd,
        ],
        2,
    );
    assert_eq!(listed(&rig), [FLYER, DEMOLISHER]);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    assert_eq!(listed(&rig), [FLYER, DEMOLISHER], "a reload keeps it");
    let more = (0..40u64)
        .map(|i| listed_create(0xF150_0000_0000_1000 + i, DEMOLISHER_ID, 5.0, 0.0))
        .collect();
    rig.packets(more, 2);
    assert_eq!(listed(&rig).len(), 40);
    assert_eq!(
        call(&mut rig, "return tostring(GetNumBattlefieldVehicles())"),
        "40"
    );
    assert!(crate::frames::lifecycle::run_leave_world_sweep(
        rig.app.world_mut()
    ));
    assert_eq!(listed(&rig), [0u64; 0]);
}

/// A possessed charm held at our own create takes the control bit with the far sight naming it
/// (`0x6e813a`).
#[test]
fn a_possession_held_at_our_create_is_ours_to_control() {
    let mut possessed = listed_create(DEMOLISHER, DEMOLISHER_ID, 10.0, 0.0);
    if let SessionEvent::ObjectCreate { fields, .. } = &mut possessed {
        fields.merge(ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS, 0x0100_0000)]));
    }
    let Some(mut rig) = Rig::login_after(
        vec![possessed],
        &[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_CHARM, DEMOLISHER as u32),
            (FIELD_UNIT_CHARM + 1, (DEMOLISHER >> 32) as u32),
            (FIELD_PLAYER_FARSIGHT, DEMOLISHER as u32),
            (FIELD_PLAYER_FARSIGHT + 1, (DEMOLISHER >> 32) as u32),
        ],
    ) else {
        return;
    };
    assert_eq!(
        row(&mut rig, 1),
        "1 8 number true string true Drive 0.000 true true"
    );
}

/// `HasAction` reads a pet word through to the pet bar (`0x5a8160`): on a vehicle's bar only the
/// slots its bar fills are actions, and the stock buttons of the rest hide.
#[test]
fn a_temporary_bar_slot_has_an_action_only_where_the_pet_bar_does() {
    use benilla_protocol::messages::{
        ActionButton, PetActionEntry, PetSpells, ACTION_KIND_ITEM, ACTION_KIND_MACRO,
        ACTION_KIND_SPELL, PET_STATE_VEHICLE,
    };
    const HAS: &str =
        "local t = {} for i = 121, 132 do t[#t + 1] = HasAction(i) and '1' or '-' end \
                       return table.concat(t)";
    let Some(mut rig) = demolisher_rig() else {
        return;
    };
    let bar_of = |words: &[u32]| {
        let mut bar = [PetActionEntry::from(0); 10];
        for (slot, &w) in bar.iter_mut().zip(words) {
            *slot = PetActionEntry::from(w);
        }
        SessionEvent::PetSpells(Box::new(PetSpells {
            pet_guid: DEMOLISHER,
            state: PET_STATE_VEHICLE,
            bar,
            ..Default::default()
        }))
    };
    // Three spells.
    rig.packets(
        vec![
            charm(DEMOLISHER),
            control(DEMOLISHER),
            farsight(DEMOLISHER),
            bar_of(&[0x8100_0085, 0x8800_0085, 0x9100_0085]),
        ],
        3,
    );
    assert_eq!(call(&mut rig, HAS), "111---------");
    assert_eq!(
        call(
            &mut rig,
            "return tostring(BonusActionButton1:IsShown()) .. tostring(BonusActionButton4:IsShown())"
        ),
        "1nil",
        "the stock bar looked again"
    );
    // Attack and a stance are actions; a spell kind with no spell is none, nor is another kind.
    rig.packets(
        vec![bar_of(&[
            0x0700_0002,
            0x0600_0000,
            0x8100_0000,
            0x8100_0085,
            0x0200_0085,
        ])],
        3,
    );
    assert_eq!(call(&mut rig, HAS), "11-1--------");

    // Ordinary words, a macro's while the macro exists, and a pet word off the temporary bar,
    // whose index is the slot less 120, not the word's.
    call(&mut rig, "CreateMacro('m', 1, '/dance', nil) return ''");
    let words = [
        (0, 133, ACTION_KIND_SPELL),
        (1, 6948, ACTION_KIND_ITEM),
        (2, 1, ACTION_KIND_MACRO),
        (3, 2, ACTION_KIND_MACRO),
        (4, 0, crate::frames::action::ACTION_KIND_PET),
    ];
    let mut actions = rig
        .app
        .world_mut()
        .resource_mut::<crate::frames::action::ActionSlots>();
    for (slot, action, kind) in words {
        actions
            .buttons
            .insert(slot, ActionButton { slot, action, kind });
    }
    assert_eq!(
        call(
            &mut rig,
            "local t = {} for i = 1, 6 do t[#t + 1] = HasAction(i) and '1' or '-' end \
             return table.concat(t)"
        ),
        "111---"
    );

    // No pet: the words stay, and none is an action.
    rig.packets(vec![pet_bar(0)], 3);
    assert_eq!(call(&mut rig, HAS), "------------");
}
