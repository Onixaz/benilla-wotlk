use super::*;
use benilla_protocol::messages::{
    contact_flag, friend_result, friend_status, ContactEntry, ContactList, FriendOnline,
    FriendStatusUpdate,
};

use crate::units::names::NameCache;

/// A world with the friend list and the name cache, no VM: the raises go nowhere.
fn world() -> World {
    let mut world = World::new();
    world.init_resource::<SocialState>();
    world.init_resource::<NameCache>();
    world.init_resource::<crate::units::names::NameWaits>();
    world
}

fn named(world: &mut World, guid: u64, name: &str) {
    world
        .resource_mut::<NameCache>()
        .insert_player(guid, name.into(), None);
}

fn social(world: &World) -> &SocialState {
    world.resource::<SocialState>()
}

fn contact(guid: u64, flags: u32) -> ContactEntry {
    ContactEntry {
        guid,
        flags,
        ..Default::default()
    }
}

fn status(result: u8, guid: u64) -> FriendStatusUpdate {
    FriendStatusUpdate::bare(result, guid)
}

fn guids(s: &SocialState) -> Vec<u64> {
    s.friends[..s.friend_count()]
        .iter()
        .map(|f| f.guid)
        .collect()
}

/// The login packet carries all three lists; a later friends-only refill rewrites the friend slots
/// from the first and leaves the ignores alone. A slot past the new count keeps its guid
/// (`0x6b7dd0` clears only the names).
#[test]
fn a_contact_list_refills_only_the_lists_its_mask_names() {
    let mut w = world();
    for (g, n) in [(7, "Galas"), (8, "Bruk"), (9, "Spammer")] {
        named(&mut w, g, n);
    }
    net::contact_list(
        &mut w,
        ContactList {
            mask: contact_flag::FRIEND | contact_flag::IGNORED | contact_flag::MUTED,
            contacts: vec![
                ContactEntry {
                    note: "healer".into(),
                    status: friend_status::ONLINE | friend_status::AFK,
                    level: 80,
                    ..contact(7, contact_flag::FRIEND)
                },
                contact(8, contact_flag::FRIEND),
                contact(9, contact_flag::IGNORED | contact_flag::MUTED),
            ],
        },
    );
    let s = social(&w);
    assert_eq!(guids(s), [7, 8], "online first");
    assert_eq!(s.friends[0].note, "healer");
    assert_eq!(s.friends[0].name.as_deref(), Some("Galas"));
    assert!(s.is_ignored(9) && s.is_muted(9));

    net::contact_list(
        &mut w,
        ContactList {
            mask: contact_flag::FRIEND,
            contacts: vec![contact(8, contact_flag::FRIEND)],
        },
    );
    let s = social(&w);
    assert_eq!(s.friends[0].guid, 8);
    assert_eq!(s.friends[1].guid, 8, "the old second slot's guid stands");
    assert!(s.is_ignored(9), "the ignores stand");
}

/// A name not cached holds the list's sort and event until its callback lands (`0x6b6760`).
#[test]
fn a_pending_name_holds_the_sort_until_it_lands() {
    let mut w = world();
    named(&mut w, 7, "Zed");
    net::contact_list(
        &mut w,
        ContactList {
            mask: contact_flag::FRIEND,
            contacts: vec![
                contact(7, contact_flag::FRIEND),
                contact(8, contact_flag::FRIEND),
            ],
        },
    );
    assert_eq!(social(&w).pending_friends, 1);
    assert_eq!(guids(social(&w)), [7, 8], "unsorted while pending");
    named(&mut w, 8, "Abe");
    crate::units::names::run_waits_now(&mut w, crate::units::names::NameKey::Player(8));
    let s = social(&w);
    assert_eq!(s.pending_friends, 0);
    assert_eq!(guids(s), [8, 7], "sorted by name once named");
    assert_eq!(s.friends[0].name.as_deref(), Some("Abe"));
}

#[test]
fn add_and_remove_results_maintain_the_list() {
    let mut w = world();
    named(&mut w, 7, "Galas");
    net::friend_status(
        &mut w,
        FriendStatusUpdate {
            note: Some("tank".into()),
            online: Some(FriendOnline {
                status: friend_status::ONLINE,
                area: 12,
                level: 60,
                class: 4,
            }),
            ..status(friend_result::ADDED_ONLINE, 7)
        },
    );
    let s = social(&w);
    assert_eq!(guids(s), [7]);
    assert_eq!(
        (s.friends[0].level, s.friends[0].note.as_str()),
        (60, "tank")
    );
    assert!(s.friends[0].connected);
    assert_eq!(
        s.friends[0].name.as_deref(),
        Some("Galas"),
        "the add names the slot"
    );

    // The same add again finds the slot rather than seating a second.
    net::friend_status(
        &mut w,
        FriendStatusUpdate {
            note: Some(String::new()),
            ..status(friend_result::ADDED_OFFLINE, 7)
        },
    );
    assert_eq!(guids(social(&w)), [7]);
    assert!(!social(&w).friends[0].connected);

    net::friend_status(&mut w, status(friend_result::REMOVED, 7));
    assert!(guids(social(&w)).is_empty());
    assert_eq!(
        social(&w).friends[0].name,
        None,
        "the removal clears the name"
    );
}

/// A logout clears only the connected bit (`0x6b3d10`): the slot keeps the last level and zone.
#[test]
fn presence_results_patch_the_slot() {
    let mut w = world();
    named(&mut w, 7, "Galas");
    net::contact_list(
        &mut w,
        ContactList {
            mask: contact_flag::FRIEND,
            contacts: vec![contact(7, contact_flag::FRIEND)],
        },
    );
    net::friend_status(
        &mut w,
        FriendStatusUpdate {
            online: Some(FriendOnline {
                status: friend_status::ONLINE | friend_status::AFK,
                area: 1519,
                level: 42,
                class: 8,
            }),
            ..status(friend_result::ONLINE, 7)
        },
    );
    net::friend_status(
        &mut w,
        FriendStatusUpdate {
            area: Some(4395),
            ..status(friend_result::AREA_CHANGED, 7)
        },
    );
    net::friend_status(&mut w, status(friend_result::OFFLINE, 7));
    let f = &social(&w).friends[0];
    assert!(!f.connected);
    assert_eq!(
        (f.area, f.level),
        (4395, 42),
        "the last zone and level stay"
    );
}

#[test]
fn ignore_and_mute_results_maintain_their_lists() {
    let mut w = world();
    named(&mut w, 9, "Spammer");
    net::friend_status(&mut w, status(friend_result::IGNORE_ADDED, 9));
    assert!(social(&w).is_ignored(9));
    assert!(!social(&w).is_ignored(0), "guid 0 is never ignored");
    net::friend_status(&mut w, status(friend_result::IGNORE_REMOVED, 9));
    assert!(!social(&w).is_ignored(9));

    net::friend_status(&mut w, status(friend_result::MUTE_ADDED, 9));
    net::friend_status(&mut w, status(friend_result::MUTE_ADDED, 9));
    assert_eq!(
        social(&w).listed_count(ListKind::Mute),
        2,
        "the seat has no duplicate test"
    );
    assert!(!social(&w).is_ignored(9), "a mute is not an ignore");
}

/// At status 2 a player complained about is ignored and muted (`0x6b52e0`, `0x6b5350`).
#[test]
fn the_complaint_leg_counts_at_status_two() {
    let mut s = SocialState::default();
    s.add_complained(5);
    assert!(!s.is_ignored(5));
    s.complaint_status = COMPLAINTS_AUTO_IGNORE;
    assert!(s.is_ignored(5) && s.is_muted(5));
}

/// The ring (`0x6b3750`): newest first, a repeat moved, 32 kept.
#[test]
fn the_complained_ring_keeps_thirty_two() {
    let mut s = SocialState::default();
    for g in 1..=40 {
        s.add_complained(g);
    }
    s.add_complained(30);
    assert_eq!(s.complained.len(), 32);
    assert_eq!(s.complained[0], 30);
    assert!(!s.is_complained(1));
}

/// The status handler (`0x6b73a0`): codes 0 and 4 share the not-found line, 0x12-0x18 are the
/// voice twins, 0x19-0x1b print nothing and anything past them is `ERR_FRIEND_ERROR`.
#[test]
fn every_result_code_maps_to_its_line() {
    let key = |r| net::result_line(r).map(|(k, _)| k);
    assert_eq!(key(friend_result::DB_ERROR), Some("ERR_FRIEND_NOT_FOUND"));
    assert_eq!(key(friend_result::NOT_FOUND), Some("ERR_FRIEND_NOT_FOUND"));
    assert_eq!(
        key(friend_result::ADDED_ONLINE),
        key(friend_result::ADDED_OFFLINE)
    );
    assert_eq!(
        key(friend_result::MUTE_ALREADY),
        Some("ERR_VOICE_IGNORE_ALREADY_S")
    );
    for silent in [
        friend_result::SILENT,
        friend_result::FLAGS_CHANGED,
        friend_result::AREA_CHANGED,
    ] {
        assert_eq!(key(silent), None);
    }
    assert_eq!(key(0x1C), Some("ERR_FRIEND_ERROR"));
    assert_eq!(key(0x77), Some("ERR_FRIEND_ERROR"));
}

#[test]
fn the_key_suffix_is_the_name_arity() {
    assert_eq!(name_pushes("ERR_FRIEND_ONLINE_SS"), 2);
    assert_eq!(name_pushes("ERR_FRIEND_ADDED_S"), 1);
    assert_eq!(name_pushes("ERR_FRIEND_SELF"), 0, "not an _S despite the S");
}

/// Every line the handlers show is a catalog row whose holes match the arity its key promises.
#[test]
fn every_key_resolves_and_its_arity_matches_the_string() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let src = chain
        .read_file("Interface\\FrameXML\\GlobalStrings.lua")
        .expect("GlobalStrings.lua in the chain");
    let s = benilla_ui::script::UiScript::new().expect("VM");
    s.run(&String::from_utf8_lossy(&src)).expect("runs clean");

    let mut keys: Vec<&str> = (0x00..=0x1Cu8)
        .filter_map(|r| net::result_line(r).map(|(k, _)| k))
        .collect();
    keys.extend([
        "ERR_FRIEND_DELETED",
        "ERR_IGNORE_DELETED",
        "ERR_VOICE_IGNORE_DELETED",
    ]);
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(
        keys.len(),
        27,
        "24 result lines plus the three deleted lines"
    );
    for key in keys {
        let text: String = s.lua().globals().get(key).expect(key);
        assert!(!text.is_empty(), "{key} resolves empty");
        assert!(
            benilla_ui::messages::by_key(key).is_some(),
            "{key} is not a catalog row, so its surface and sound would be a guess"
        );
        assert_eq!(
            text.matches("%s").count(),
            name_pushes(key),
            "{key}: the string's holes vs the arity its suffix promises"
        );
    }
    assert_eq!(
        benilla_ui::messages::by_key("ERR_FRIEND_ONLINE_SS").and_then(|r| r.sound),
        Some("FRIENDJOINGAME"),
    );
}

#[test]
fn a_logout_drops_the_lists_the_answer_and_the_sort_chain() {
    let mut w = world();
    named(&mut w, 7, "Galas");
    net::contact_list(
        &mut w,
        ContactList {
            mask: 7,
            contacts: vec![
                contact(7, contact_flag::FRIEND),
                contact(9, contact_flag::IGNORED),
            ],
        },
    );
    let mut s = w.resource_mut::<SocialState>();
    s.who_to_ui = true;
    s.who_sort.promote("level");
    s.clear_session();
    assert_eq!(s.friend_count(), 0);
    assert_eq!(s.listed_count(ListKind::Ignore), 0);
    assert!(!s.who_to_ui);
    assert_eq!(s.who_sort, benilla_ui::script::WhoSortChain::default());
}

/// 57 rows on the wire: all are read, 50 kept, and the wire count still routes the answer.
#[test]
fn an_answer_keeps_its_first_fifty_rows() {
    let mut w = world();
    let entries: Vec<_> = (0..57)
        .map(|i| benilla_protocol::messages::WhoEntry {
            name: format!("N{i:02}"),
            ..Default::default()
        })
        .collect();
    net::who(
        &mut w,
        benilla_protocol::messages::WhoResults {
            displayed: 57,
            total: 120,
            entries,
        },
    );
    let s = social(&w);
    assert_eq!((s.who_count, s.who_total), (50, 120));
    assert_eq!(s.who.len(), WHO_SLOTS);
}

/// A slot past a shorter answer keeps the older answer's row, as the 50-row array does.
#[test]
fn a_shorter_answer_leaves_the_older_rows_past_its_count() {
    let mut w = world();
    let entry = |name: &str| benilla_protocol::messages::WhoEntry {
        name: name.into(),
        ..Default::default()
    };
    net::who(
        &mut w,
        benilla_protocol::messages::WhoResults {
            displayed: 2,
            total: 2,
            entries: vec![entry("Aa"), entry("Bb")],
        },
    );
    net::who(
        &mut w,
        benilla_protocol::messages::WhoResults {
            displayed: 1,
            total: 1,
            entries: vec![entry("Cc")],
        },
    );
    let s = social(&w);
    assert_eq!(s.who_count, 1);
    assert_eq!(s.who[1].name, "Bb");
}

/// Guid 0 is an empty slot, never a player (`0x6b3510`): lookups and mutations for 0 must not
/// match or touch empty slots.
#[test]
fn guid_zero_never_matches_or_mutates_empty_slots() {
    let mut s = SocialState::default();
    assert!(s.friend(0).is_none());
    assert!(s.friend_mut(0).is_none());
    assert!(s.seat_friend(0).is_none());
    assert!(!s.store_note(0, "should not stick"));
    s.mark_friend_deleted(0);
    assert!(!s.friends[0].deleted);
    assert!(s.friends[0].note.is_empty());

    assert!(!s.seat_listed(ListKind::Ignore, 0));
    assert!(!s.unseat_listed(ListKind::Ignore, 0));
    s.mark_listed_deleted(ListKind::Ignore, 0);
    assert!(!s.listed_deleted(ListKind::Ignore, 0));
    assert!(!s.ignores[0].deleted);
}
