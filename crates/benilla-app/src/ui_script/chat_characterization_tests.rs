//! The chat verbs' timing (#1392, batch 8): `DoEmote`, `RandomRoll`, `ConsoleExec`,
//! `OpeningCinematic`, a channel verb and a submitted line each act before their call returns, as
//! 12340's do; each verb's packet and line is read off the `login_full` tap and the observer.

use crossbeam_channel::Receiver;

use super::characterization_tests::{pin, Rig, Seen, OBJECT_TYPE_PLAYER};
use crate::net::ClientCommand;

/// Run `chunk` with the `World` lent, as a script call between frames runs, and what the observer
/// saw inside it.
fn lua(rig: &mut Rig, chunk: &str) -> Vec<Seen> {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(chunk)?;
        s.eval::<Vec<String>>("local t = CHARZ_LOG or {}; CHARZ_LOG = {}; return t")
    })
    .expect("a VM")
    .expect("the chunk runs")
    .iter()
    .map(|l| Seen::parse(l))
    .collect()
}

/// A short name for each command this file's verbs send, in the order sent; the rest are dropped.
fn sent(rx: &Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::TextEmote { target, .. } => Some(format!("emote at {target:#x}")),
            ClientCommand::RandomRoll { min, max } => Some(format!("roll {min} {max}")),
            ClientCommand::OpeningCinematic => Some("opening cinematic".into()),
            ClientCommand::PlayedTime { show } => Some(format!("played {show}")),
            ClientCommand::JoinChannel { name, .. } => Some(format!("join {name}")),
            ClientCommand::ChannelList { name } => Some(format!("list {name}")),
            ClientCommand::Chat { text, .. } => {
                Some(format!("say {}", String::from_utf8_lossy(&text)))
            }
            _ => None,
        })
        .collect()
}

/// The system lines among `seen`.
fn system_lines(seen: &[Seen]) -> Vec<String> {
    pin(seen, &["CHAT_MSG_SYSTEM"], &[])
}

/// `DoEmote("WAVE")` sends its `CMSG_TEXT_EMOTE` before it returns (`0x500980`, sent `0x500ab4`).
#[test]
fn do_emote_sends_its_text_emote() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    sent(&rx);
    lua(&mut rig, r#"DoEmote("WAVE")"#);
    assert_eq!(sent(&rx), ["emote at 0x0"], "sent inside the call");
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new(), "sent once");
}

/// `RandomRoll` sends its `MSG_RANDOM_ROLL` before it returns (`0x5166bb`); a roll of nothing, a
/// low bound over the high one and a high bound past a million send nothing (`0x516669`-`0x516687`).
#[test]
fn random_roll_sends_its_roll() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    sent(&rx);
    lua(
        &mut rig,
        r#"RandomRoll("1", "100") RandomRoll("0", "0") RandomRoll("7", "3") RandomRoll("1", "1000001")"#,
    );
    assert_eq!(sent(&rx), ["roll 1 100"], "sent inside the call");
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new(), "sent once");
}

/// `ConsoleExec` on a bare CVar name prints the CVar's line before it returns (`0x6082a9`).
#[test]
fn console_exec_prints_a_bare_cvars_line() {
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.take();
    let inside = system_lines(&lua(&mut rig, r#"ConsoleExec("autoDismount")"#));
    assert!(
        matches!(inside.as_slice(), [line] if line.starts_with(r#"CHAT_MSG_SYSTEM CVar "autoDismount" is "1""#)),
        "{inside:?}"
    );
    rig.run(2);
    assert_eq!(system_lines(&rig.take()), Vec::<String>::new(), "once");
}

/// `OpeningCinematic()` sends its empty `CMSG_OPENING_CINEMATIC` before it returns, once a call
/// (`0x5166f0`, sent `0x516727`).
#[test]
fn opening_cinematic_sends_its_ask() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    sent(&rx);
    lua(&mut rig, "OpeningCinematic() OpeningCinematic()");
    assert_eq!(sent(&rx), ["opening cinematic", "opening cinematic"]);
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new(), "sent once each");
}

/// A roll, a channel join and an emote each send inside their call, so the wire keeps the call
/// order (`0x5166bb`, `0x507a80`, `0x500ab4`).
#[test]
fn a_join_between_a_roll_and_an_emote() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    sent(&rx);
    lua(
        &mut rig,
        r#"RandomRoll("1", "100") JoinChannelByName("charzpin") DoEmote("WAVE")"#,
    );
    assert_eq!(sent(&rx), ["roll 1 100", "join charzpin", "emote at 0x0"]);
    rig.run(2);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// A line submitted with the `World` lent runs where it is submitted, in submit order; a probe's,
/// submitted with none lent, runs at the next apply of the waiting calls.
#[test]
fn a_submitted_line_runs_where_it_is_submitted() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    sent(&rx);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        for line in ["/played", ".gm on", "/chatlist charzpin"] {
            s.push_chat_input(line.into());
        }
    })
    .expect("a VM");
    assert_eq!(sent(&rx), ["played true", "say .gm on", "list charzpin"]);
    rig.app
        .world_mut()
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
        .push_chat_input("/played".into());
    assert_eq!(sent(&rx), Vec::<String>::new());
    rig.run(1);
    assert_eq!(sent(&rx), ["played true"]);
}

/// A dev instrument's `SlashCmdList` row (`/chattest`) prints its lines inside the row's call.
#[test]
fn a_dev_instruments_slash_row_prints_its_lines() {
    if !crate::run_mode::dev_affordances() {
        return;
    }
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.take();
    let inside = lua(&mut rig, r#"SlashCmdList["BENILLA_CHATTEST"]("")"#);
    assert!(
        !pin(&inside, &["CHAT_MSG_SAY"], &[]).is_empty(),
        "the battery's lines: {:?}",
        inside.iter().map(|s| s.event.clone()).collect::<Vec<_>>()
    );
}
