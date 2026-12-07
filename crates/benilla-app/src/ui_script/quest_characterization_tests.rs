//! Characterization of the quest verbs and lines (#1392 batch 6): when the quest log's verbs, the
//! escort confirm and the completed-quest query reach the wire relative to their call, and where
//! the accept's, the turn-in's and the item push's lines stand against the sends around them,
//! through whole frames with the stock UI. The packets are read off the command tap.

use benilla_protocol::field::{FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_QUEST_LOG_1_1};
use benilla_protocol::messages::{
    quest_flags, ItemPushResult, ObjectType, QuestComplete, QuestConfirmAccept, QuestTemplate,
};
use benilla_protocol::{ObjectFields, SessionEvent};

use super::characterization_tests::{self_values, Rig, ME};
use crate::net::ClientCommand;

const QUEST: u32 = 7;
const ITEM: u32 = 5000;
const ITEM_GUID: u64 = 0x4000_0000_0000_0100;

/// The commands sent from here on.
fn tap(rig: &mut Rig) -> crossbeam_channel::Receiver<ClientCommand> {
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app.insert_resource(crate::net::NetCommands(tx));
    rx
}

/// Run `chunk` with the `World` lent, as a click's script call.
fn call(rig: &mut Rig, chunk: &str) {
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

/// What went out since the last read among the `kept` kinds, each as its debug line.
fn sent(rx: &crossbeam_channel::Receiver<ClientCommand>, kept: &[&str]) -> Vec<String> {
    rx.try_iter()
        .map(|c| format!("{c:?}"))
        .filter(|c| kept.iter().any(|k| c.starts_with(k)))
        .collect()
}

/// The quest verbs' own packets.
const VERB_SENDS: &[&str] = &[
    "QuestlogRemove",
    "PushQuestToParty",
    "QuestConfirmAccept",
    "QueryQuestsCompleted",
];

/// A sharable quest's template (flag `0x8`), with `flags` over it.
fn template(flags: u32) -> QuestTemplate {
    QuestTemplate {
        quest_id: QUEST,
        level: 80,
        zone_or_sort: 12,
        title: "Charz".into(),
        flags: 0x8 | flags,
        ..Default::default()
    }
}

fn answer(t: QuestTemplate) -> SessionEvent {
    SessionEvent::QuestTemplate(Box::new(t))
}

/// The quest in our first log slot.
fn accept() -> SessionEvent {
    self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, QUEST)])
}

/// A party we lead with one member.
fn party_we_lead() -> SessionEvent {
    SessionEvent::GroupList {
        group_type: 0,
        own_flags: 0,
        own_roles: 0,
        members: vec![benilla_protocol::messages::GroupMemberEntry {
            name: "Mate".into(),
            guid: 0x42,
            status: 1,
            flags: 0,
            roles: 0,
        }],
        leader: ME,
        loot: None,
        difficulties: None,
        lfg_restricted: false,
        lfg_status: 0,
        lfg_slot: 0,
        battleground: false,
        group_guid: 0,
        counter: 0,
    }
}

/// A frame that asks for the played time, a verb that sends inside its call (`0x5158c1`), when
/// `event` carries `text`: where a listener's own send stands among its handler's.
fn listen(rig: &mut Rig, event: &str, text: &str) {
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run(&format!(
            "local f = CreateFrame('Frame') f:RegisterEvent('{event}')
             f:SetScript('OnEvent', function(_, _, line)
                 if tostring(line):find('{text}', 1, true) then RequestTimePlayed() end
             end)"
        ))
        .unwrap();
}

/// Pin: `AbandonQuest` (`0x5e4060`) sends the marked quest's slot at the frame after its call and
/// clears the mark, so a second call sends nothing.
#[test]
fn abandon_quest_sends_after_the_call_and_clears_its_mark() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.packets(vec![answer(template(0)), accept()], 3);
    let rx = tap(&mut rig);
    call(
        &mut rig,
        "SelectQuestLogEntry(2) SetAbandonQuest() AbandonQuest()",
    );
    assert!(sent(&rx, VERB_SENDS).is_empty(), "nothing inside the call");
    rig.run(1);
    assert_eq!(sent(&rx, VERB_SENDS), ["QuestlogRemove { slot: 0 }"]);
    call(&mut rig, "AbandonQuest()");
    rig.run(1);
    assert!(
        sent(&rx, VERB_SENDS).is_empty(),
        "the mark went with the hit"
    );
}

/// Pin: `QuestLogPushQuest` (`0x5e4ed0`) and `QueryQuestsCompleted` (`0x5b1bb0`) send at the frame
/// after their call.
#[test]
fn the_push_and_the_completed_query_send_after_the_call() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    rig.packets(vec![party_we_lead(), answer(template(0)), accept()], 3);
    let rx = tap(&mut rig);
    call(&mut rig, "QuestLogPushQuest(2) QueryQuestsCompleted()");
    assert!(sent(&rx, VERB_SENDS).is_empty(), "nothing inside the call");
    rig.run(1);
    let mut out = sent(&rx, VERB_SENDS);
    out.sort();
    assert_eq!(
        out,
        [
            format!("PushQuestToParty {{ quest: {QUEST} }}"),
            "QueryQuestsCompleted".to_string(),
        ]
    );
}

/// Pin: `ConfirmAcceptQuest` (`0x58c910`) answers the held escort confirm at the frame after its
/// call, and with none held sends nothing.
#[test]
fn confirm_accept_quest_sends_after_the_call_and_nothing_with_none_held() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let rx = tap(&mut rig);
    call(&mut rig, "ConfirmAcceptQuest()");
    rig.run(1);
    assert!(sent(&rx, VERB_SENDS).is_empty(), "no confirm held");
    rig.packets(
        vec![SessionEvent::QuestConfirmAccept(QuestConfirmAccept {
            quest_id: QUEST,
            title: "Charz".into(),
            sender: 0x99,
        })],
        2,
    );
    sent(&rx, VERB_SENDS);
    call(&mut rig, "ConfirmAcceptQuest()");
    assert!(sent(&rx, VERB_SENDS).is_empty(), "nothing inside the call");
    rig.run(1);
    assert_eq!(
        sent(&rx, VERB_SENDS),
        [format!("QuestConfirmAccept {{ quest: {QUEST} }}")]
    );
}

/// Pin: the accept's line (`0x6df440`) fires ahead of `QUEST_ACCEPTED` (`0x6df49c`), both with the
/// quest's row already in the log.
#[test]
fn the_accept_line_fires_ahead_of_quest_accepted() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let seen = rig.packets(vec![answer(template(0)), accept()], 3);
    let lines: Vec<String> = seen
        .iter()
        .filter(|s| {
            s.event == "QUEST_ACCEPTED"
                || (s.event == "CHAT_MSG_SYSTEM" && s.args.starts_with("Quest accepted"))
        })
        .map(|s| {
            let args: Vec<&str> = s.args.split(' ').take(3).collect();
            format!(
                "{} {} | quests={}",
                s.event,
                args.join(" "),
                s.verbs["quests"]
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            "CHAT_MSG_SYSTEM Quest accepted: Charz | quests=2",
            "QUEST_ACCEPTED 2 | quests=2",
        ]
    );
}

/// Pin: the turn-in's lines (`0x6d0e10`) fire in their order, and a listener's own send at the
/// first line goes out behind the reward item's query, which the handler made before any line
/// fired.
#[test]
fn a_turn_in_line_listener_sends_behind_the_reward_items_query() {
    const REWARD: u32 = 6000;
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let mut t = template(0);
    t.rewards[0] = (REWARD, 1);
    rig.packets(vec![answer(t), accept()], 3);
    listen(&mut rig, "CHAT_MSG_SYSTEM", "Charz completed");
    let rx = tap(&mut rig);
    let seen = rig.packets(
        vec![
            self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, 0)]),
            SessionEvent::QuestComplete(QuestComplete {
                quest_id: QUEST,
                xp: 100,
                money: 10203,
                ..Default::default()
            }),
        ],
        2,
    );
    let lines: Vec<String> = seen
        .iter()
        .filter(|s| s.event == "CHAT_MSG_SYSTEM")
        .map(|s| {
            s.args
                .split(" nil")
                .next()
                .unwrap_or_default()
                .trim()
                .to_string()
        })
        .map(|l| l.split("  ").next().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        (lines.len(), lines[0].starts_with("Charz completed.")),
        (3, true),
        "{lines:?}"
    );
    assert!(lines[1].starts_with("Experience gained: 100."), "{lines:?}");
    assert!(
        lines[2].starts_with("Received 1 Gold, 2 Silver, 3 Copper."),
        "{lines:?}"
    );
    assert_eq!(
        sent(&rx, &["ItemQuery", "PlayedTime"]),
        [
            format!("ItemQuery {{ entry: {REWARD}, guid: 0 }}"),
            "PlayedTime { show: true }".to_string(),
        ]
    );
}

/// The collected item in the backpack's first slot, its record cached, and its push to us.
fn collect_the_item() -> Vec<SessionEvent> {
    vec![
        SessionEvent::ItemTemplate {
            entry: ITEM,
            info: Some(Box::new(crate::items::test_template("Charz Relic"))),
        },
        SessionEvent::ItemCreate {
            guid: ITEM_GUID,
            container: false,
            fields: ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_ENTRY, ITEM),
                (benilla_protocol::field::FIELD_ITEM_STACK_COUNT, 1),
            ])
            .into_created(ObjectType::Item),
        },
        self_values(&[
            (FIELD_PLAYER_INV_SLOT_HEAD + 46, ITEM_GUID as u32),
            (FIELD_PLAYER_INV_SLOT_HEAD + 47, (ITEM_GUID >> 32) as u32),
        ]),
        SessionEvent::ItemPushResult(ItemPushResult {
            player_guid: ME,
            from_npc: false,
            created: false,
            show_in_chat: true,
            bag_slot: 0xFF,
            item_slot: 23,
            item_entry: ITEM,
            suffix_factor: 0,
            random_property_id: 0,
            count: 1,
            total_count: 1,
        }),
    ]
}

/// Pin: an item push that finishes an auto-complete quest (`0x6d7c30`) sends the completion
/// toward ourselves ahead of its progress line, so a listener's own send at the line goes out
/// behind it.
#[test]
fn an_item_push_auto_completes_ahead_of_its_lines_listener() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let mut t = template(quest_flags::AUTO_COMPLETE);
    t.required_items[0] = (ITEM, 1);
    rig.packets(vec![answer(t), accept()], 3);
    let mut item = collect_the_item();
    let push = item.pop().expect("the push");
    rig.packets(item, 2);
    listen(&mut rig, "UI_INFO_MESSAGE", "Charz Relic");
    let rx = tap(&mut rig);
    let seen = rig.packets(vec![push], 2);
    let lines: Vec<&str> = seen
        .iter()
        .filter(|s| s.event == "UI_INFO_MESSAGE" || s.event == "QUEST_WATCH_UPDATE")
        .map(|s| s.event.as_str())
        .collect();
    assert_eq!(lines, ["UI_INFO_MESSAGE", "QUEST_WATCH_UPDATE"]);
    assert_eq!(
        sent(&rx, &["QuestgiverComplete", "PlayedTime"]),
        [
            format!("QuestgiverComplete {{ npc: {ME}, quest: {QUEST} }}"),
            "PlayedTime { show: true }".to_string(),
        ]
    );
}

/// Pin: `SetTracking` on the low-level quest row (`0x57f380`) reaches the markers' tracking state
/// at the frame after its call.
#[test]
fn set_tracking_reaches_the_markers_after_the_call() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let tracking = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::ui_quest::TrivialQuestTracking>()
            .0
    };
    assert!(!tracking(&rig));
    call(
        &mut rig,
        "for i = 1, GetNumTrackingTypes() do
             local _, texture = GetTrackingInfo(i)
             if texture and texture:find('TrivialQuests', 1, true) then SetTracking(i) end
         end",
    );
    assert!(!tracking(&rig), "nothing inside the call");
    rig.run(1);
    assert!(tracking(&rig));
    call(&mut rig, "SetTracking()");
    assert!(tracking(&rig), "nothing inside the call");
    rig.run(1);
    assert!(!tracking(&rig));
}
