//! Characterization of vehicles (#1287): the seat events, the mover's slider events and the vehicle
//! data events, each with the vehicle verbs' answers at it, through whole frames with the stock UI.
//! The vehicles are the install's own rows: the Wintergrasp Demolisher (106: a mechanical control
//! seat with the vehicle UI, two passenger seats) and the Traveler's Tundra Mammoth (312: a player
//! vehicle with two passenger seats).

use benilla_protocol::field::{
    FIELD_PLAYER_FARSIGHT, FIELD_UNIT_CHARM, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_FACTIONTEMPLATE,
    FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH,
};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use bevy::prelude::*;

use super::characterization_tests::{pin, self_values, Rig, Seen, ME, OBJECT_TYPE_PLAYER};

/// A Wintergrasp Demolisher (`Vehicle.dbc` 106).
const DEMOLISHER: u64 = 0xF150_0000_0000_0106;
const DEMOLISHER_ID: u32 = 106;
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
fn vehicle_create(guid: u64, id: u32, charmer: u64) -> SessionEvent {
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

/// A party of us and `P1`.
fn party() -> SessionEvent {
    SessionEvent::GroupList {
        group_type: 0,
        own_flags: 0,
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
        .resource::<crate::net::GuidIndex>()
        .0
        .get(&guid)
        .expect("held")
}

/// `guid`'s movement transport becomes seat `seat` of `vehicle`, or nothing, as a transport change
/// with no server move lands; then `frames` frames.
fn ride(rig: &mut Rig, guid: u64, on: Option<(u64, i8)>, frames: usize) -> Vec<Seen> {
    let e = entity(rig, guid);
    rig.take();
    match on {
        Some((vehicle, seat)) => {
            rig.app
                .world_mut()
                .entity_mut(e)
                .insert(crate::transport::TransportRider {
                    transport_guid: vehicle,
                    local_pos: [0.0; 3],
                    local_orientation: 0.0,
                    seat,
                });
        }
        None => {
            rig.app
                .world_mut()
                .entity_mut(e)
                .remove::<crate::transport::TransportRider>();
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
            at("VEHICLE_PASSENGERS_CHANGED", out),
        ]
    );
}

/// Our own seat's change to cleared syncs the mover inside the state setter (`0x7489c0`, our unit at
/// `0x748fd1`, states 0 and 3 at `0x748ff4`), ahead of the transition's events its caller raises
/// (`0x749650`): a held key's stopped move starts there, its loot close ahead of the seat-to-none
/// step's `UNIT_EXITING_VEHICLE` and `UNIT_EXITED_VEHICLE`.
#[test]
fn our_seat_cleared_syncs_the_mover_ahead_of_its_signals() {
    use super::input_characterization_tests as input;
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
/// (`0x5fb660` -> `0x74c7f0`), the controlled vehicle's dismiss with our pose, sent before the call
/// returns; the feed this replaced sent it a frame later.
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
    let exit = call(&mut rig, "VehicleExit() return 'x'");
    let sent: Vec<String> = rx
        .try_iter()
        .filter_map(|c| match c {
            crate::net::ClientCommand::Vehicle(v) => Some(format!("{v:?}")),
            _ => None,
        })
        .collect();
    assert_eq!(
        sections(&[("power", vec![power]), ("exit", vec![exit]), ("sent", sent)]),
        [
            "-- power",
            "0.50",
            "-- exit",
            "x",
            "-- sent",
            "Controlled { mover: 17388398161277485318, flags: MoveFlags(0x00000000), flags2: 0, pos: \
             [-8949.95, -132.493, 83.5312], pitch: 0.0, orientation: 0.0, seat: None }",
        ]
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

/// A seat change whose motion runs out posts its events from the passengers' walk (`0x74b130` at
/// `0x4fa7ae`, `0x74b0b0` -> `0x74af70`), in the world update, after the frame's `OnUpdate` pass
/// (`0x4a8720` paints the UI's layer update ahead of the world's).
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
        .get::<crate::vehicle::Passenger>(e)
        .expect("seated");
    // Off the transport, as the exit's packet leaves it, so the passengers' track keeps the motion.
    rig.app
        .world_mut()
        .entity_mut(e)
        .remove::<crate::transport::TransportRider>();
    rig.app.world_mut().entity_mut(e).insert((
        crate::vehicle::Passenger { state: 5, ..seat },
        crate::vehicle::Transit {
            start_s: 0.0,
            end_s: Some(0.0),
            from: None,
            gravity: 0.0,
            arc_scale: 0.0,
        },
    ));
    rig.take();
    rig.run(1);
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
            "UNIT_EXITED_VEHICLE player VehicleDismount",
            "VEHICLE_PASSENGERS_CHANGED"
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
    use super::input_characterization_tests as input;
    use crate::creature_anim::move_flags::ROOT;
    use crate::net::ClientCommand;
    use benilla_protocol::messages::MoveMode;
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
    use super::input_characterization_tests as input;
    use crate::net::ClientCommand;
    use benilla_protocol::messages::MoveMode;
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
            SessionEvent::MoveMode {
                guid: ME,
                counter: 4,
                mode: MoveMode::Root,
                apply: true,
            },
            path(false, 9),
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

/// A path on our rooted body while the vehicle is the mover is refused by its own root
/// (`0x6eb6a1`), so the move takes its no-path leg: our body faces as it says and is put at the
/// path's end (`0x73d199`: `0x6ee510` at `0x73d218`, `0x6f11b0` at `0x73d233`), nothing walking it
/// there, and owes no done off the mover (`0x6eaecb`).
#[test]
fn a_path_our_rooted_body_refuses_off_the_mover_puts_it_at_the_end() {
    use super::input_characterization_tests as input;
    use crate::net::ClientCommand;
    use benilla_protocol::messages::MoveMode;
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
        .query_filtered::<(&Transform, Option<&crate::net::Spline>), With<crate::net::SelfPlayer>>(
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
        .insert(crate::vehicle::MoveFlags2(0x20));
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
        let mut catalog = (*world.resource::<crate::vehicle::VehicleTables>().catalog).clone();
        let rec = catalog.vehicles.get_mut(&DEMOLISHER_ID).expect("the row");
        rec.flags = 0x40;
        rec.pitch_min = -1.0;
        rec.pitch_max = 1.0;
        world
            .resource_mut::<crate::vehicle::VehicleTables>()
            .catalog = std::sync::Arc::new(catalog);
        let p = &mut *world.resource_mut::<crate::player::Player>();
        // A headless rig streams no terrain, so the settle hold never releases on its own.
        p.settling = false;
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
        let mut catalog = (*world.resource::<crate::vehicle::VehicleTables>().catalog).clone();
        let rec = catalog.vehicles.get_mut(&DEMOLISHER_ID).expect("the row");
        rec.flags = 0x40;
        rec.pitch_min = -1.0;
        rec.pitch_max = 1.0;
        rec.mouse_look_offset_pitch = 0.0;
        world
            .resource_mut::<crate::vehicle::VehicleTables>()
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
