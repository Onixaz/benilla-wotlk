//! Characterization of the quest verbs and lines (#1392 batch 6): when the quest log's verbs, the
//! escort confirm and the completed-quest query reach the wire relative to their call, and where
//! the accept's, the turn-in's and the item push's lines stand against the sends around them,
//! through whole frames with the stock UI. The packets are read off the command tap.

use benilla_protocol::field::{FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_QUEST_LOG_1_1};
use benilla_protocol::messages::{
    quest_flags, ItemPushResult, ObjectType, QuestComplete, QuestConfirmAccept, QuestDetails,
    QuestGiverList, QuestListEntry, QuestOfferReward, QuestRequestItems, QuestTemplate,
};
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};

use super::characterization_tests::{npc_create, self_values, Rig, ME, OBJECT_TYPE_PLAYER};
use benilla_session::net::ClientCommand;

const QUEST: u32 = 7;
const ITEM: u32 = 5000;
const ITEM_GUID: u64 = 0x4000_0000_0000_0100;

/// The commands sent from here on.
fn tap(rig: &mut Rig) -> crossbeam_channel::Receiver<ClientCommand> {
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app
        .insert_resource(benilla_session::net::NetCommands(tx));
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

/// A selection whose template is not cached shows its point at the answer (`0x5de97b`), and the
/// quest leaving its slot takes it down (`0x6df51c`).
#[test]
fn a_pending_selection_shows_its_point_at_the_answer_until_the_quest_leaves() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let pointed = || QuestTemplate {
        point_x: -8900.0,
        point_y: 600.0,
        ..template(0)
    };
    rig.packets(vec![answer(pointed()), accept()], 3);
    let point = |rig: &Rig| {
        let slots = rig
            .app
            .world()
            .resource::<crate::game_world::poi_marker::PoiMarker>();
        slots.quest_on_map(0).map(|p| (p.name.clone(), p.pos))
    };
    let rx = tap(&mut rig);
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::quest_log::QuestLog>()
        .clear_session();
    call(&mut rig, "SelectQuestLogEntry(2)");
    assert_eq!(point(&rig), None, "nothing to show yet");
    assert_eq!(sent(&rx, &["QuestQuery"]).len(), 1);
    rig.packets(vec![answer(pointed())], 2);
    assert_eq!(
        point(&rig),
        Some(("Charz".to_string(), [-8900.0, 600.0, 0.0]))
    );
    rig.packets(vec![self_values(&[(FIELD_PLAYER_QUEST_LOG_1_1, 0)])], 2);
    assert_eq!(point(&rig), None);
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
        .resource_mut::<benilla_session::net::SelfGuid>()
        .0
        .take();
    assert_eq!(guid, Some(ME));
    call(&mut rig, VERBS);
    assert!(sent(&rx, VERB_SENDS).is_empty(), "no active guid");
    rig.app
        .world_mut()
        .resource_mut::<benilla_session::net::SelfGuid>()
        .0 = guid;
    // The active guid names no held object.
    let entity = rig
        .app
        .world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .remove(&ME)
        .expect("our player is held");
    call(&mut rig, VERBS);
    assert!(sent(&rx, VERB_SENDS).is_empty(), "no object for the guid");
    rig.app
        .world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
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
            npc_create(NPC, 0x2),
            answer(template(0)),
            accept(),
            SessionEvent::ItemTemplate {
                entry: CHOICE,
                info: Some(Box::new(crate::items::test_template("Charz Prize"))),
            },
            SessionEvent::QuestOffer(QuestOfferReward {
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
            .non_send_resource::<crate::windows::quest::QuestGiver>()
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
            .resource::<crate::windows::quest::TrivialQuestTracking>()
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

// ── The setter's lookup: a panel from a giver we do not hold (#1330) ─────────

const NPC: u64 = 0xF130_0000_0100_0001;
/// A giver with no object.
const FAR_NPC: u64 = 0xF130_0000_0100_0002;
/// A player we do not hold, named as a share's giver.
const FAR_SHARER: u64 = 0x99;

/// A details packet from `npc`, its texts named after `tag`.
fn detail(npc: u64, quest_id: u32, tag: &str) -> SessionEvent {
    SessionEvent::QuestDetail(QuestDetails {
        npc,
        quest_id,
        title: format!("{tag} title"),
        details: format!("{tag} text"),
        objectives: format!("{tag} goal"),
        ..Default::default()
    })
}

fn greeting(npc: u64, tag: &str) -> SessionEvent {
    SessionEvent::QuestGreeting(QuestGiverList {
        npc,
        greeting: format!("{tag} hello"),
        quests: vec![QuestListEntry {
            quest_id: 1,
            icon: 2,
            level: 1,
            flags: 0,
            repeatable: false,
            title: format!("{tag} row"),
        }],
        ..Default::default()
    })
}

/// A log of each questgiver event with what the getters answer at it.
fn watch_panels(rig: &mut Rig) {
    call(
        rig,
        "PANELS = {} local f = CreateFrame('Frame')
         for _, e in ipairs({ 'QUEST_GREETING', 'QUEST_DETAIL', 'QUEST_PROGRESS', 'QUEST_COMPLETE' }) do
             f:RegisterEvent(e)
         end
         f:SetScript('OnEvent', function(_, event)
             table.insert(PANELS, strjoin('|', event, GetTitleText(), GetQuestText(),
                 GetObjectiveText(), GetGreetingText(), GetNumAvailableQuests()))
         end)",
    );
}

/// What [`watch_panels`] logged over `events`.
fn panels(rig: &mut Rig, events: Vec<SessionEvent>) -> String {
    call(rig, "wipe(PANELS)");
    rig.packets(events, 2);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>("return table.concat(PANELS, '\\n')")
    })
    .expect("a VM")
    .expect("the chunk runs")
}

fn giver(rig: &Rig) -> Option<u64> {
    rig.app
        .world()
        .non_send_resource::<crate::windows::quest::QuestGiver>()
        .npc
}

/// The setter stores nothing for a giver not held (`0x58c70a`); the handlers run on, so the
/// publisher's title and objectives change and the event fires over the kept panel and text.
#[test]
fn an_unheld_givers_panel_keeps_the_stored_one_under_the_new_title() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![npc_create(NPC, 0x2)], 1);
    watch_panels(&mut rig);
    assert_eq!(
        panels(&mut rig, vec![detail(NPC, QUEST, "Near")]),
        "QUEST_DETAIL|Near title|Near text|Near goal||0"
    );
    let rx = tap(&mut rig);
    assert_eq!(
        panels(&mut rig, vec![detail(FAR_NPC, 8, "Far")]),
        "QUEST_DETAIL|Far title|Near text|Far goal||0"
    );
    assert_eq!(giver(&rig), Some(NPC));
    // Its greeting fires too, its rows joining the stored list.
    assert_eq!(
        panels(&mut rig, vec![greeting(FAR_NPC, "Far")]),
        "QUEST_GREETING|Far title|Near text|Far goal||1"
    );
    assert_eq!(giver(&rig), Some(NPC));
    // An offer picks its event by the stored panel, a detail one (`0x58df94`).
    let offer = SessionEvent::QuestOffer(QuestOfferReward {
        npc: FAR_NPC,
        quest_id: 8,
        title: "Offer title".into(),
        offer_text: "Offer text".into(),
        ..Default::default()
    });
    assert_eq!(
        panels(&mut rig, vec![offer]),
        "QUEST_DETAIL|Offer title|Near text|Far goal||1"
    );
    // The buttons still act on the stored quest and giver.
    call(&mut rig, "AcceptQuest()");
    assert_eq!(
        sent(&rx, &["QuestgiverAccept"]),
        [format!(
            "QuestgiverAccept {{ npc: {NPC}, quest: {QUEST}, start_cheat: 0 }}"
        )]
    );
}

/// Over a greeting, an unheld giver's details keep the greeting stored, so the publisher picks
/// `QUEST_COMPLETE` (`0x58dfc4`).
#[test]
fn unheld_details_over_a_greeting_fire_quest_complete() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![npc_create(NPC, 0x2)], 1);
    watch_panels(&mut rig);
    // With nothing stored yet the panel global is zero, a greeting.
    assert_eq!(
        panels(&mut rig, vec![detail(FAR_NPC, 8, "Early")]),
        "QUEST_COMPLETE|Early title||Early goal||0"
    );
    assert_eq!(giver(&rig), None);
    assert_eq!(
        panels(&mut rig, vec![greeting(NPC, "Near")]),
        "QUEST_GREETING||||Near hello|1"
    );
    let far = panels(&mut rig, vec![detail(FAR_NPC, 8, "Far")]);
    assert_eq!(far, "QUEST_COMPLETE|Far title||Far goal|Near hello|1");
    assert_eq!(giver(&rig), Some(NPC));
}

/// The busy answer needs the giver a share names held as a player (`0x6d0721`-`0x6d076a`).
#[test]
fn only_a_held_sharer_is_answered_busy() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![npc_create(NPC, 0x2)], 1);
    watch_panels(&mut rig);
    panels(&mut rig, vec![detail(NPC, QUEST, "Near")]);
    let rx = tap(&mut rig);
    assert_eq!(
        panels(&mut rig, vec![detail(FAR_SHARER, 8, "Far")]),
        "QUEST_DETAIL|Far title|Near text|Far goal||0"
    );
    assert_eq!(giver(&rig), Some(NPC));
    assert!(sent(&rx, &["QuestPushResult"]).is_empty());
    // Our own guid stands for a held player: the busy answer, and no event.
    assert_eq!(panels(&mut rig, vec![detail(ME, 9, "Own")]), "");
    assert_eq!(sent(&rx, &["QuestPushResult"]).len(), 1);
    assert_eq!(giver(&rig), Some(NPC));
}

/// Each ordinary giver is held and opens: a creature, a GameObject, a quest-starter item and our
/// own player (an auto-accepted or spell-given quest).
#[test]
fn every_held_giver_opens_its_panel() {
    const BOARD: u64 = 0xF110_0000_0300_0021;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let board = SessionEvent::ObjectCreate {
        guid: BOARD,
        kind: EntityKind::GameObject,
        display_id: None,
        position: [-8949.0, -130.0, 83.5],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        fields: ObjectFields::from_pairs(&[(2, 0x21)]).into_created(ObjectType::GameObject),
    };
    let item = SessionEvent::ItemCreate {
        guid: ITEM_GUID,
        container: false,
        fields: ObjectFields::from_pairs(&[(2, 0x3)]).into_created(ObjectType::Item),
    };
    rig.packets(vec![npc_create(NPC, 0x2), board, item], 2);
    watch_panels(&mut rig);
    for (npc, tag) in [
        (ME, "Own"),
        (NPC, "Unit"),
        (BOARD, "Board"),
        (ITEM_GUID, "Item"),
    ] {
        // A player giver onto an open window is a share, answered busy.
        call(&mut rig, "CloseQuest()");
        assert_eq!(
            panels(&mut rig, vec![detail(npc, QUEST, tag)]),
            format!("QUEST_DETAIL|{tag} title|{tag} text|{tag} goal||0")
        );
        assert_eq!(giver(&rig), Some(npc), "{tag}");
    }
}

/// Each panel kind, from a held giver and from one not held: the setter's miss keeps the giver, the
/// interact target and the panel's text (`0x58c5c7` -> `0x58c70a`), and the handler's event fires.
#[test]
fn each_panel_kind_from_an_unheld_giver_keeps_the_giver_text_and_interact_target() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![npc_create(NPC, 0x2)], 1);
    watch_panels(&mut rig);
    let progress = |npc, tag: &str| {
        SessionEvent::QuestProgress(QuestRequestItems {
            npc,
            quest_id: QUEST,
            title: format!("{tag} title"),
            request_text: format!("{tag} ask"),
            ..Default::default()
        })
    };
    let offer = |npc, tag: &str| {
        SessionEvent::QuestOffer(QuestOfferReward {
            npc,
            quest_id: QUEST,
            title: format!("{tag} title"),
            offer_text: format!("{tag} reward"),
            ..Default::default()
        })
    };
    // Details after the other two, whose getters would read its objectives; the greeting last, its
    // rows outliving it.
    let kinds = [
        (
            progress(NPC, "Near"),
            progress(FAR_NPC, "Far"),
            "QUEST_PROGRESS|Near title|Near ask|||0",
            "QUEST_PROGRESS|Far title|Near ask|||0",
        ),
        (
            offer(NPC, "Near"),
            offer(FAR_NPC, "Far"),
            "QUEST_COMPLETE|Near title|Near reward|||0",
            "QUEST_COMPLETE|Far title|Near reward|||0",
        ),
        (
            detail(NPC, QUEST, "Near"),
            detail(FAR_NPC, 8, "Far"),
            "QUEST_DETAIL|Near title|Near text|Near goal||0",
            "QUEST_DETAIL|Far title|Near text|Far goal||0",
        ),
        (
            greeting(NPC, "Near"),
            greeting(FAR_NPC, "Far"),
            "QUEST_GREETING||||Near hello|1",
            "QUEST_GREETING||||Near hello|2",
        ),
    ];
    for (near, far, near_reads, far_reads) in kinds {
        for (packet, reads) in [(near, near_reads), (far, far_reads)] {
            assert_eq!(panels(&mut rig, vec![packet]), reads);
            assert_eq!(giver(&rig), Some(NPC), "{reads}");
            let target = rig
                .app
                .world()
                .resource::<crate::windows::session::InteractTarget>();
            assert_eq!(target.0, Some(NPC), "{reads}");
        }
    }
}
