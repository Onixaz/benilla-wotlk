use super::*;

use benilla_protocol::messages::{EncounterUnitUpdate as U, InstanceResetFailed};

/// The shipped 3.3.5a templates from `GlobalStrings.lua`, so these tests need no install.
fn template(token: &str) -> String {
    match token {
        "RAID_INSTANCE_WARNING_HOURS" => {
            "Your instance lock for %s will expire in %d |4hour:hours;."
        }
        "RAID_INSTANCE_WARNING_MIN" => {
            "Your instance lock for %s will expire in %d |4minute:minutes;!"
        }
        "RAID_INSTANCE_EXPIRED" => "Your instance lock for %s has expired.",
        "INSTANCE_RESET_SUCCESS" => "%s has been reset.",
        "INSTANCE_RESET_FAILED" => "Cannot reset %s.  There are players still inside the instance.",
        "INSTANCE_SAVED" => "You are now saved to this instance",
        "RESET_FAILED_NOTIFY" => {
            "The party leader has attempted to reset the instance you are in.  Please zone out to \
             allow the instance to reset."
        }
        "DUNGEON_NAME_WITH_DIFFICULTY" => "%1$s (%2$s)",
        "RAID_DIFFICULTY_25PLAYER" => "25 Player",
        _ => "",
    }
    .to_string()
}

fn text_of(line: &LockoutLine, name: Option<&str>) -> Option<String> {
    lockout_text(line, name, &template(line.token))
}

/// A world in the game's world holding what the handlers and the chat add read, with a VM whose templates are the shipped ones and whose spy logs each instance event and chat line with the lock verb's answer at it.
fn world() -> World {
    let s = UiScript::new().unwrap();
    for token in [
        "INSTANCE_RESET_SUCCESS",
        "INSTANCE_RESET_FAILED",
        "INSTANCE_SAVED",
        "RESET_FAILED_NOTIFY",
    ] {
        s.lua().globals().set(token, template(token)).unwrap();
    }
    s.run(
        r#"
        Seen = {}
        local f = CreateFrame("Frame")
        for _, e in ipairs({"CHAT_MSG_SYSTEM", "INSTANCE_LOCK_START", "INSTANCE_LOCK_STOP",
                "RAID_INSTANCE_WELCOME"}) do
            f:RegisterEvent(e)
        end
        f:SetScript("OnEvent", function(_, e, a1)
            Seen[#Seen + 1] = e .. ":" .. tostring(a1) .. ":" .. GetInstanceLockTimeRemaining()
        end)
    "#,
    )
    .unwrap();
    let mut world = World::new();
    world.insert_non_send_resource(s);
    let _sent = crate::ui_chat::feed::insert_add_resources(&mut world);
    world.insert_resource(crate::ui_chat::ChatLog::default());
    crate::ui_chat::feed::enter_world(&mut world);
    world.init_resource::<InstanceState>();
    world.insert_resource(State::new(crate::char_select::ClientState::InWorld));
    world
}

/// What the spy saw, taken.
fn seen(world: &World) -> Vec<String> {
    world
        .non_send_resource::<UiScript>()
        .eval::<Vec<String>>("local t = Seen; Seen = {}; return t")
        .unwrap()
}

fn lock(ms: u32) -> InstanceLockWarning {
    InstanceLockWarning {
        ms,
        completed_mask: 1,
        extending: false,
    }
}

fn message(message_type: u32, seconds: i32, welcome: Option<(bool, bool)>) -> RaidInstanceMessage {
    RaidInstanceMessage {
        message_type,
        map: 631,
        difficulty: 1,
        seconds,
        welcome,
    }
}

#[test]
fn countdown_lines_take_the_truncated_count_and_name_the_difficulty() {
    let hours = raid_instance_line(&message(1, 2 * 3_600 + 59, None)).expect("type 1");
    assert_eq!(hours.numbers, vec![2]);
    assert_eq!(hours.map, LineMap::WithDifficulty(631, 1));
    assert_eq!(
        text_of(&hours, Some("Icecrown Citadel (25 Player)")).as_deref(),
        Some("Your instance lock for Icecrown Citadel (25 Player) will expire in 2 |4hour:hours;.")
    );
    let mins = raid_instance_line(&message(2, 5 * 60 + 30, None)).expect("type 2");
    assert_eq!(mins.numbers, vec![5]);
    // Signed: a negative count truncates toward zero, as `imul`/`sar` does.
    let negative = raid_instance_line(&message(3, -90, None)).expect("type 3");
    assert_eq!(negative.numbers, vec![-1]);
    let expired = raid_instance_line(&message(5, 0, None)).expect("type 5");
    assert!(expired.numbers.is_empty());
    assert_eq!(
        text_of(&expired, Some("ICC")).as_deref(),
        Some("Your instance lock for ICC has expired.")
    );
}

/// The welcome is an event, not a line, and the jump table's other types are silent.
#[test]
fn the_welcome_is_an_event_and_other_types_are_silent() {
    for ty in [0, 4, 6, u32::MAX] {
        assert_eq!(raid_instance_line(&message(ty, 60, None)), None, "{ty}");
    }
}

#[test]
fn the_map_name_takes_its_difficulty_row() {
    let text = |t: &str| template(t);
    assert_eq!(
        map_name_with_difficulty(631, 1, None, None, &text),
        "",
        "no map row is an empty name, not the id"
    );
    assert_eq!(map_name(9999, None), "9999", "the reset lines print the id");
}

/// Each reset handler adds its line at its step (`0x50ccd0`, `0x50cda0`, `0x50cee0`); reason 3 and up adds none, where the reference prints a stack buffer.
#[test]
fn reset_lines_and_the_failure_notice() {
    let mut world = world();
    net::instance_reset(&mut world, 9999);
    net::instance_reset_failed(
        &mut world,
        InstanceResetFailed {
            reason: 0,
            map: 9999,
        },
    );
    net::instance_reset_failed(
        &mut world,
        InstanceResetFailed {
            reason: 3,
            map: 9999,
        },
    );
    net::reset_failed_notify(&mut world);
    assert_eq!(
        seen(&world),
        [
            "CHAT_MSG_SYSTEM:9999 has been reset.:0",
            "CHAT_MSG_SYSTEM:Cannot reset 9999.  There are players still inside the instance.:0",
            "CHAT_MSG_SYSTEM:The party leader has attempted to reset the instance you are in.  \
             Please zone out to allow the instance to reset.:0",
        ]
    );
}

/// `SMSG_INSTANCE_SAVE_CREATED` (`0x52bb10`): flag 0 stops the lock clock, its event raised (`0x52bb54`), before the line is added; flag 1 adds the wrapped line and leaves the clock; flag 2 has no arm.
#[test]
fn save_created_stops_the_lock_clock_before_its_line_on_flag_zero_only() {
    let mut world = world();
    net::instance_lock_warning(&mut world, lock(60_500), Instant::now());
    net::instance_save_created(&mut world, 1);
    net::instance_save_created(&mut world, 0);
    net::instance_save_created(&mut world, 2);
    assert_eq!(
        seen(&world),
        [
            "INSTANCE_LOCK_START:nil:60",
            "CHAT_MSG_SYSTEM:(Debug-Only Lock Notice) You are now saved to this instance:60",
            "INSTANCE_LOCK_STOP:nil:0",
            "CHAT_MSG_SYSTEM:You are now saved to this instance:0",
        ]
    );
}

/// `0x513b20` and `0x513b90`: a positive time arms, the reads truncate to seconds, the deadline
/// clears every field, and zero or a negative `i32` stops.
#[test]
fn the_lock_clock_arms_reads_and_stops() {
    let now = Instant::now();
    let mut clock = LockClock::default();
    let warning = |ms| InstanceLockWarning {
        ms,
        completed_mask: 0b101,
        extending: true,
    };
    assert_eq!(clock.set(warning(60_500), now), "INSTANCE_LOCK_START");
    assert_eq!(
        clock.read(now),
        InstanceLock {
            running: true,
            secs: 60,
            completed_mask: 0b101,
            extending: true,
        }
    );
    assert_eq!(
        clock.read(now + Duration::from_millis(60_100)),
        InstanceLock {
            running: true,
            secs: 0,
            completed_mask: 0b101,
            extending: true,
        },
        "under a second left still runs"
    );
    assert_eq!(
        clock.read(now + Duration::from_secs(61)),
        InstanceLock::default()
    );
    assert_eq!(clock.set(warning(0x8000_0000), now), "INSTANCE_LOCK_STOP");
    assert_eq!(clock.read(now), InstanceLock::default());
    clock.set(warning(1_000), now);
    assert_eq!(clock.set(warning(0), now), "INSTANCE_LOCK_STOP");
}

/// The game UI's world leave zeroes the clock, then raises `INSTANCE_LOCK_STOP` (`0x528ea9`, `0x528ebb`), its listener reading the cleared clock.
#[test]
fn leaving_the_world_stops_the_lock_clock() {
    let mut world = world();
    net::instance_lock_warning(&mut world, lock(60_500), Instant::now());
    leave_world(&mut world);
    assert_eq!(
        seen(&world),
        ["INSTANCE_LOCK_START:nil:60", "INSTANCE_LOCK_STOP:nil:0"]
    );
}

fn engaged(units: &EncounterUnits) -> Vec<u64> {
    units.guids().take_while(|&g| g != 0).collect()
}

/// `0x5ed7b0`, `0x5ed870` and the sort `0x5ed750`: held slots first by priority then arrival, a
/// repeat engage ignored, one signal per change, and the slots gone once the first is empty.
#[test]
fn encounter_slots_sort_by_priority_then_arrival() {
    let mut units = EncounterUnits::default();
    assert_eq!(units.boss(0), 0, "no slots before the first engage");
    units.apply(U::Engage {
        guid: 0xa,
        priority: 2,
    });
    units.apply(U::Engage {
        guid: 0xb,
        priority: 1,
    });
    units.apply(U::Engage {
        guid: 0xc,
        priority: 2,
    });
    units.apply(U::Engage {
        guid: 0xb,
        priority: 0,
    });
    assert_eq!(units.slots.len(), BOSS_SLOTS);
    assert_eq!(engaged(&units), [0xb, 0xa, 0xc]);
    assert_eq!(units.signals, 3, "the repeat engage is silent");

    units.apply(U::Priority {
        guid: 0xc,
        priority: 0,
    });
    assert_eq!(engaged(&units), [0xc, 0xb, 0xa]);
    units.apply(U::Priority {
        guid: 0xdead,
        priority: 0,
    });
    assert_eq!(units.signals, 4, "an unknown unit is not re-ranked");

    units.apply(U::Disengage { guid: 0xb });
    assert_eq!(engaged(&units), [0xc, 0xa]);
    assert_eq!(units.boss(2), 0);
    units.apply(U::Resort);
    units.apply(U::Timer { ms: 10 });
    units.apply(U::EnableObjective { id: 1 });
    assert_eq!(units.signals, 6, "the objectives signal nothing");

    units.apply(U::Disengage { guid: 0xc });
    units.apply(U::Disengage { guid: 0xa });
    assert!(units.slots.is_empty(), "the first slot empty: the slots go");
    assert_eq!(units.signals, 8);
    units.apply(U::Disengage { guid: 0xa });
    assert_eq!(units.signals, 8, "a unit not held is silent");
}

#[test]
fn the_encounter_world_leave_drops_the_slots_silently() {
    let mut units = EncounterUnits::default();
    units.apply(U::Engage {
        guid: 0xa,
        priority: 1,
    });
    units.clear();
    assert!(units.slots.is_empty());
    assert_eq!(units.signals, 0);
}

/// The test world: 36 a 5-man that resets, 631 a raid with a lock, 0 a continent.
fn facts() -> MapFacts<'static> {
    MapFacts {
        known: &|m| matches!(m, 0 | 36 | 631),
        resettable: &|m| m == 36,
    }
}

#[test]
fn the_latch_records_only_a_resettable_instance_we_are_not_in() {
    let mut state = InstanceState::default();
    state.note_last_instance(631, Some(0), false, 100, LatchWriter::Packet);
    assert_eq!(state.last_instance, None, "a locked raid is not resettable");
    state.note_last_instance(36, Some(36), true, 100, LatchWriter::Packet);
    assert_eq!(state.last_instance, None, "the instance we stand in");
    state.note_last_instance(36, Some(0), true, 100, LatchWriter::Packet);
    assert_eq!(
        (state.last_instance, state.last_instance_at),
        (Some(36), 100)
    );
    assert!(!state.saw_own_dungeon, "the packet is the server's word");
    state.note_last_instance(36, Some(0), true, 100, LatchWriter::WorldEntry);
    assert!(state.saw_own_dungeon);
}

/// `CanShowResetInstances()`'s terms one at a time, with the witness standing in for the bind the
/// server never reports.
#[test]
fn can_reset_needs_every_term() {
    let f = facts();
    let mut state = InstanceState::default();
    state.note_last_instance(36, Some(0), true, 100, LatchWriter::Packet);
    assert!(!state.can_reset(Some(0), &f, 100), "1 · no bind");
    state.set_ownership(true);
    assert!(state.can_reset(Some(0), &f, 100));
    assert!(state.can_reset(Some(0), &f, 100 + RESET_OFFER_WINDOW_SECS));
    assert!(
        !state.can_reset(Some(0), &f, 101 + RESET_OFFER_WINDOW_SECS),
        "5 · past the window"
    );
    assert!(!state.can_reset(Some(36), &f, 100), "2 · standing inside");
    assert!(
        state.can_reset(Some(631), &f, 100),
        "a locked raid does not suppress the row"
    );
    state.clear_last_instance();
    assert!(!state.can_reset(Some(0), &f, 100), "3 · reset landed");

    // The witness alone meets term 1, and goes with a reset or a logout.
    let mut state = InstanceState::default();
    state.note_last_instance(36, Some(0), true, 100, LatchWriter::WorldEntry);
    assert!(state.can_reset(Some(0), &f, 100));
    state.forget_witness();
    assert!(!state.can_reset(Some(0), &f, 100));
}

/// The resettable test at the current difficulty (`0x5195f1`-`0x519616`), off the real tables:
/// a 5-man has no lock at normal, a raid has one, and a difficulty past 3 always resets. Skips
/// without client data.
#[test]
fn resettable_reads_map_difficulty() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let maps = benilla_assets::MapCatalogRes(
        benilla_formats::load_map_catalog(&mut chain).expect("Map.dbc"),
    );
    let rows = crate::ui_transfer::MapDifficulties(
        benilla_formats::load_map_difficulties(&mut chain).expect("MapDifficulty.dbc"),
    );
    assert!(resettable(36, Some(&maps), Some(&rows), 0), "Deadmines");
    assert!(
        !resettable(631, Some(&maps), Some(&rows), 0),
        "Icecrown Citadel locks"
    );
    assert!(resettable(631, Some(&maps), Some(&rows), 4));
    assert!(!resettable(0, Some(&maps), Some(&rows), 0), "a continent");
    assert!(maps.0.dynamic_difficulty_maps().contains(&631));
}

/// Every token the module prints, and the welcome's, resolves in the player's 3.3.5a
/// `GlobalStrings.lua` with the fills it is given. Skips without client data.
#[test]
fn every_instance_token_resolves_in_the_real_global_strings() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let src = chain
        .read_file("Interface\\FrameXML\\GlobalStrings.lua")
        .expect("GlobalStrings.lua in the chain");
    let s = UiScript::new().expect("VM");
    s.run(&String::from_utf8_lossy(&src)).expect("runs clean");
    for token in [
        "RAID_INSTANCE_WARNING_HOURS",
        "RAID_INSTANCE_WARNING_MIN",
        "RAID_INSTANCE_WARNING_MIN_SOON",
        "RAID_INSTANCE_EXPIRED",
        "INSTANCE_RESET_SUCCESS",
        "INSTANCE_RESET_FAILED",
        "INSTANCE_RESET_FAILED_OFFLINE",
        "INSTANCE_RESET_FAILED_ZONING",
        "INSTANCE_SAVED",
        "RESET_FAILED_NOTIFY",
        "DUNGEON_NAME_WITH_DIFFICULTY",
    ] {
        assert!(!s.engine_text(token).is_empty(), "{token}");
    }
    for ty in [1u32, 2, 3, 5] {
        let line = raid_instance_line(&message(ty, 3_600, None)).expect("a line");
        let template = s.engine_text(line.token);
        assert_eq!(
            template.matches("%d").count(),
            line.numbers.len(),
            "{} takes {} number(s)",
            line.token,
            line.numbers.len()
        );
        assert!(template.contains("%s"), "{} names the instance", line.token);
    }
}

/// `SMSG_NEW_WORLD` only arms the new map's load on a zero timer (`0x403dcb` -> `0x403b70`), and the net poll runs every queued packet first (`0x6334f0`), so an `SMSG_UPDATE_LAST_INSTANCE` in the port's batch latches against the map being left (`0x4fe13e`), and the load's own write (`0x4d776a`) follows. Porting into a bound 5-man records it; leaving one with a bind elsewhere leaves the one walked out of. Skips without client data.
#[test]
fn a_last_instance_in_the_ports_batch_latches_against_the_map_before_the_load() {
    let data = benilla_formats::wow_data_or_skip!();
    let world_at = |here: u32| {
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let maps = benilla_formats::load_map_catalog(&mut chain).expect("Map.dbc");
        let rows = benilla_formats::load_map_difficulties(&mut chain).expect("MapDifficulty.dbc");
        let mut world = World::new();
        world.insert_resource(benilla_assets::MapCatalogRes(maps));
        world.insert_resource(crate::ui_transfer::MapDifficulties(rows));
        world.init_resource::<InstanceState>();
        // The first load latches nothing: there is no map left.
        load_map(&mut world, here);
        world.insert_resource(crate::net::LoadedMap(Some(here)));
        world
    };
    // The batch, then the load's latch and its two map writes behind it.
    let port = |world: &mut World, packet: u32, to: u32| {
        net::update_last_instance(world, packet);
        load_map(world, to);
        world.insert_resource(crate::net::LoadedMap(Some(to)));
        world.resource::<InstanceState>().last_instance
    };

    // Into Deadmines from Kalimdor with a bind on it: the packet sees Kalimdor.
    let mut world = world_at(1);
    assert_eq!(port(&mut world, 36, 36), Some(36));

    // Out of Deadmines with a bind on Shadowfang Keep: the load latches Deadmines last.
    let mut world = world_at(36);
    assert_eq!(port(&mut world, 33, 0), Some(36));
}

/// While a login's entry load is armed, the welcome, the lock warning and a lockout line are held, the clock still written at the handler; once the UI is up (the load having zeroed the clock, `0x52aa0e`) they fire in arrival order, each listener reading the clock as of its step: the lock replayed from its arrival, five seconds back, not from the replay.
#[test]
fn a_login_burst_before_the_ui_fires_in_arrival_order_once_it_loads() {
    let mut world = world();
    world.insert_resource(crate::net::SelfGuid(Some(7)));
    world.insert_resource(State::new(crate::char_select::ClientState::CharSelect));
    net::raid_instance_message(&mut world, message(4, 7_230, Some((true, false))));
    world.insert_resource(State::new(crate::char_select::ClientState::InWorld));
    world.insert_resource(crate::ui_script::PendingEntryUiLoad);
    let arrival = Instant::now() - Duration::from_secs(5);
    net::instance_lock_warning(&mut world, lock(60_500), arrival);
    net::instance_reset(&mut world, 9999);
    assert!(seen(&world).is_empty(), "nothing reaches a UI not loaded");
    assert_eq!(world.resource::<PreUiRaises>().0.len(), 3);
    assert!(world.resource::<InstanceState>().lock.deadline.is_some());
    world.remove_resource::<crate::ui_script::PendingEntryUiLoad>();
    world.resource_mut::<InstanceState>().reset_at_ui_load();
    fire_held_raises(&mut world, false);
    let seen = seen(&world);
    assert_eq!(seen[0], "RAID_INSTANCE_WELCOME::0");
    let start: u32 = seen[1]
        .strip_prefix("INSTANCE_LOCK_START:nil:")
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{seen:?}"));
    assert!(
        (50..=55).contains(&start),
        "the 60.5 s clock from its arrival 5 s back: {start}"
    );
    assert!(seen[2].starts_with("CHAT_MSG_SYSTEM:9999 has been reset.:"));
    assert_eq!(seen.len(), 3);
    assert!(!world.contains_resource::<PreUiRaises>());
}

/// The UI's world entry runs inside our create (`0x6e8186` -> `0x528010`): a raise held before our create fires ahead of the entry, one held after it only behind it.
#[test]
fn a_raise_held_after_our_create_waits_for_the_world_entry() {
    let mut world = world();
    world.insert_resource(crate::net::SelfGuid(Some(7)));
    world.insert_resource(crate::ui_script::PendingEntryUiLoad);
    net::instance_reset(&mut world, 1111);
    world.spawn(crate::net::SelfPlayer);
    net::instance_reset(&mut world, 2222);
    world.remove_resource::<crate::ui_script::PendingEntryUiLoad>();
    fire_held_raises(&mut world, false);
    let before = seen(&world);
    assert_eq!(before.len(), 1, "{before:?}");
    assert!(before[0].starts_with("CHAT_MSG_SYSTEM:1111"));
    fire_held_raises(&mut world, true);
    let after = seen(&world);
    assert_eq!(after.len(), 1, "{after:?}");
    assert!(after[0].starts_with("CHAT_MSG_SYSTEM:2222"));
    assert!(!world.contains_resource::<PreUiRaises>());
}

/// With the in-game UI up, the welcome fires at its handler's step and nothing is held; a login that ends before its UI drops what it held, and outside a login nothing is held at all.
#[test]
fn with_the_ui_up_the_welcome_fires_at_its_handler() {
    let mut world = world();
    world.insert_resource(crate::net::SelfGuid(Some(7)));
    net::raid_instance_message(&mut world, message(4, 7_230, Some((true, false))));
    assert_eq!(seen(&world), ["RAID_INSTANCE_WELCOME::0"]);
    assert!(!world.contains_resource::<PreUiRaises>());
    world.insert_resource(crate::ui_script::PendingEntryUiLoad);
    net::raid_instance_message(&mut world, message(4, 7_230, Some((true, false))));
    drop_held_raises(&mut world);
    fire_held_raises(&mut world, false);
    assert!(seen(&world).is_empty());
    // At the character screen with no login, a raise has no UI to wait for.
    world.remove_resource::<crate::ui_script::PendingEntryUiLoad>();
    world.insert_resource(State::new(crate::char_select::ClientState::CharSelect));
    world.insert_resource(crate::net::SelfGuid(None));
    net::instance_reset(&mut world, 9999);
    assert!(!world.contains_resource::<PreUiRaises>());
    assert!(seen(&world).is_empty());
}
