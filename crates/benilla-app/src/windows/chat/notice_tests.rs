//! The guid-tail channel notices through [`super::feed::add`] to the stock chat frame: the
//! reference hands every notice's channel name to its composer, which numbers it off the joined
//! channels and fills arg7-arg9 from that record. Without that stamp the stock filter
//! (`ChatFrame.lua:1373-1392`) prints nothing.

use bevy::prelude::*;

use benilla_protocol::messages::{channel_notice as n, opcode, parse_server, ChannelNoticeTail};
use benilla_ui::script::UiScript;

use super::tests::{chat_vm, lines_in_window, SPY};
use super::ChatSink as _;

const ANN: u64 = 0x11;
const BOB: u64 = 0x12;

/// A world holding everything [`super::feed::add`] reads, the stock chat stack in its VM,
/// `ChatFrame1` carrying `Mychan`, and our slots `World`, `Trade - City` and `Mychan` (3).
struct Feed {
    world: World,
    /// The outbound side of `NetCommands`, where the name queries land.
    sent: crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
}

impl Feed {
    fn new() -> Self {
        let s = chat_vm();
        s.run(SPY).unwrap();
        s.run(
            r#"
            for _, e in ipairs({ "CHAT_MSG_CHANNEL_JOIN", "CHAT_MSG_CHANNEL_LEAVE",
                          "CHAT_MSG_CHANNEL_NOTICE", "CHAT_MSG_CHANNEL_NOTICE_USER" }) do
                BenillaChatSpy:RegisterEvent(e)
            end
            -- The text the stock handler hands the window, links and all.
            local add = ChatFrame1.AddMessage
            ChatFrame1.AddMessage = function(self, text, r, g, b, id)
                LastAdded = text
                return add(self, text, r, g, b, id)
            end
            -- `/join Mychan`'s window half (`ChatFrame.lua`'s `ChatFrame_AddChannel`).
            ChatFrame_AddChannel(ChatFrame1, "Mychan")
        "#,
        )
        .unwrap();

        let mut channels = super::edit::ChannelState::default();
        for name in ["World", "Trade - City", "Mychan"] {
            channels.claim_slot(name);
        }
        let (tx, sent) = crossbeam_channel::unbounded();

        let mut world = World::new();
        world.insert_non_send_resource(s);
        world.insert_resource(super::ChatLog::default());
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.insert_resource(super::frames::ChatWindows::default());
        world.insert_resource(channels);
        world.insert_resource(crate::units::names::NameCache::default());
        world.init_resource::<crate::units::names::NameWaits>();
        world.insert_resource(crate::units::chat_bubble::BubbleConfig::default());
        world.insert_resource(crate::units::creature_anim::GestureQueue::default());
        world.insert_resource(benilla_session::net::NetCommands(tx));
        world.insert_resource(benilla_session::net::SelfGuid::default());
        world.insert_resource(benilla_session::net::GuidIndex::default());
        world.insert_resource(crate::game_world::world_state::WorldStates::default());
        world.insert_resource(super::language::ChatLanguages::default());
        world.insert_resource(crate::items::Items::default());
        world.insert_resource(crate::ui_host::text_filter::TextFilter::default());
        world.insert_resource(crate::ui_host::text_filter::TextFilterSwitches::default());
        world.insert_resource(benilla_session::net::ServerTime::default());
        Feed { world, sent }
    }

    fn name(&mut self, guid: u64, name: &str) {
        self.world
            .resource_mut::<crate::units::names::NameCache>()
            .insert_player(guid, name.into(), None);
    }

    fn push(&mut self, notice: u8, channel: &str, tail: ChannelNoticeTail) {
        self.world
            .resource_mut::<crate::ui_host::script::live::UiEvents>()
            .push_channel_notice(notice, channel.into(), &tail);
    }

    /// One frame of the drain.
    fn drain(&mut self) {
        super::feed::drain_for_test(&mut self.world);
    }

    fn script(&self) -> &UiScript {
        self.world.non_send_resource::<UiScript>()
    }

    fn lines(&self) -> i64 {
        lines_in_window(self.script())
    }

    fn last_added(&self) -> String {
        self.script()
            .eval::<String>("return LastAdded or ''")
            .unwrap()
    }

    fn spy(&self) -> (String, String) {
        let s = self.script();
        (
            s.eval::<String>("return SpyEvent").unwrap(),
            s.eval::<String>("return SpyLine").unwrap(),
        )
    }
}

/// Another member's join, name cached: arg4 `"3. Mychan"`, arg7 0 (a custom channel has no
/// ChannelID), arg8 3 and arg9 `"Mychan"`, and the stock frame prints the line.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn a_members_join_reaches_the_stock_frame_numbered() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut f = Feed::new();
    f.name(ANN, "Ann");
    let before = f.lines();
    f.push(n::JOINED, "Mychan", ChannelNoticeTail::Guid(ANN));
    f.drain();

    assert_eq!(f.lines(), before + 1, "the stock filter found the channel");
    // `CHAT_CHANNEL_JOIN_GET` behind the `[arg4] ` prefix (`ChatFrame.lua:1451`, `:1463-1465`).
    assert_eq!(
        f.last_added(),
        "[3. Mychan] |Hplayer:Ann|h[Ann]|h joined channel."
    );
    assert_eq!(
        f.spy(),
        (
            "CHAT_MSG_CHANNEL_JOIN".to_string(),
            "|Ann||3. Mychan|||0|3|Mychan|0".to_string()
        )
    );
    assert!(f.script().errors().is_empty(), "{:?}", f.script().errors());
}

/// A join whose name is not cached waits on the name query, then prints stamped, as the reference's
/// queued node carries the channel name to the callback.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn a_join_resolved_after_its_name_query_is_stamped_too() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut f = Feed::new();
    let before = f.lines();
    f.push(n::LEFT, "Mychan", ChannelNoticeTail::Guid(ANN));
    f.drain();
    assert_eq!(f.lines(), before, "held for the name");
    assert!(
        matches!(
            f.sent.try_recv(),
            Ok(benilla_session::net::ClientCommand::NameQuery { guid: ANN })
        ),
        "and the name was asked for"
    );

    f.name(ANN, "Ann");
    f.drain();
    assert_eq!(
        f.spy(),
        (
            "CHAT_MSG_CHANNEL_LEAVE".to_string(),
            "|Ann||3. Mychan|||0|3|Mychan|0".to_string()
        )
    );
    assert_eq!(f.lines(), before + 1);
    assert_eq!(
        f.last_added(),
        "[3. Mychan] |Hplayer:Ann|h[Ann]|h left channel."
    );
}

/// The owner change and a kick, `CHANNEL_NOTICE_USER` lines of one and two names.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn owner_change_and_kick_notices_print() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut f = Feed::new();
    f.name(ANN, "Ann");
    f.name(BOB, "Bob");

    let before = f.lines();
    f.push(n::OWNER_CHANGED, "Mychan", ChannelNoticeTail::Actor(BOB));
    f.drain();
    assert_eq!(
        f.spy(),
        (
            "CHAT_MSG_CHANNEL_NOTICE_USER".to_string(),
            "OWNER_CHANGED|Bob||3. Mychan|||0|3|Mychan|0".to_string()
        )
    );
    assert_eq!(f.lines(), before + 1);
    assert_eq!(f.last_added(), "[3. Mychan] Owner changed to Bob.");

    f.push(
        n::PLAYER_KICKED,
        "Mychan",
        ChannelNoticeTail::Actors {
            target: ANN,
            source: BOB,
        },
    );
    f.drain();
    assert_eq!(f.lines(), before + 2);
    assert_eq!(f.last_added(), "[3. Mychan] Player Ann kicked by Bob.");
    assert!(f.script().errors().is_empty(), "{:?}", f.script().errors());
}

/// An invite names a channel we are not in, so it stays unstamped and prints only through the stock
/// filter's `INVITE` exemption (`ChatFrame.lua:1374`).
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn an_invite_to_a_channel_we_are_not_in_still_prints() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut f = Feed::new();
    f.name(ANN, "Ann");
    let before = f.lines();
    f.push(n::INVITE, "Otherchan", ChannelNoticeTail::Actor(ANN));
    f.drain();
    assert_eq!(
        f.spy().1,
        "INVITE|Ann||Otherchan|||0|0||0",
        "no record, so the bare name and zeroes"
    );
    assert_eq!(f.lines(), before + 1);
    assert_eq!(
        f.last_added(),
        "Ann has invited you to join the channel 'Otherchan'."
    );
}

/// Our own join, a notice with no guid tail, goes the ready-event path and still prints once.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn our_own_join_notice_is_unchanged() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut f = Feed::new();
    let before = f.lines();
    f.push(
        n::YOU_JOINED,
        "Mychan",
        ChannelNoticeTail::YouJoined {
            flags: 0,
            instance: 0,
            text: None,
        },
    );
    f.drain();
    assert_eq!(
        f.spy(),
        (
            "CHAT_MSG_CHANNEL_NOTICE".to_string(),
            "YOU_JOINED|||3. Mychan|||0|3|Mychan|0".to_string()
        )
    );
    assert_eq!(f.lines(), before + 1);
    assert_eq!(f.last_added(), "Joined Channel: [3. Mychan]");
}

/// 3.3.5a's notice arms through the drain to the stock VM: the password and invite requests ahead
/// of their lines (`0x50e3aa`, `0x50e7fb`), a mode change's per-bit lines (`0x50cfc0`), and
/// `YOU_LEFT` reading `SUSPENDED` from its constant byte unless we asked to leave (`0x50e31b`).
#[test]
fn the_wotlk_notice_arms_fire_their_requests_lines_and_suspension() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut f = Feed::new();
    f.script()
        .run(
            r#"
            NoticeLog = {}
            local log = CreateFrame("Frame")
            for _, e in ipairs({ "CHANNEL_PASSWORD_REQUEST", "CHANNEL_INVITE_REQUEST",
                          "CHAT_MSG_CHANNEL_NOTICE", "CHAT_MSG_CHANNEL_NOTICE_USER" }) do
                log:RegisterEvent(e)
            end
            log:SetScript("OnEvent", function(self, event, a1, a2)
                NoticeLog[#NoticeLog + 1] = event .. ":" .. tostring(a1) .. ":" .. tostring(a2)
            end)
        "#,
        )
        .unwrap();
    let take = |f: &Feed| -> Vec<String> {
        let v = f
            .script()
            .eval::<Vec<String>>("local t = NoticeLog; NoticeLog = {}; return t")
            .unwrap();
        v
    };

    f.push(n::WRONG_PASSWORD, "Mychan", ChannelNoticeTail::Empty);
    f.drain();
    assert_eq!(
        take(&f),
        [
            "CHANNEL_PASSWORD_REQUEST:Mychan:nil",
            "CHAT_MSG_CHANNEL_NOTICE:WRONG_PASSWORD:"
        ]
    );

    f.name(ANN, "Ann");
    f.push(n::INVITE, "Secret", ChannelNoticeTail::Actor(ANN));
    f.drain();
    assert_eq!(
        take(&f),
        [
            "CHANNEL_INVITE_REQUEST:Secret:Ann",
            "CHAT_MSG_CHANNEL_NOTICE_USER:INVITE:Ann"
        ]
    );
    // An invite waiting on its inviter's name holds off the next (`0x50e79e`).
    f.push(n::INVITE, "Secret", ChannelNoticeTail::Actor(BOB));
    f.drain();
    let pending = |f: &Feed| f.world.resource::<super::ChatLog>().pending_len();
    assert_eq!(pending(&f), 1, "the uncached invite waits");
    f.push(n::INVITE, "Other", ChannelNoticeTail::Actor(ANN));
    assert_eq!(
        pending(&f),
        1,
        "the second invite is dropped while the first waits"
    );
    f.name(BOB, "Bob");
    f.drain();
    assert_eq!(
        take(&f),
        [
            "CHANNEL_INVITE_REQUEST:Secret:Bob",
            "CHAT_MSG_CHANNEL_NOTICE_USER:INVITE:Bob"
        ]
    );
    let _ = f.sent.try_iter().count();

    f.push(
        n::MODE_CHANGE,
        "Mychan",
        ChannelNoticeTail::ModeChange {
            guid: ANN,
            old_flags: 0x10,
            new_flags: 0x06,
        },
    );
    f.drain();
    assert_eq!(
        take(&f),
        [
            "CHAT_MSG_CHANNEL_NOTICE_USER:SET_MODERATOR:Ann",
            "CHAT_MSG_CHANNEL_NOTICE_USER:SET_VOICE:Ann",
            "CHAT_MSG_CHANNEL_NOTICE_USER:UNSET_SPEAK:Ann",
        ]
    );
    // An uncached member prints nothing and asks for the name.
    f.push(
        n::MODE_CHANGE,
        "Mychan",
        ChannelNoticeTail::ModeChange {
            guid: 0x13,
            old_flags: 0,
            new_flags: 0x02,
        },
    );
    f.drain();
    f.drain();
    assert!(take(&f).is_empty());
    assert!(
        f.sent.try_iter().next().is_some(),
        "the name query went out"
    );

    // The server leaving us from a constant channel keeps its record; our own leave drops it.
    f.push(
        n::YOU_LEFT,
        "Trade - City",
        ChannelNoticeTail::YouLeft { constant: true },
    );
    f.drain();
    assert_eq!(take(&f), ["CHAT_MSG_CHANNEL_NOTICE:SUSPENDED:"]);
    let channels = |f: &Feed| {
        f.world
            .resource::<super::edit::ChannelState>()
            .number_of("Trade - City")
    };
    assert_eq!(channels(&f), Some(2), "a suspended leave keeps the number");
    f.world
        .resource_mut::<super::edit::ChannelState>()
        .note_leave_asked("Trade - City");
    f.push(
        n::YOU_LEFT,
        "Trade - City",
        ChannelNoticeTail::YouLeft { constant: true },
    );
    f.drain();
    assert_eq!(take(&f), ["CHAT_MSG_CHANNEL_NOTICE:YOU_LEFT:"]);
    assert_eq!(channels(&f), None, "our own leave frees the slot");
}

/// A notice the stock strings have no line for (`NOT_IN_LFG`: no `CHAT_NOT_IN_LFG_NOTICE`, so
/// `ChatFrame.lua:2802` formats nil) fires its event and prints nothing, and the layer's filter
/// keeps the stock handler from raising on it. Without the filter the same notice raises.
#[test]
fn a_notice_without_a_stock_string_prints_nothing_and_does_not_raise() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut f = Feed::new();
    let before = f.lines();
    let raised = |f: &Feed| {
        f.script()
            .errors()
            .iter()
            .filter(|e| e.contains("bad argument #1 to 'format'"))
            .count()
    };

    f.push(n::NOT_IN_LFG, "Mychan", ChannelNoticeTail::Empty);
    f.drain();
    assert_eq!(
        f.spy(),
        (
            "CHAT_MSG_CHANNEL_NOTICE".to_string(),
            "NOT_IN_LFG|||3. Mychan|||0|3|Mychan|0".to_string()
        )
    );
    assert_eq!(f.lines(), before);
    assert_eq!(raised(&f), 0, "{:?}", f.script().errors());

    // A notice with a string still prints through the filter.
    f.world
        .resource_mut::<super::edit::ChannelState>()
        .claim_slot("Mychan");
    f.push(n::NOT_IN_AREA, "Mychan", ChannelNoticeTail::Empty);
    f.drain();
    assert_eq!(f.lines(), before + 1);
    assert_eq!(
        f.last_added(),
        "[3] You are not in the correct area for this channel."
    );

    // The control: the stock handler alone raises on the stringless notice.
    f.script()
        .run(
            r#"for _, filter in ipairs({ unpack(ChatFrame_GetMessageEventFilters("CHAT_MSG_CHANNEL_NOTICE")) }) do
                   ChatFrame_RemoveMessageEventFilter("CHAT_MSG_CHANNEL_NOTICE", filter)
               end"#,
        )
        .unwrap();
    f.world
        .resource_mut::<super::edit::ChannelState>()
        .claim_slot("Mychan");
    f.push(n::NOT_IN_LFG, "Mychan", ChannelNoticeTail::Empty);
    f.drain();
    assert_eq!(f.lines(), before + 1);
    assert_eq!(raised(&f), 1, "{:?}", f.script().errors());
}

/// `INVALID_NAME` and `WRONG_FACTION`, which fire `CHANNEL_NOTICE_USER`, drop the record after
/// their line, a claimed join's or a joined channel's, so the number is free and the name claims it
/// anew (`0x50e958`, `0x50e85e` -> `0x507a30`). Fed as `SMSG_CHANNEL_NOTIFY` bytes through the net
/// handler.
#[test]
fn an_invalid_name_and_a_wrong_faction_drop_the_record_after_their_line() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut f = Feed::new();
    f.world
        .init_resource::<crate::windows::social::SocialState>();
    let claim = |f: &mut Feed| {
        f.world
            .resource_mut::<super::edit::ChannelState>()
            .claim_for_join("1abc", 0, 0)
    };
    assert_eq!(claim(&mut f), super::edit::JoinRecord::Claimed(4));
    f.script()
        .run(r#"ChatFrame_AddChannel(ChatFrame1, "1abc")"#)
        .unwrap();

    for (byte, token, name, number) in [
        (n::INVALID_NAME, "INVALID_NAME", "1abc", 4),
        (n::WRONG_FACTION, "WRONG_FACTION", "Mychan", 3),
    ] {
        let before = f.lines();
        let body = [&[byte], name.as_bytes(), &[0]].concat();
        let packet = parse_server(opcode::SMSG_CHANNEL_NOTIFY, &body).unwrap();
        for event in benilla_protocol::decode(packet) {
            f.world
                .run_system_cached_with(super::net::on_channel_notify, event)
                .unwrap();
        }
        f.drain();
        assert_eq!(
            f.spy(),
            (
                "CHAT_MSG_CHANNEL_NOTICE_USER".to_string(),
                format!("{token}|||{number}. {name}|||0|{number}|{name}|0")
            )
        );
        assert_eq!(f.lines(), before + 1, "the line still finds the record");
        assert_eq!(
            f.world
                .resource::<super::edit::ChannelState>()
                .number_of(name),
            None
        );
    }
    // The lowest free number is Mychan's, then the refused name claims the next.
    f.world
        .resource_mut::<super::edit::ChannelState>()
        .claim_slot("Good");
    assert_eq!(claim(&mut f), super::edit::JoinRecord::Claimed(4));
    assert!(f.script().errors().is_empty(), "{:?}", f.script().errors());
}

/// A join's trailing text queues a second notice line; the voice flag's set queues nothing.
#[test]
fn the_join_text_queues_a_second_line_and_the_voice_flag_nothing() {
    let mut log = crate::ui_host::script::live::UiEvents::default();
    log.push_channel_notice(
        n::YOU_JOINED,
        "Mychan".into(),
        &ChannelNoticeTail::YouJoined {
            flags: 0,
            instance: 0,
            text: Some("Welcome".into()),
        },
    );
    assert_eq!(log.take_chat().len(), 2);
    log.push_channel_notice(
        n::VOICE_ENABLED,
        "Mychan".into(),
        &ChannelNoticeTail::Actor(ANN),
    );
    assert!(log.take_chat().is_empty(), "the voice flag prints nothing");
}
