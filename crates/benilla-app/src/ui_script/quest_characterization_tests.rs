//! Characterization of the quest verbs and lines (#1392 batch 6): when the quest log's verbs, the
//! escort confirm and the completed-quest query reach the wire relative to their call, and where
//! the accept's, the turn-in's and the item push's lines stand against the sends around them,
//! through whole frames with the stock UI. The packets are read off the command tap.

use benilla_protocol::field::{FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_QUEST_LOG_1_1};
use benilla_protocol::messages::{
    quest_flags, ItemPushResult, ObjectType, QuestComplete, QuestConfirmAccept, QuestTemplate,
};
use benilla_protocol::{ObjectFields, SessionEvent};

use super::characterization_tests::{self_values, Rig, ME, OBJECT_TYPE_PLAYER};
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
        own_assignments: 0,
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

/// `AbandonQuest` (`0x5e4060` -> `0x5e0cc0`) sends the marked quest's slot inside its call
/// (`0x5e0d19` -> `0x6d4f80`) and keeps the mark, which only `SetAbandonQuest` (`0x5df0d5`) and the
/// log's init (`0x5e71b8`) write: a second call sends again while the row stands.
#[test]
fn abandon_quest_sends_in_the_call_and_keeps_its_mark() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![answer(template(0)), accept()], 3);
    let rx = tap(&mut rig);
    call(
        &mut rig,
        "SelectQuestLogEntry(2) SetAbandonQuest() AbandonQuest()",
    );
    assert_eq!(sent(&rx, VERB_SENDS), ["QuestlogRemove { slot: 0 }"]);
    call(&mut rig, "AbandonQuest()");
    assert_eq!(sent(&rx, VERB_SENDS), ["QuestlogRemove { slot: 0 }"]);
    rig.run(1);
    assert!(
        sent(&rx, VERB_SENDS).is_empty(),
        "nothing waits for a frame"
    );
}

/// `AbandonQuest` and `QuestLogPushQuest` look our player up inside the call, with the log's rows
/// and the abandon mark already standing: the active guid through the player mask (`0x5e0cc9`,
/// `0x5e0cdc`; `0x5e4f43`), and send nothing when the lookup comes back empty (`0x5e0ce6`,
/// `0x5e4f72`). With the player back the same calls send.
#[test]
fn the_abandon_and_the_push_need_our_player_object() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![party_we_lead(), answer(template(0)), accept()], 3);
    let rx = tap(&mut rig);
    call(&mut rig, "SelectQuestLogEntry(2) SetAbandonQuest()");
    const VERBS: &str = "AbandonQuest() QuestLogPushQuest(2)";
    // No active guid.
    let guid = rig
        .app
        .world_mut()
        .resource_mut::<crate::net::SelfGuid>()
        .0
        .take();
    assert_eq!(guid, Some(ME));
    call(&mut rig, VERBS);
    assert!(sent(&rx, VERB_SENDS).is_empty(), "no active guid");
    rig.app.world_mut().resource_mut::<crate::net::SelfGuid>().0 = guid;
    // The active guid names no held object.
    let entity = rig
        .app
        .world_mut()
        .resource_mut::<crate::net::GuidIndex>()
        .0
        .remove(&ME)
        .expect("our player is held");
    call(&mut rig, VERBS);
    assert!(sent(&rx, VERB_SENDS).is_empty(), "no object for the guid");
    rig.app
        .world_mut()
        .resource_mut::<crate::net::GuidIndex>()
        .0
        .insert(ME, entity);
    // The rows and the mark stood all along: the same calls send with the player held.
    call(&mut rig, VERBS);
    assert_eq!(
        sent(&rx, VERB_SENDS),
        [
            "QuestlogRemove { slot: 0 }".to_string(),
            format!("PushQuestToParty {{ quest: {QUEST} }}"),
        ]
    );
}

/// `QuestLogPushQuest` (`0x5e4ed0`) and `QueryQuestsCompleted` (`0x5b1bb0`) send inside their
/// call, in call order (`0x5e4f97` -> `0x6d4f00`, `0x5b1be7`).
#[test]
fn the_push_and_the_completed_query_send_in_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![party_we_lead(), answer(template(0)), accept()], 3);
    let rx = tap(&mut rig);
    call(&mut rig, "QuestLogPushQuest(2) QueryQuestsCompleted()");
    assert_eq!(
        sent(&rx, VERB_SENDS),
        [
            format!("PushQuestToParty {{ quest: {QUEST} }}"),
            "QueryQuestsCompleted".to_string(),
        ]
    );
    rig.run(1);
    assert!(
        sent(&rx, VERB_SENDS).is_empty(),
        "nothing waits for a frame"
    );
}

/// `ConfirmAcceptQuest` (`0x58c910`) sends the held confirm's quest inside its call (`0x58c940`,
/// `0x58c955`), whatever it is: 0 before any confirm, as only the confirm's handler writes it
/// (`0x58bc5d`).
#[test]
fn confirm_accept_quest_sends_the_held_quest_in_the_call() {
    let Some(mut rig) = Rig::login(&[]) else {
        return;
    };
    let rx = tap(&mut rig);
    call(&mut rig, "ConfirmAcceptQuest()");
    assert_eq!(sent(&rx, VERB_SENDS), ["QuestConfirmAccept { quest: 0 }"]);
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
    assert_eq!(
        sent(&rx, VERB_SENDS),
        [format!("QuestConfirmAccept {{ quest: {QUEST} }}")]
    );
    rig.run(1);
    assert!(
        sent(&rx, VERB_SENDS).is_empty(),
        "nothing waits for a frame"
    );
}

/// The accept's line (`0x6df440`) fires ahead of `QUEST_ACCEPTED` (`0x6df49c`), both with the
/// quest's row already in the log.
#[test]
fn the_accept_line_fires_ahead_of_quest_accepted() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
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

/// The turn-in's lines (`0x6d0e10`) fire in their order, each inside the handler as it reaches it:
/// a listener's own send at the first line (`0x6d0e72`) goes out ahead of the reward item's record
/// ask, which the handler makes when that reward's line comes up (`0x6d103b`).
#[test]
fn a_turn_in_line_listener_sends_ahead_of_the_reward_items_query() {
    const REWARD: u32 = 6000;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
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
            "PlayedTime { show: true }".to_string(),
            format!("ItemQuery {{ entry: {REWARD}, guid: 0 }}"),
        ]
    );
}

/// The turn-in reads the chosen reward's latch only when its line comes up (`0x6d1061`), after the
/// title, XP and fixed-reward lines and their listeners, and zeroes it after that line
/// (`0x6d10bc`): a listener of an earlier line that picks a reward (`GetQuestReward`, the latch's
/// write at `0x58d005`) has its item printed by this turn-in and the latch cleared.
#[test]
fn a_reward_picked_at_an_earlier_turn_in_line_prints_and_clears_the_latch() {
    const NPC: u64 = 0xF130_0000_0100_0001;
    const CHOICE: u32 = 6002;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let choice = |item_id| benilla_protocol::messages::QuestRewardItem {
        item_id,
        count: 1,
        display_id: 0,
    };
    rig.packets(
        vec![
            answer(template(0)),
            accept(),
            SessionEvent::ItemTemplate {
                entry: CHOICE,
                info: Some(Box::new(crate::items::test_template("Charz Prize"))),
            },
            SessionEvent::QuestOffer(benilla_protocol::messages::QuestOfferReward {
                npc: NPC,
                quest_id: QUEST,
                title: "Charz".into(),
                offer_text: "Thanks.".into(),
                choices: vec![choice(6001), choice(CHOICE)],
                ..Default::default()
            }),
        ],
        3,
    );
    let latch = |rig: &Rig| {
        rig.app
            .world()
            .non_send_resource::<crate::ui_quest::QuestGiver>()
            .chosen_reward
    };
    assert_eq!(latch(&rig), 0);
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run(
            "local f = CreateFrame('Frame') f:RegisterEvent('CHAT_MSG_SYSTEM')
             f:SetScript('OnEvent', function(_, _, line)
                 if tostring(line):find('Experience gained', 1, true) then GetQuestReward(2) end
             end)",
        )
        .unwrap();
    let rx = tap(&mut rig);
    let seen = rig.packets(
        vec![SessionEvent::QuestComplete(QuestComplete {
            quest_id: QUEST,
            xp: 100,
            ..Default::default()
        })],
        2,
    );
    assert_eq!(
        sent(&rx, &["QuestgiverChooseReward"]),
        [format!(
            "QuestgiverChooseReward {{ npc: {NPC}, quest: {QUEST}, choice: 1 }}"
        )],
        "the listener's pick went out"
    );
    let lines: Vec<&str> = seen
        .iter()
        .filter(|s| s.event == "CHAT_MSG_SYSTEM")
        .map(|s| s.args.as_str())
        .collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].starts_with("Charz completed."), "{lines:?}");
    assert!(lines[1].starts_with("Experience gained: 100."), "{lines:?}");
    assert!(
        lines[2].starts_with("Received item: ") && lines[2].contains("[Charz Prize]"),
        "{lines:?}"
    );
    assert_eq!(latch(&rig), 0, "zeroed after its line");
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

/// An item push that finishes an auto-complete quest (`0x6d7c30`) shows its progress line
/// (`0x6d7cfb`) and fires `QUEST_WATCH_UPDATE` (`0x6d7d13`) before it tests the completion
/// (`0x6d7d35`) and sends it toward ourselves (`0x6d7d59`): a listener's own send at the line goes
/// out ahead of it.
#[test]
fn an_item_push_auto_completes_after_its_lines_listener() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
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
            "PlayedTime { show: true }".to_string(),
            format!("QuestgiverComplete {{ npc: {ME}, quest: {QUEST} }}"),
        ]
    );
}

/// `SetTracking` on the low-level quest row (`0x57f380`) reaches the markers' tracking state
/// inside its call: the tracking load re-picks every visible object's marker when the low-level
/// quest type comes or goes (`0x57e0d4`, `0x57e0e0`).
#[test]
fn set_tracking_reaches_the_markers_in_the_call() {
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
    assert!(tracking(&rig));
    rig.run(1);
    assert!(tracking(&rig));
    call(&mut rig, "SetTracking()");
    assert!(!tracking(&rig));
}
