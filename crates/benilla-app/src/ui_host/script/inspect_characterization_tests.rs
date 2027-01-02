//! Characterization of inspect (#1284): the verbs act and read at the call, the honor and team
//! replies and the team cache's inspect callback raise from their handlers, and another player's
//! visible items fire `UNIT_INVENTORY_CHANGED` from the values update.

use benilla_protocol::field::{
    FIELD_PLAYER_VISIBLE_ITEM_1_ENTRYID, FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH,
};
use benilla_protocol::messages::{InspectItem, ObjectType, TalentsInfo};
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use benilla_ui::script::LiveState;

use super::characterization_tests::{pin, Rig, OBJECT_TYPE_PLAYER};
use benilla_session::net::ClientCommand;

/// The inspected player.
const OTHER: u64 = 0x21;
/// The item on their head.
const HELM: u32 = 9101;

/// A player in view wearing `HELM`.
fn other() -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid: OTHER,
        kind: EntityKind::Player,
        display_id: None,
        position: [-8950.0, -132.0, 83.5],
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
            (FIELD_PLAYER_VISIBLE_ITEM_1_ENTRYID, HELM),
        ])
        .into_created(ObjectType::Player),
    }
}

/// `HELM`'s record, cached.
fn helm_template() -> SessionEvent {
    SessionEvent::ItemTemplate {
        entry: HELM,
        info: Some(Box::new(crate::items::test_template("Charz Helm"))),
    }
}

/// The commands sent from here on.
fn tap(rig: &mut Rig) -> crossbeam_channel::Receiver<ClientCommand> {
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
    rx
}

/// Evaluate `chunk` with the `World` lent, as a script call between frames.
fn eval(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk))
        .expect("a VM")
        .expect("the chunk runs")
}

/// `OTHER` in view, targeted, and set as the inspect target.
fn inspecting() -> Option<Rig> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    rig.packets(vec![other(), helm_template()], 2);
    rig.app
        .world_mut()
        .resource_mut::<crate::target::Selection>()
        .guid = Some(OTHER);
    rig.run(2);
    crate::frames::lua_api::live::with_world_view(rig.app.world_mut(), |l| l.notify_inspect(OTHER));
    Some(rig)
}

/// The unit-keyed verbs answer for a token naming the inspect target (`0x5e7a00`), read at the
/// call: the id off the unit's visible item, the link off it until `SMSG_INSPECT_TALENT` tags the
/// item table with the player (`0x6ce120`), then off the table, its roll and seed included
/// (`0x6de360`). Another target answers nothing.
#[test]
fn an_inspected_slot_reads_the_unit_and_the_tagged_item_table() {
    let Some(mut rig) = inspecting() else {
        return;
    };
    let link = "return tostring(GetInventoryItemLink('target', 1))";
    assert_eq!(
        eval(&mut rig, "return tostring(GetInventoryItemID('target', 1))"),
        HELM.to_string()
    );
    assert!(
        eval(&mut rig, link).contains(&format!("item:{HELM}:0:0:0:0:0:0:0")),
        "the visible item's link before the table"
    );
    rig.packets(
        vec![
            SessionEvent::InspectTalents {
                guid: OTHER,
                talents: TalentsInfo::Player {
                    unspent: 0,
                    active_group: 0,
                    groups: Vec::new(),
                },
            },
            SessionEvent::InspectItems {
                guid: OTHER,
                items: vec![InspectItem {
                    slot: 0,
                    entry: HELM,
                    counts_gems: false,
                    enchants: [0; 12],
                    random_property: -39,
                    creator: 0,
                    seed: 200,
                }],
            },
        ],
        2,
    );
    let tagged = eval(&mut rig, link);
    assert!(
        tagged.contains(&format!("item:{HELM}:0:0:0:0:0:-39:200")),
        "the table's roll and seed: {tagged}"
    );
    crate::frames::lua_api::live::with_world_view(rig.app.world_mut(), |l| l.notify_inspect(0x99));
    assert_eq!(
        eval(&mut rig, link),
        "nil",
        "the target is another player now"
    );
}

/// `RequestInspectHonorData` (`0x5e9140`) sends inside its call with a target and nothing
/// latched or pending, then latches the ask; the reply latches the cells (`0x5e7ada`) and fires
/// `INSPECT_HONOR_UPDATE`; with no target it sends nothing.
#[test]
fn the_inspect_honor_ask_sends_inside_its_call_once() {
    let Some(mut rig) = inspecting() else {
        return;
    };
    let rx = tap(&mut rig);
    let asks = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
        rx.try_iter()
            .filter(
                |c| matches!(c, ClientCommand::InspectHonorStats { target } if *target == OTHER),
            )
            .count()
    };
    eval(
        &mut rig,
        "RequestInspectHonorData() RequestInspectHonorData() return ''",
    );
    assert_eq!(asks(&rx), 1, "the second sees the ask pending");
    let seen = rig.packets(
        vec![SessionEvent::InspectHonorStats(
            benilla_protocol::messages::InspectHonorStats {
                player_guid: OTHER,
                highest_rank: 0,
                today_hk: 4,
                yesterday_hk: 0,
                today_honor: 0,
                yesterday_honor: 0,
                lifetime_hk: 0,
            },
        )],
        2,
    );
    assert_eq!(
        pin(&seen, &["INSPECT_HONOR_UPDATE"], &["inspecthonor"]),
        ["INSPECT_HONOR_UPDATE | inspecthonor=1"]
    );
    eval(&mut rig, "RequestInspectHonorData() return ''");
    assert_eq!(asks(&rx), 0, "a reply is latched");
    eval(
        &mut rig,
        "ClearInspectPlayer() RequestInspectHonorData() return ''",
    );
    assert_eq!(asks(&rx), 0, "no target");
    assert_eq!(
        eval(
            &mut rig,
            "return tostring(select(1, GetInspectHonorData()))"
        ),
        "4",
        "the cells stand with no latch (`0x5e77c0`)"
    );
}

/// `GetInspectArenaTeamData` on a team the cache has not answered asks with the inspect callback
/// (`0x5e7640`), whose answer fires `INSPECT_HONOR_UPDATE` (`0x5e7650`) once per missed call: the
/// call here and the observer's own at each event before the answer.
#[test]
fn an_inspected_team_miss_fires_inspect_honor_update_when_the_record_lands() {
    let Some(mut rig) = inspecting() else {
        return;
    };
    let seen = rig.packets(
        vec![SessionEvent::InspectArenaTeam(
            benilla_protocol::messages::InspectArenaTeam {
                player_guid: OTHER,
                slot: 0,
                team_id: 9,
                rating: 1600,
                games: 0,
                wins: 0,
                played: 0,
                personal_rating: 0,
            },
        )],
        2,
    );
    assert_eq!(
        pin(&seen, &["INSPECT_HONOR_UPDATE"], &[]),
        ["INSPECT_HONOR_UPDATE"]
    );
    assert_eq!(
        eval(&mut rig, "return tostring((GetInspectArenaTeamData(1)))"),
        "nil",
        "the record is asked"
    );
    let seen = rig.packets(
        vec![SessionEvent::ArenaTeamQueryResponse(
            benilla_protocol::messages::ArenaTeamRecord {
                team_id: 9,
                name: "Probes".into(),
                team_type: 2,
                ..Default::default()
            },
        )],
        2,
    );
    let fired = pin(
        &seen,
        &["INSPECT_HONOR_UPDATE", "ARENA_TEAM_UPDATE"],
        &["inspteam"],
    );
    assert_eq!(
        fired.first().map(String::as_str),
        Some("ARENA_TEAM_UPDATE | inspteam=Probes")
    );
    assert!(fired.len() >= 2, "{fired:?}");
    assert!(
        fired[1..]
            .iter()
            .all(|l| l == "INSPECT_HONOR_UPDATE | inspteam=Probes"),
        "{fired:?}"
    );
}

/// Another player's visible item moving reaches its unit's inventory watch: `UNIT_INVENTORY_CHANGED`
/// to every token naming them, in the values update (`0x614190` -> `0x60c260` -> `0x60bf10`), and
/// nothing from `NotifyInspect`.
#[test]
fn another_players_visible_item_fires_unit_inventory_changed_for_its_tokens() {
    let Some(mut rig) = inspecting() else {
        return;
    };
    let seen = rig.packets(
        vec![SessionEvent::ObjectValues {
            guid: OTHER,
            fields: ObjectFields::from_pairs(&[(FIELD_PLAYER_VISIBLE_ITEM_1_ENTRYID, HELM + 1)]),
        }],
        2,
    );
    let fired = pin(&seen, &["UNIT_INVENTORY_CHANGED"], &[]);
    assert!(
        fired.contains(&"UNIT_INVENTORY_CHANGED target".to_string()),
        "{fired:?}"
    );
    assert!(
        !fired.iter().any(|l| l.ends_with("player")),
        "not ours: {fired:?}"
    );
}
