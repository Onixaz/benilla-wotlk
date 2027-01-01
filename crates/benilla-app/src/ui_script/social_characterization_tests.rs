//! Characterization of the friend list and `/who` (#1284): their events and lines fire from the
//! packet handlers and the name callbacks at 12340's steps, and their verbs read the lists at the
//! call.

use benilla_protocol::messages::{
    contact_flag, friend_result, friend_status, ContactEntry, ContactList, FriendOnline,
    FriendStatusUpdate, WhoEntry, WhoResults,
};
use benilla_protocol::SessionEvent;

use super::characterization_tests::{pin, Rig, OBJECT_TYPE_PLAYER};
use benilla_session::net::ClientCommand;

const GALAS: u64 = 0x21;
const ERDRIN: u64 = 0x22;
const SPAMMER: u64 = 0x23;

fn name_answer(guid: u64, name: &str) -> SessionEvent {
    SessionEvent::PlayerName {
        guid,
        name: name.into(),
        realm: String::new(),
        race: 1,
        class: 1,
        gender: 0,
        declensions: None,
    }
}

fn friend(guid: u64, status: u8) -> ContactEntry {
    ContactEntry {
        guid,
        flags: contact_flag::FRIEND,
        status,
        level: if status != 0 { 80 } else { 0 },
        ..Default::default()
    }
}

fn status(result: u8, guid: u64) -> FriendStatusUpdate {
    FriendStatusUpdate::bare(result, guid)
}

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

const FRIEND_EVENTS: &[&str] = &["FRIENDLIST_UPDATE", "CHAT_MSG_SYSTEM"];
const FRIEND_VERBS: &[&str] = &["friends", "friend1", "friend2"];

/// `SMSG_CONTACT_LIST` (`0x6b7dd0`) with two friends whose names are not cached: the list waits on
/// both names and announces once, from the callback that lands the last (`0x6b3d90`), sorted
/// online first, with both names stored.
#[test]
fn a_contact_list_announces_once_its_last_name_lands() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let seen = rig.packets(
        vec![SessionEvent::ContactList(ContactList {
            mask: contact_flag::FRIEND | contact_flag::IGNORED | contact_flag::MUTED,
            contacts: vec![friend(ERDRIN, 0), friend(GALAS, friend_status::ONLINE)],
        })],
        2,
    );
    assert!(
        pin(&seen, &["FRIENDLIST_UPDATE"], &[]).is_empty(),
        "no event while names are pending: {:?}",
        pin(&seen, &["FRIENDLIST_UPDATE"], &[])
    );
    // The ignore and mute lists carried no names to wait on: each sorted and announced at once.
    assert_eq!(
        pin(&seen, &["IGNORELIST_UPDATE", "MUTELIST_UPDATE"], &[]),
        ["IGNORELIST_UPDATE", "MUTELIST_UPDATE"]
    );
    assert_eq!(
        rig.live_now().verbs["friends"],
        "2,1",
        "the slots are read live"
    );
    let seen = rig.packets(vec![name_answer(ERDRIN, "Erdrin")], 2);
    assert!(
        pin(&seen, &["FRIENDLIST_UPDATE"], &[]).is_empty(),
        "one name still out"
    );
    let seen = rig.packets(vec![name_answer(GALAS, "Galas")], 2);
    assert_eq!(
        pin(&seen, FRIEND_EVENTS, FRIEND_VERBS),
        ["FRIENDLIST_UPDATE | friends=2,1 friend1=Galas/1 friend2=Erdrin/nil"]
    );
}

/// A presence change with the name cached (`0x6b73a0`): the slot written, the list sorted and
/// announced, then the line naming the friend, in one handler's turn.
#[test]
fn a_friend_logging_in_sorts_announces_then_shows_its_line() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            name_answer(GALAS, "Galas"),
            name_answer(ERDRIN, "Erdrin"),
            SessionEvent::ContactList(ContactList {
                mask: contact_flag::FRIEND,
                contacts: vec![friend(GALAS, 0), friend(ERDRIN, 0)],
            }),
        ],
        2,
    );
    assert_eq!(
        rig.live_now().verbs["friend1"],
        "Erdrin/nil",
        "by name, both offline"
    );
    let seen = rig.packets(
        vec![SessionEvent::FriendStatus(FriendStatusUpdate {
            online: Some(FriendOnline {
                status: friend_status::ONLINE,
                area: 12,
                level: 80,
                class: 1,
            }),
            ..status(friend_result::ONLINE, GALAS)
        })],
        2,
    );
    let pinned = pin(&seen, FRIEND_EVENTS, &["friend1"]);
    assert_eq!(pinned.len(), 2, "{pinned:?}");
    assert_eq!(
        pinned[0], "FRIENDLIST_UPDATE | friend1=Galas/1",
        "online first"
    );
    assert!(
        pinned[1].starts_with("CHAT_MSG_SYSTEM") && pinned[1].contains("Galas"),
        "the line after the event: {pinned:?}"
    );
}

/// A removal empties the slot and the sort closes the hole before the event (`0x6b3b90`); a
/// friend whose name query was denied is marked deleted and removed by the client itself, and
/// the server's ack then shows `ERR_FRIEND_DELETED` with no sort and no event.
#[test]
fn a_removal_closes_the_hole_and_a_denied_name_removes_itself() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            name_answer(GALAS, "Galas"),
            SessionEvent::ContactList(ContactList {
                mask: contact_flag::FRIEND,
                contacts: vec![friend(GALAS, 0), friend(ERDRIN, 0)],
            }),
        ],
        2,
    );
    let rx = tap(&mut rig);
    // Erdrin's name is denied: the callback sends the remove (`0x6b6760`).
    let seen = rig.packets(
        vec![SessionEvent::PlayerNameMiss {
            guid: ERDRIN,
            miss: benilla_protocol::messages::NameQueryMiss::Deny,
        }],
        2,
    );
    assert_eq!(
        pin(&seen, &["FRIENDLIST_UPDATE"], &["friends"]),
        ["FRIENDLIST_UPDATE | friends=2,0"],
        "the count down announces"
    );
    assert!(
        rx.try_iter()
            .any(|c| matches!(c, ClientCommand::DelFriend { guid } if guid == ERDRIN)),
        "the client removes the deleted friend itself"
    );
    let seen = rig.packets(
        vec![SessionEvent::FriendStatus(status(
            friend_result::REMOVED,
            ERDRIN,
        ))],
        2,
    );
    assert!(
        pin(&seen, &["FRIENDLIST_UPDATE"], &[]).is_empty(),
        "no sort"
    );
    let lines = pin(&seen, &["CHAT_MSG_SYSTEM"], &[]);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(rig.live_now().verbs["friends"], "1,0");
    // A plain removal: the slot emptied, then the sort, the event and the named line.
    let seen = rig.packets(
        vec![SessionEvent::FriendStatus(status(
            friend_result::REMOVED,
            GALAS,
        ))],
        2,
    );
    let pinned = pin(&seen, FRIEND_EVENTS, &["friends"]);
    assert_eq!(pinned[0], "FRIENDLIST_UPDATE | friends=0,0", "{pinned:?}");
    assert!(pinned[1].contains("Galas"), "{pinned:?}");
}

/// `IGNORE_ADDED` with the name cached (`0x6b7200` inside `0x6b73a0`): the slot seated and the
/// calendar told, the add's own sort and event, then the handler's sort and event and the line.
#[test]
fn an_ignore_added_tells_the_calendar_and_announces_twice() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![name_answer(SPAMMER, "Spammer")], 2);
    let seen = rig.packets(
        vec![SessionEvent::FriendStatus(status(
            friend_result::IGNORE_ADDED,
            SPAMMER,
        ))],
        2,
    );
    let pinned = pin(
        &seen,
        &[
            "CALENDAR_UPDATE_PENDING_INVITES",
            "IGNORELIST_UPDATE",
            "CHAT_MSG_SYSTEM",
        ],
        &["ignores", "ignore1"],
    );
    assert_eq!(pinned.len(), 4, "{pinned:?}");
    assert_eq!(
        pinned[..3],
        [
            "CALENDAR_UPDATE_PENDING_INVITES | ignores=1 ignore1=Spammer",
            "IGNORELIST_UPDATE | ignores=1 ignore1=Spammer",
            "IGNORELIST_UPDATE | ignores=1 ignore1=Spammer",
        ]
    );
    assert!(pinned[3].starts_with("CHAT_MSG_SYSTEM") && pinned[3].contains("Spammer"));
}

fn row(name: &str, level: u32) -> WhoEntry {
    WhoEntry {
        name: name.into(),
        level,
        class: 1,
        race: 1,
        zone: 12,
        ..Default::default()
    }
}

/// `SMSG_WHO` (`0x6b8720`): an answer of four rows goes to the frame, sorted by the chain before
/// `WHO_LIST_UPDATE`; one of three prints each row and the count to chat with no event.
#[test]
fn a_who_answer_goes_to_the_frame_or_to_chat_by_its_count() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let seen = rig.packets(
        vec![SessionEvent::WhoResults(WhoResults {
            displayed: 4,
            total: 9,
            entries: vec![row("Dd", 60), row("Aa", 12), row("Cc", 60), row("Bb", 30)],
        })],
        2,
    );
    // The seeded chain orders by zone (one zone here), then level, then the rest.
    assert_eq!(
        pin(
            &seen,
            &["WHO_LIST_UPDATE", "CHAT_MSG_SYSTEM"],
            &["who", "who1"]
        ),
        ["WHO_LIST_UPDATE | who=4,9 who1=Aa"]
    );
    // The stock `WhoList_Update` opens the Who tab, whose `OnShow` claims the next answers
    // (`FriendsFrame.xml`, `SetWhoToUI(1)`); closed, its `OnHide` gives them back to chat.
    let shown: bool = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<bool>("return WhoFrame:IsVisible() and true or false")
    })
    .expect("a VM")
    .expect("the chunk runs");
    assert!(shown, "the frame answer opens the Who tab");
    call(&mut rig, "HideUIPanel(FriendsFrame)");
    let seen = rig.packets(
        vec![SessionEvent::WhoResults(WhoResults {
            displayed: 2,
            total: 2,
            entries: vec![row("Zz", 70), row("Yy", 10)],
        })],
        2,
    );
    let pinned = pin(&seen, &["WHO_LIST_UPDATE", "CHAT_MSG_SYSTEM"], &["who"]);
    assert_eq!(pinned.len(), 3, "two rows and the count: {pinned:?}");
    assert!(pinned[0].contains("Zz"), "wire order: {pinned:?}");
    assert!(pinned[1].contains("Yy"), "{pinned:?}");
    assert!(pinned.iter().all(|l| l.starts_with("CHAT_MSG_SYSTEM")));
    assert_eq!(rig.live_now().verbs["who1"], "Yy", "sorted after the print");
    // With the frame open, even one row goes to the frame.
    call(&mut rig, "SetWhoToUI(1)");
    let seen = rig.packets(
        vec![SessionEvent::WhoResults(WhoResults {
            displayed: 1,
            total: 1,
            entries: vec![row("Xx", 1)],
        })],
        2,
    );
    assert_eq!(
        pin(&seen, &["WHO_LIST_UPDATE", "CHAT_MSG_SYSTEM"], &["who"]),
        ["WHO_LIST_UPDATE | who=1,1"]
    );
}

/// The verbs act inside their call: `SortWho` re-sorts the live rows before its event, `AddFriend`
/// and `SendWho` send before the call returns, and `SetFriendNotes` stores, announces, then sends.
#[test]
fn the_social_verbs_act_inside_their_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            name_answer(GALAS, "Galas"),
            SessionEvent::ContactList(ContactList {
                mask: contact_flag::FRIEND,
                contacts: vec![friend(GALAS, friend_status::ONLINE)],
            }),
            SessionEvent::WhoResults(WhoResults {
                displayed: 4,
                total: 4,
                entries: vec![row("Aa", 1), row("Bb", 2), row("Cc", 3), row("Dd", 4)],
            }),
        ],
        2,
    );
    let rx = tap(&mut rig);
    rig.take();
    call(&mut rig, "SortWho('level') SortWho('level')");
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, &["WHO_LIST_UPDATE"], &["who1"]),
        ["WHO_LIST_UPDATE | who1=Aa", "WHO_LIST_UPDATE | who1=Dd"],
        "each click's event reads its own sort"
    );
    call(
        &mut rig,
        "AddFriend('Bruk', 'tank') SendWho('n-Galas') SetFriendNotes(1, 'met')",
    );
    let sent: Vec<ClientCommand> = rx.try_iter().collect();
    assert!(
        sent.iter().any(|c| matches!(c, ClientCommand::AddFriend { name, note } if name == "Bruk" && note == "tank")),
        "{sent:?}"
    );
    assert!(
        sent.iter()
            .any(|c| matches!(c, ClientCommand::Who { request } if request.player_name == "Galas")),
        "{sent:?}"
    );
    assert!(
        sent.iter().any(|c| matches!(c, ClientCommand::SetContactNotes { guid, note } if *guid == GALAS && note == "met")),
        "{sent:?}"
    );
}

/// The lists are the game's, not the UI's: a `/reload` keeps them (12340 resets the friend list only
/// at game init, `0x6b8990`), so the reloaded UI reads them on `PLAYER_ENTERING_WORLD` and no list
/// event fires for the reload itself.
#[test]
fn a_reload_reads_the_lists_without_a_list_event() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            name_answer(GALAS, "Galas"),
            name_answer(SPAMMER, "Spammer"),
            SessionEvent::ContactList(ContactList {
                mask: contact_flag::FRIEND | contact_flag::IGNORED,
                contacts: vec![
                    friend(GALAS, friend_status::ONLINE),
                    ContactEntry {
                        guid: SPAMMER,
                        flags: contact_flag::IGNORED,
                        ..Default::default()
                    },
                ],
            }),
        ],
        2,
    );
    rig.take();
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
                "FRIENDLIST_UPDATE",
                "IGNORELIST_UPDATE"
            ],
            &["friends", "friend1", "ignores", "ignore1"]
        ),
        ["PLAYER_ENTERING_WORLD | friends=1,1 friend1=Galas/1 ignores=1 ignore1=Spammer"]
    );
}
