//! The guild event log (`0xc211e0`): the rows `MSG_GUILD_EVENT_LOG_QUERY` last answered
//! (`0x5ca6a0`) and its count of names still out (`0xc22ad0`). The handler fires
//! `GUILD_EVENT_LOG_UPDATE` at once when every name was cached; otherwise each missed name leaves
//! the log's name callback (`0x5ca460`), which fires it in the name answer's step once the count
//! reaches 0. `GetGuildEventInfo` peeks the names at the call (`0x5ccd90`).

use benilla_protocol::messages::GuildEventLogEntry;
use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::GuildEventRow;
use bevy::prelude::*;

use crate::net::NetHandlerApp;
use crate::ui_host::script::live::UiEvents;
use crate::units::names::{NameCache, NameKey, NameWait};
use benilla_session::net::NetCommands;

/// The log's 100 rows: the handler caps the count at 100 (`0x5ca6a0`).
const MAX_ROWS: usize = 100;

/// One row as the handler stores it (`0x5ca6a0`): the second player only for the kinds that carry
/// one, the rank only for a promotion or demotion, and the Unix second it happened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Row {
    kind: u8,
    player1: u64,
    player2: u64,
    rank: u8,
    time: u32,
}

/// The log and its pending-name count; its name callbacks (`0x5ca460`), one per missed name, wait
/// on the name records.
#[derive(Resource, Default)]
pub(crate) struct GuildEventLog {
    rows: Vec<Row>,
    /// `[0xc22ad0]`.
    pending: u32,
}

impl GuildEventLog {
    /// `MSG_GUILD_EVENT_LOG_QUERY`'s answer (`0x5ca6a0`): the old rows' callbacks cancelled, the
    /// rows written with each name looked up, a miss linking the callback and counting one more;
    /// whether the update fires at once (`0x5ca85c`).
    fn apply(
        &mut self,
        rows: Vec<GuildEventLogEntry>,
        now: u32,
        names: &NameCache,
        waits: Option<&mut crate::units::names::NameWaits>,
        commands: &NetCommands,
    ) -> bool {
        let mut waits = waits;
        if let Some(waits) = waits.as_deref_mut() {
            waits.cancel(|w| w == NameWait::GuildEventLog);
        }
        self.pending = 0;
        self.rows.clear();
        for e in rows.into_iter().take(MAX_ROWS) {
            self.look_up(e.player1, names, waits.as_deref_mut(), commands);
            // A join and a quit carry no second player.
            let player2 = if matches!(e.kind, 2 | 6) {
                0
            } else {
                e.player2
            };
            if player2 != 0 {
                self.look_up(player2, names, waits.as_deref_mut(), commands);
            }
            self.rows.push(Row {
                kind: e.kind,
                player1: e.player1,
                player2,
                rank: if matches!(e.kind, 3 | 4) { e.rank } else { 0 },
                time: now.wrapping_sub(e.age),
            });
        }
        self.pending == 0
    }

    /// The name record with the log's callback (`0x67d770`): a held name counts nothing; a miss
    /// asks and links the callback. Guid 0 has no record and links nothing, yet counts, so that
    /// answer's update never fires, as in 12340.
    fn look_up(
        &mut self,
        guid: u64,
        names: &NameCache,
        waits: Option<&mut crate::units::names::NameWaits>,
        commands: &NetCommands,
    ) {
        if guid != 0 && names.full_name_record(guid, commands).is_some() {
            return;
        }
        self.pending += 1;
        if guid != 0 {
            if let Some(waits) = waits {
                waits.wait(NameKey::Player(guid), NameWait::GuildEventLog);
            }
        }
    }

    /// One name callback: it fires the update when the count was already 0 or reaches 0 now
    /// (`0x5ca469`), named or denied alike.
    fn count_down(&mut self) -> bool {
        if self.pending == 0 {
            return true;
        }
        self.pending -= 1;
        self.pending == 0
    }

    /// The row count (`[0xc22acc]`).
    pub(crate) fn len(&self) -> u32 {
        self.rows.len() as u32
    }

    /// Row `index` as `GetGuildEventInfo` reads it, the names peeked with no ask (`0x5ccd90`).
    pub(crate) fn row(&self, index: u32, names: Option<&NameCache>) -> Option<GuildEventRow> {
        let row = self.rows.get(index as usize)?;
        let name = |guid: u64| names.and_then(|n| n.peek(guid)).map(str::to_string);
        Some(GuildEventRow {
            kind: row.kind,
            player1: name(row.player1),
            player2: name(row.player2),
            rank: row.rank,
            time: row.time,
        })
    }
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<GuildEventLog>()
        .net_handler(SessionEventKind::GuildEventLog, on_log)
        .net_handler(SessionEventKind::Disconnected, on_session_end);
}

fn on_log(
    In(ev): In<SessionEvent>,
    mut log: ResMut<GuildEventLog>,
    names: Res<NameCache>,
    mut waits: Option<ResMut<crate::units::names::NameWaits>>,
    commands: Res<NetCommands>,
    mut ui: ResMut<UiEvents>,
) {
    if let SessionEvent::GuildEventLog(rows) = ev {
        debug!("guild: event log, {} row(s)", rows.len());
        if log.apply(
            rows,
            benilla_ui::civil::unix_seconds() as u32,
            &names,
            waits.as_deref_mut(),
            &commands,
        ) {
            ui.fire("GUILD_EVENT_LOG_UPDATE", Vec::new());
        }
    }
}

/// One of the log's callbacks at its turn on a name record, named or denied (`0x5ca460`).
pub(crate) fn name_callback(world: &mut World) {
    let fire = world
        .get_resource_mut::<GuildEventLog>()
        .is_some_and(|mut log| log.count_down());
    if fire {
        crate::ui_host::script::safe_world::raise(world, "GUILD_EVENT_LOG_UPDATE", Vec::new());
    }
}

fn on_session_end(
    In(_): In<SessionEvent>,
    mut log: ResMut<GuildEventLog>,
    mut waits: Option<ResMut<crate::units::names::NameWaits>>,
) {
    *log = GuildEventLog::default();
    if let Some(waits) = waits.as_deref_mut() {
        waits.cancel(|w| w == NameWait::GuildEventLog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: u8, player1: u64, player2: u64, age: u32) -> GuildEventLogEntry {
        GuildEventLogEntry {
            kind,
            player1,
            player2,
            rank: 2,
            age,
        }
    }

    /// `guid`'s record answered: the log's callbacks on it, the updates they fire.
    fn land(
        log: &mut GuildEventLog,
        waits: &mut crate::units::names::NameWaits,
        guid: u64,
    ) -> usize {
        waits
            .take(NameKey::Player(guid))
            .into_iter()
            .filter(|&w| w == NameWait::GuildEventLog && log.count_down())
            .count()
    }

    fn net() -> (
        NetCommands,
        crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
    ) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (NetCommands(tx), rx)
    }

    #[test]
    fn a_row_happened_its_age_before_arrival_and_keeps_what_its_kind_carries() {
        let (commands, _rx) = net();
        let mut names = NameCache::default();
        let mut waits = crate::units::names::NameWaits::default();
        names.insert_player(1, "Alice".into(), None);
        names.insert_player(2, "Bob".into(), None);
        let mut log = GuildEventLog::default();
        assert!(
            log.apply(
                vec![row(3, 1, 2, 60), row(2, 2, 1, 3600)],
                10_000,
                &names,
                Some(&mut waits),
                &commands
            ),
            "every name cached: the update fires in the handler"
        );
        let a = log.row(0, Some(&names)).unwrap();
        assert_eq!((a.time, a.rank), (9_940, 2));
        assert_eq!(a.player2.as_deref(), Some("Bob"));
        let b = log.row(1, Some(&names)).unwrap();
        assert_eq!(b.time, 6_400);
        assert_eq!(
            (b.player2, b.rank),
            (None, 0),
            "a join has no second player"
        );
    }

    #[test]
    fn the_update_waits_for_every_name_and_each_link_counts() {
        let (commands, rx) = net();
        let names = NameCache::default();
        let mut waits = crate::units::names::NameWaits::default();
        let mut log = GuildEventLog::default();
        // Alice twice: two links on one guid, both counted.
        assert!(!log.apply(
            vec![row(1, 1, 2, 0), row(5, 1, 0, 0)],
            0,
            &names,
            Some(&mut waits),
            &commands
        ));
        assert_eq!(log.pending, 3);
        assert!(rx.try_iter().count() >= 2, "each missed name asked");
        assert_eq!(land(&mut log, &mut waits, 2), 0, "Bob's one link: 2 left");
        assert_eq!(
            land(&mut log, &mut waits, 1),
            1,
            "Alice's two links: the second reaches 0"
        );
        assert_eq!(land(&mut log, &mut waits, 1), 0, "nothing linked any more");
    }

    #[test]
    fn a_new_answer_cancels_the_old_links() {
        let (commands, _rx) = net();
        let mut names = NameCache::default();
        let mut waits = crate::units::names::NameWaits::default();
        let mut log = GuildEventLog::default();
        assert!(!log.apply(
            vec![row(1, 1, 2, 0)],
            0,
            &names,
            Some(&mut waits),
            &commands
        ));
        names.insert_player(3, "Cara".into(), None);
        assert!(log.apply(
            vec![row(2, 3, 0, 0)],
            0,
            &names,
            Some(&mut waits),
            &commands
        ));
        assert_eq!(
            land(&mut log, &mut waits, 1),
            0,
            "the old row's link went with it"
        );
    }

    #[test]
    fn a_zero_first_player_counts_with_no_link() {
        let (commands, _rx) = net();
        let names = NameCache::default();
        let mut waits = crate::units::names::NameWaits::default();
        let mut log = GuildEventLog::default();
        assert!(!log.apply(
            vec![row(2, 0, 0, 0)],
            0,
            &names,
            Some(&mut waits),
            &commands
        ));
        assert_eq!((log.pending, waits.waiting().len()), (1, 0));
    }
}
