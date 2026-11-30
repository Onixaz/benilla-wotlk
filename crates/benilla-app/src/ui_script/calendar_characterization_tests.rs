//! Characterization of the calendar (#1284): its messages apply at the handler's step, its verbs
//! send inside their call, the names it reads are asked where 12340 asks them, and the calendar
//! outlives a `/reload` as 12340 keeps it.

use benilla_protocol::messages::{
    CalendarEventRow, CalendarInviteRef, CalendarPacket, CalendarSnapshot,
};
use benilla_protocol::SessionEvent;
use benilla_ui::script::WowTime;

use super::characterization_tests::{pin, Rig, OBJECT_TYPE_PLAYER};
use crate::net::ClientCommand;

/// A player the name cache has never seen.
const STRANGER: u64 = 0x42;

/// The commands sent from here on.
fn tap(rig: &mut Rig) -> crossbeam_channel::Receiver<ClientCommand> {
    let (tx, rx) = crossbeam_channel::unbounded();
    rig.app.insert_resource(crate::net::NetCommands(tx));
    rx
}

/// Evaluate `chunk` with the `World` lent, as a script call between frames.
fn eval(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk))
        .expect("a VM")
        .expect("the chunk runs")
}

/// The server's calendar: one unanswered invite from `STRANGER` to an event years ahead.
fn snapshot() -> CalendarSnapshot {
    let mut start = WowTime {
        hour: 20,
        minute: 0,
        ..WowTime::date(5, 10, 30)
    };
    start.add_days(0, true);
    let start = start.encode();
    CalendarSnapshot {
        invites: vec![CalendarInviteRef {
            event_id: 7,
            invite_id: 70,
            inviter: STRANGER,
            ..Default::default()
        }],
        events: vec![CalendarEventRow {
            event_id: 7,
            title: "Naxxramas".into(),
            start,
            flags: 0x1,
            texture: -1,
            creator: STRANGER,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// The game clock, which the minimap's minute feed pushes once the server's time lands: the 1st
/// of June 2026, noon.
fn seat_clock(rig: &mut Rig) {
    let mut now = WowTime {
        hour: 12,
        minute: 0,
        ..WowTime::date(5, 0, 26)
    };
    now.add_days(0, true);
    rig.app
        .world_mut()
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
        .set_calendar_clock(now);
}

/// `OpenCalendar()` (`0x5bd7e0`) sends `CMSG_CALENDAR_GET_CALENDAR` inside its call, once: the
/// opened latch keeps a second call from sending.
#[test]
fn open_calendar_sends_inside_its_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let rx = tap(&mut rig);
    eval(&mut rig, "OpenCalendar() return ''");
    let first: Vec<_> = rx.try_iter().collect();
    assert!(
        first.iter().any(|c| matches!(
            c,
            ClientCommand::Calendar(benilla_protocol::messages::CalendarCommand::GetCalendar)
        )),
        "sent in the call, before any frame: {first:?}"
    );
    eval(&mut rig, "OpenCalendar() return ''");
    assert!(
        !rx.try_iter()
            .any(|c| matches!(c, ClientCommand::Calendar(_))),
        "the second open sends nothing"
    );
}

/// `SMSG_CALENDAR_SEND_CALENDAR` (`0x5c29c0`) applies in its handler's step: the creator's name
/// record is asked at its row (`0x5c30af`) and `CALENDAR_UPDATE_PENDING_INVITES` fires for the
/// unanswered invite, which `CalendarGetNumPendingInvites` reads at once.
#[test]
fn the_snapshot_applies_and_asks_at_its_step() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    seat_clock(&mut rig);
    let rx = tap(&mut rig);
    rig.run(1);
    rig.take();
    let seen = rig.packets(
        vec![SessionEvent::Calendar(CalendarPacket::SendCalendar(
            Box::new(snapshot()),
        ))],
        2,
    );
    let order = pin(&seen, &["CALENDAR_UPDATE_PENDING_INVITES"], &[]);
    assert_eq!(order, vec!["CALENDAR_UPDATE_PENDING_INVITES"], "{seen:?}");
    assert!(
        rx.try_iter()
            .any(|c| matches!(c, ClientCommand::NameQuery { guid } if guid == STRANGER)),
        "the creator's name asked"
    );
    assert_eq!(
        eval(&mut rig, "return tostring(CalendarGetNumPendingInvites())"),
        "1"
    );
}

/// A creator already in the name cache reads at the call: `CalendarGetDayEvent`'s `invitedBy`
/// looks the record up when asked (`0x5b78d0`), and the snapshot asks nothing for it.
#[test]
fn a_cached_creator_reads_at_the_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    seat_clock(&mut rig);
    rig.app
        .world_mut()
        .resource_mut::<crate::names::NameCache>()
        .insert_player(STRANGER, "Stranger".into(), None);
    let rx = tap(&mut rig);
    rig.packets(
        vec![SessionEvent::Calendar(CalendarPacket::SendCalendar(
            Box::new(snapshot()),
        ))],
        2,
    );
    assert!(
        !rx.try_iter()
            .any(|c| matches!(c, ClientCommand::NameQuery { guid } if guid == STRANGER)),
        "a cached creator is not asked"
    );
    assert_eq!(
        eval(
            &mut rig,
            "CalendarSetAbsMonth(6, 2030) \
             return tostring((select(10, CalendarGetDayEvent(0, 11, 1))))"
        ),
        "Stranger"
    );
}

/// The calendar is the game's: after the snapshot and a `/reload`, the pending invite still
/// counts, with no new message.
#[test]
fn a_reload_keeps_the_calendar() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    seat_clock(&mut rig);
    rig.packets(
        vec![SessionEvent::Calendar(CalendarPacket::SendCalendar(
            Box::new(snapshot()),
        ))],
        2,
    );
    assert_eq!(
        eval(&mut rig, "return tostring(CalendarGetNumPendingInvites())"),
        "1"
    );
    rig.app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run("ReloadUI()")
        .unwrap();
    rig.run(4);
    assert_eq!(
        eval(&mut rig, "return tostring(CalendarGetNumPendingInvites())"),
        "1",
        "the reloaded UI reads the calendar the packet filled"
    );
}
