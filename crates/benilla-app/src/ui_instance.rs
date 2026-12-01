//! The instance packets the 12340 client handles itself: the lockout lines it composes from `GlobalStrings.lua` and hands to chat as `CHAT_MSG_SYSTEM`, the raid welcome it signals as `RAID_INSTANCE_WELCOME`, the instance lock clock behind the `INSTANCE_LOCK` dialog, the encounter's boss slots behind `bossN`, and the bookkeeping behind `CanShowResetInstances()`. The handlers are exclusive: each line is added and each event raised at its step with the `World` lent, and the verbs read [`InstanceLive`] at the call.
//!
//! Deviation: walking out of a resettable instance ourselves also counts as holding a bind
//! ([`InstanceState::saw_own_dungeon`]), because AzerothCore never sends
//! `SMSG_UPDATE_INSTANCE_OWNERSHIP`, so the server alone would never offer the reset.

use std::time::{Duration, Instant};

use benilla_protocol::messages::{
    EncounterUnitUpdate, InstanceLockWarning, InstanceResetFailure, RaidInstanceMessage,
    RaidInstanceWarning,
};
use benilla_ui::script::{InstanceLock, MapRecordView, ScriptValue, UiScript};
use bevy::prelude::*;

/// `CanShowResetInstances()`'s window, 25 hours: `cmp eax, 0x15f90` against `time(0)` minus when we
/// left, signed, so the boundary is inclusive (`0x51959e`).
const RESET_OFFER_WINDOW_SECS: u64 = 90_000;

/// The encounter's boss slots, the fixed array `0x5ed7b0` sizes on the first engage.
pub(crate) const BOSS_SLOTS: usize = 16;

/// `bossN` for every slot, in slot order.
pub(crate) const BOSS_TOKENS: [&str; BOSS_SLOTS] = [
    "boss1", "boss2", "boss3", "boss4", "boss5", "boss6", "boss7", "boss8", "boss9", "boss10",
    "boss11", "boss12", "boss13", "boss14", "boss15", "boss16",
];

/// The lockout bookkeeping (`[0xbd0884]`-`[0xbd088c]`) and the instance lock clock (`[0xbd0858]`-`[0xbd0860]`), the game UI's globals the verbs read at the call, kept across a logout as the reference's are.
#[derive(Resource)]
pub(crate) struct InstanceState {
    /// "do you hold any bind", `SMSG_UPDATE_INSTANCE_OWNERSHIP` (`0x513b0b`).
    owns_saved: bool,
    /// benilla's half of the same term: we watched the player walk out of a resettable instance.
    /// Raised by [`LatchWriter::WorldEntry`], cleared by a reset and at logout.
    saw_own_dungeon: bool,
    /// The `Map.dbc` id of the last resettable instance left (`[0xbd0888]`).
    last_instance: Option<u32>,
    /// When [`Self::last_instance`] was recorded, in seconds (`[0xbd0884]`). Deviation: seconds on a monotonic clock ([`Self::now_secs`]), not `time(0)`, as it cannot run backwards.
    last_instance_at: u64,
    /// The map the game UI stands on (`[0xbd088c]`), written only by the load's latch (`0x519627`).
    ui_map: Option<u32>,
    /// The instance lock clock (`[0xbd0858]`-`[0xbd0860]`).
    lock: LockClock,
    /// The anchor of [`Self::now_secs`].
    epoch: Instant,
}

impl Default for InstanceState {
    fn default() -> Self {
        Self {
            owns_saved: false,
            saw_own_dungeon: false,
            last_instance: None,
            last_instance_at: 0,
            ui_map: None,
            lock: LockClock::default(),
            epoch: Instant::now(),
        }
    }
}

/// How a line names its map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineMap {
    /// No `%s` (`INSTANCE_SAVED`, `RESET_FAILED_NOTIFY`).
    None,
    /// The `Map.dbc` name, else the id in decimal (`0x50cda0`).
    Name(u32),
    /// The name with its `MapDifficulty.dbc` difficulty (`0x4fe070`), "" with no map row.
    WithDifficulty(u32, u32),
}

/// One lockout line as the reference holds it between the template lookup and its formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LockoutLine {
    /// The `GlobalStrings.lua` token, looked up with no ordinal (`push -1`).
    token: &'static str,
    /// The map that fills `%s`.
    map: LineMap,
    /// The `%d` fills, after the name.
    numbers: Vec<i64>,
    /// The `"(Debug-Only Lock Notice) %s"` wrapper, `SMSG_INSTANCE_SAVE_CREATED`'s flag-1 arm.
    debug_notice: bool,
}

impl LockoutLine {
    fn plain(token: &'static str, map: LineMap) -> Self {
        Self {
            token,
            map,
            numbers: Vec::new(),
            debug_notice: false,
        }
    }
}

/// The instance lock clock (`0x513b20`): a deadline, the encounters done, and whether it extends.
#[derive(Debug, Default)]
struct LockClock {
    deadline: Option<Instant>,
    completed_mask: u32,
    extending: bool,
}

impl LockClock {
    /// `0x513b20`: a positive `ms` (as `i32`) arms and signals `INSTANCE_LOCK_START`, any other
    /// clears and signals `INSTANCE_LOCK_STOP`.
    fn set(&mut self, warning: InstanceLockWarning, now: Instant) -> &'static str {
        if warning.ms as i32 <= 0 {
            *self = Self::default();
            "INSTANCE_LOCK_STOP"
        } else {
            *self = Self {
                deadline: Some(now + Duration::from_millis(u64::from(warning.ms))),
                completed_mask: warning.completed_mask,
                extending: warning.extending,
            };
            "INSTANCE_LOCK_START"
        }
    }

    /// `0x513b90`: the clock as the verbs read it, all zero once the deadline has passed.
    fn read(&self, now: Instant) -> InstanceLock {
        match self.deadline.filter(|&d| d > now) {
            Some(d) => InstanceLock {
                running: true,
                secs: u32::try_from((d - now).as_millis() / 1000).unwrap_or(u32::MAX),
                completed_mask: self.completed_mask,
                extending: self.extending,
            },
            None => InstanceLock::default(),
        }
    }
}

/// Which of the last-instance latch's two writers is speaking. The reference does not care;
/// benilla does, as only the world entry is first-hand evidence of a bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LatchWriter {
    /// The map-load path: we just walked out of this map.
    WorldEntry,
    /// `SMSG_UPDATE_LAST_INSTANCE`: the server's word.
    Packet,
}

/// The two map facts the latch and the reset gate read, at the current dungeon difficulty.
pub(crate) struct MapFacts<'a> {
    /// The map has a `Map.dbc` row.
    pub(crate) known: &'a dyn Fn(u32) -> bool,
    /// A dungeon or raid (`InstanceType` 1 or 2) that resets on leaving: the difficulty is past 3
    /// or its `MapDifficulty.dbc` row has no `RaidDuration` (`0x634a80`).
    pub(crate) resettable: &'a dyn Fn(u32) -> bool,
}

impl InstanceState {
    /// Seconds on the monotonic clock the latch stamps and the reset verb reads (`0x5194e0`'s `time(0)`).
    pub(crate) fn now_secs(&self) -> u64 {
        self.epoch.elapsed().as_secs()
    }

    /// The map the game UI stands on (`[0xbd088c]`), `None` before the first load.
    pub(crate) fn ui_map(&self) -> Option<u32> {
        self.ui_map
    }

    /// The load's latch (`0x4d776a` -> `0x5195c0`): the map left latched when resettable, then the new map written (`0x519627`), a same map skipped (`0x5195cd`).
    pub(crate) fn load_map(&mut self, map: u32, resettable_left: bool, writer: LatchWriter) {
        if self.ui_map == Some(map) {
            return;
        }
        if let Some(left) = self.ui_map {
            let now = self.now_secs();
            self.note_last_instance(left, Some(map), resettable_left, now, writer);
        }
        self.ui_map = Some(map);
    }

    /// A UI load zeroes the lock clock (`0x52aa0e`-`0x52aa1a`), with no event.
    pub(crate) fn reset_at_ui_load(&mut self) {
        self.lock = LockClock::default();
    }

    /// `SMSG_UPDATE_INSTANCE_OWNERSHIP`: one store, no line.
    pub(crate) fn set_ownership(&mut self, owns: bool) {
        self.owns_saved = owns;
    }

    /// The latch (`0x5195c0`): record `map` as the instance just left when it is resettable and
    /// not the map we stand on, tested first (`cmp esi,edi; je`).
    pub(crate) fn note_last_instance(
        &mut self,
        map: u32,
        current_map: Option<u32>,
        resettable: bool,
        now_secs: u64,
        writer: LatchWriter,
    ) {
        if current_map == Some(map) || !resettable {
            return;
        }
        self.last_instance = Some(map);
        self.last_instance_at = now_secs;
        // Walking out of one proves the bind the server took on entry.
        if writer == LatchWriter::WorldEntry {
            self.saw_own_dungeon = true;
        }
    }

    /// `SMSG_INSTANCE_RESET`, before the body is read (`0x5138a0`): any reset clears the offer.
    pub(crate) fn clear_last_instance(&mut self) {
        self.last_instance = None;
        self.last_instance_at = 0;
        // The witness goes with the reset; the reference's bind term is the server's to retract.
        self.forget_witness();
    }

    /// Drop benilla's half of the bind term, the one piece of state no server corrects.
    pub(crate) fn forget_witness(&mut self) {
        self.saw_own_dungeon = false;
    }

    /// `CanShowResetInstances()` (`0x5194e0`), its terms in the reference's order:
    ///
    /// 1. a bind held, or [`InstanceState::saw_own_dungeon`];
    /// 2. not standing in a resettable instance;
    /// 3. the last instance left has a `Map.dbc` row;
    /// 4. it is resettable;
    /// 5. left no more than [`RESET_OFFER_WINDOW_SECS`] ago.
    ///
    /// Deviation: term 4 tests the last instance, where the reference reads the current map's
    /// record a second time (`0x519567`), which contradicts term 2 and keeps its row from ever
    /// showing.
    pub(crate) fn can_reset(&self, current_map: Option<u32>, facts: &MapFacts, now: u64) -> bool {
        if !self.owns_saved && !self.saw_own_dungeon {
            return false;
        }
        if current_map.is_some_and(facts.resettable) {
            return false;
        }
        let Some(last) = self.last_instance.filter(|&m| (facts.known)(m)) else {
            return false;
        };
        if !(facts.resettable)(last) {
            return false;
        }
        now.saturating_sub(self.last_instance_at) <= RESET_OFFER_WINDOW_SECS
    }
}

/// One encounter slot (`0x5ed7b0`): a unit, its priority and its place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct EncounterSlot {
    guid: u64,
    priority: u8,
    index: u8,
}

/// The encounter's boss slots (`[0xc242f8]`), which `bossN` reads (`0x5ed710`): empty, or
/// [`BOSS_SLOTS`] slots once a unit engages, the held ones sorted first.
#[derive(Resource, Debug, Default)]
pub(crate) struct EncounterUnits {
    slots: Vec<EncounterSlot>,
    /// `INSTANCE_ENCOUNTER_ENGAGE_UNIT`s owed, fired by the unit feed after it pushes `bossN`.
    signals: u32,
}

impl EncounterUnits {
    /// `bossN`'s guid for 0-based `row`, 0 past the slots or on an empty one.
    pub(crate) fn boss(&self, row: usize) -> u64 {
        self.slots.get(row).map_or(0, |s| s.guid)
    }

    /// Every slot's guid, 0 for an empty one; none before the first engage.
    pub(crate) fn guids(&self) -> impl Iterator<Item = u64> + '_ {
        self.slots.iter().map(|s| s.guid)
    }

    /// The signals owed, taken; a zero count leaves change detection alone.
    pub(crate) fn take_signals(this: &mut ResMut<Self>) -> u32 {
        if this.signals == 0 {
            return 0;
        }
        std::mem::take(&mut this.signals)
    }

    /// One `SMSG_UPDATE_INSTANCE_ENCOUNTER_UNIT` (`0x5eddd0`). The timers and objectives are kept
    /// by the reference and read by nothing, so they are dropped here.
    pub(crate) fn apply(&mut self, update: EncounterUnitUpdate) {
        use EncounterUnitUpdate as U;
        match update {
            U::Engage { guid, priority } => self.engage(guid, priority),
            U::Disengage { guid } => self.disengage(guid),
            U::Priority { guid, priority } => {
                if let Some(slot) = self.slots.iter_mut().find(|s| s.guid == guid) {
                    slot.priority = priority;
                    self.sort();
                    self.signals += 1;
                }
            }
            U::Resort => {
                self.sort();
                self.signals += 1;
            }
            U::Timer { .. }
            | U::EnableObjective { .. }
            | U::UpdateObjective { .. }
            | U::DisableObjective { .. }
            | U::Unknown(_) => {}
        }
    }

    /// `0x5ed7b0`: a held unit is ignored; else the slots are made on first use and the unit takes
    /// the first empty one, at its own index.
    fn engage(&mut self, guid: u64, priority: u8) {
        if self.slots.iter().any(|s| s.guid == guid) {
            return;
        }
        if self.slots.len() < BOSS_SLOTS {
            self.slots = vec![EncounterSlot::default(); BOSS_SLOTS];
        }
        if let Some((i, slot)) = self.slots.iter_mut().enumerate().find(|(_, s)| s.guid == 0) {
            *slot = EncounterSlot {
                guid,
                priority,
                index: i as u8,
            };
        }
        self.sort();
        self.signals += 1;
    }

    /// `0x5ed870`: a held unit's slot is emptied; with the first slot then empty, the slots go.
    fn disengage(&mut self, guid: u64) {
        let Some(slot) = self.slots.iter_mut().find(|s| s.guid == guid) else {
            return;
        };
        *slot = EncounterSlot::default();
        self.sort();
        self.signals += 1;
        if self.slots.first().is_some_and(|s| s.guid == 0) {
            self.slots.clear();
        }
    }

    /// `0x5ed750`: held slots first, by priority then index (`0x5ed590`), then each held slot's
    /// index renumbered to its place.
    fn sort(&mut self) {
        self.slots
            .sort_by_key(|s| (s.guid == 0, s.priority, s.index));
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if slot.guid != 0 {
                slot.index = i as u8;
            }
        }
    }

    /// The world leave (`0x5edb10`): the slots go, unsignalled.
    fn clear(&mut self) {
        self.slots.clear();
        self.signals = 0;
    }
}

/// One queued line's text: the template, the `%s` and `%d` fills, then the debug wrapper; `None`
/// for a token the player's `GlobalStrings.lua` leaves empty.
fn lockout_text(line: &LockoutLine, map_name: Option<&str>, template: &str) -> Option<String> {
    let mut args: Vec<benilla_ui::strings::Arg<'_>> = Vec::new();
    args.extend(map_name.map(benilla_ui::strings::Arg::S));
    args.extend(line.numbers.iter().map(|n| benilla_ui::strings::Arg::D(*n)));
    let text = benilla_ui::strings::fill(template, &args);
    if text.is_empty() {
        return None;
    }
    Some(if line.debug_notice {
        format!("{DEBUG_LOCK_NOTICE_PREFIX}{text}")
    } else {
        text
    })
}

/// The reference's `"(Debug-Only Lock Notice) %s"`, a literal in the binary, not a GlobalString.
const DEBUG_LOCK_NOTICE_PREFIX: &str = "(Debug-Only Lock Notice) ";

/// A template's `%s`: the `Map.dbc` name, or the id in decimal when there is no row.
fn map_name(map: u32, catalog: Option<&benilla_assets::MapCatalogRes>) -> String {
    catalog
        .and_then(|c| c.0.name(map))
        .filter(|n| !n.is_empty())
        .map_or_else(|| map.to_string(), str::to_string)
}

/// `0x4fe070`: the map's name, as `DUNGEON_NAME_WITH_DIFFICULTY` with its `MapDifficulty.dbc`
/// difficulty's text when the row names one; "" with no map row.
fn map_name_with_difficulty(
    map: u32,
    difficulty: u32,
    catalog: Option<&benilla_assets::MapCatalogRes>,
    difficulties: Option<&crate::ui_transfer::MapDifficulties>,
    text: &dyn Fn(&str) -> String,
) -> String {
    let Some(name) = catalog.and_then(|c| c.0.name(map)) else {
        return String::new();
    };
    let row = difficulties
        .and_then(|d| benilla_formats::find_map_difficulty(&d.0, map as i32, difficulty as i32));
    match row.filter(|r| !r.difficulty_string.is_empty()) {
        Some(r) => benilla_ui::strings::fill(
            &text("DUNGEON_NAME_WITH_DIFFICULTY"),
            &[
                benilla_ui::strings::Arg::S(name),
                benilla_ui::strings::Arg::S(&text(&r.difficulty_string)),
            ],
        ),
        None => name.to_string(),
    }
}

/// The line for one `SMSG_RAID_INSTANCE_MESSAGE` (`0x50ca80`), `None` for the welcome, an event,
/// and for a type the jump table drops. The counts divide signed, truncating.
fn raid_instance_line(message: &RaidInstanceMessage) -> Option<LockoutLine> {
    let warning = RaidInstanceWarning::from_wire(message.message_type)?;
    let token = warning.token()?;
    let numbers = match warning {
        RaidInstanceWarning::Hours => vec![i64::from(message.seconds / 3_600)],
        RaidInstanceWarning::Minutes | RaidInstanceWarning::MinutesSoon => {
            vec![i64::from(message.seconds / 60)]
        }
        _ => Vec::new(),
    };
    Some(LockoutLine {
        token,
        map: LineMap::WithDifficulty(message.map, message.difficulty),
        numbers,
        debug_notice: false,
    })
}

/// One instance raise a login burst brings before the in-game UI is up, as its handler took it.
#[derive(Debug)]
enum HeldRaise {
    /// `SMSG_RAID_INSTANCE_MESSAGE`: the welcome or a countdown line.
    Message(RaidInstanceMessage),
    /// The lock clock's write and its event, with the packet's arrival.
    Lock(InstanceLockWarning, Instant),
    /// Any other lockout line.
    Line(LockoutLine),
}

/// The login's instance raises held for its in-game UI (#1444), in arrival order, each tagged whether it came after our create; gone when the UI loads before `CMSG_PLAYER_LOGIN` (`0x4db95a`).
#[derive(Resource, Default)]
pub(crate) struct PreUiRaises(Vec<(HeldRaise, bool)>);

/// Whether no in-game UI is up to take a raise.
fn ui_not_loaded(world: &World) -> bool {
    !crate::ui_script::ingame_ui_up_in(world)
}

/// Keep `raise` for [`fire_held_raises`] while a character's login is underway; outside one there is no UI to come.
fn hold(world: &mut World, raise: HeldRaise) {
    if world
        .get_resource::<crate::net::SelfGuid>()
        .is_none_or(|g| g.0.is_none())
    {
        debug!("ui_instance: no login to hold for: {raise:?}");
        return;
    }
    let after_create = world
        .query_filtered::<(), With<crate::net::SelfPlayer>>()
        .iter(world)
        .next()
        .is_some();
    debug!("ui_instance: held for the in-game UI (after our create: {after_create}): {raise:?}");
    world
        .get_resource_or_init::<PreUiRaises>()
        .0
        .push((raise, after_create));
}

/// Fire the held raises of one side of our create in arrival order, each through its handler's step: those before it ahead of the UI's world entry (`0x6e8186` -> `0x528010`), the rest after it; the lock clock is written again, as the UI load zeroed it (`0x52aa0e`).
pub(crate) fn fire_held_raises(world: &mut World, after_create: bool) {
    let Some(mut held) = world.get_resource_mut::<PreUiRaises>() else {
        return;
    };
    let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut held.0)
        .into_iter()
        .partition(|(_, after)| *after == after_create);
    if later.is_empty() {
        world.remove_resource::<PreUiRaises>();
    } else {
        held.0 = later;
    }
    for (raise, _) in now {
        match raise {
            HeldRaise::Message(message) => net::raid_instance_message(world, message),
            HeldRaise::Lock(warning, at) => net::instance_lock_warning(world, warning, at),
            HeldRaise::Line(line) => show_line(world, line),
        }
    }
}

/// Drop the held raises: the login ended before its UI loaded.
pub(crate) fn drop_held_raises(world: &mut World) {
    world.remove_resource::<PreUiRaises>();
}

/// Fire `event` into the VM with the `World` lent, at the caller's step (`0x81b530`).
fn fire(world: &mut World, event: &'static str, args: Vec<ScriptValue>) {
    crate::ui_script::live::with_live_world(world, |script| script.fire_event(event, args));
}

/// One lockout line's text off the VM's `GlobalStrings.lua` and the map tables, as the handler composes it (`0x819d40`, `0x50cda0`, `0x4fe070`); `None` with no VM or an empty template.
fn line_text(world: &World, line: &LockoutLine) -> Option<String> {
    let script = world.get_non_send_resource::<UiScript>()?;
    let maps = world.get_resource::<benilla_assets::MapCatalogRes>();
    let difficulties = world.get_resource::<crate::ui_transfer::MapDifficulties>();
    let text = |token: &str| script.engine_text(token);
    let name = match line.map {
        LineMap::None => None,
        LineMap::Name(m) => Some(map_name(m, maps)),
        LineMap::WithDifficulty(m, d) => {
            Some(map_name_with_difficulty(m, d, maps, difficulties, &text))
        }
    };
    lockout_text(line, name.as_deref(), &text(line.token))
}

/// Add `line` as `CHAT_MSG_SYSTEM` at the handler's step (`0x509dd0`).
fn show_line(world: &mut World, line: LockoutLine) {
    if ui_not_loaded(world) {
        return hold(world, HeldRaise::Line(line));
    }
    match line_text(world, &line) {
        Some(text) => {
            debug!("ui_instance: {} -> {text:?}", line.token);
            crate::ui_chat::add_chat_line_now(world, 0, text);
        }
        None => debug!("ui_instance: {} resolves to nothing — no line", line.token),
    }
}

/// The instance packet handlers, exclusive: each writes, adds its line and raises its event at its step, as 12340's handlers do.
pub(crate) mod net {
    use super::*;

    use benilla_protocol::messages::InstanceResetFailed;
    use benilla_protocol::{SessionEvent, SessionEventKind};

    use crate::net::NetHandlerApp;

    pub(super) fn register(app: &mut App) {
        use SessionEventKind as K;
        app.net_handler(K::RaidInstanceMessage, on_packet)
            .net_handler(K::InstanceSaveCreated, on_packet)
            .net_handler(K::InstanceReset, on_packet)
            .net_handler(K::InstanceResetFailed, on_packet)
            .net_handler(K::ResetFailedNotify, on_packet)
            .net_handler(K::InstanceLockWarning, on_packet)
            .net_handler(K::UpdateLastInstance, on_packet)
            .net_handler(K::UpdateInstanceOwnership, on_packet)
            .net_handler(K::EncounterUnit, on_encounter_unit);
    }

    fn on_packet(In(ev): In<SessionEvent>, world: &mut World) {
        match ev {
            SessionEvent::RaidInstanceMessage { message } => raid_instance_message(world, message),
            SessionEvent::InstanceSaveCreated { flag } => instance_save_created(world, flag),
            SessionEvent::InstanceReset { map } => instance_reset(world, map),
            SessionEvent::InstanceResetFailed { failure } => instance_reset_failed(world, failure),
            SessionEvent::ResetFailedNotify => reset_failed_notify(world),
            SessionEvent::InstanceLockWarning { warning } => {
                debug!("ui_instance: lock warning {warning:?}");
                instance_lock_warning(world, warning, Instant::now())
            }
            SessionEvent::UpdateLastInstance { map } => update_last_instance(world, map),
            SessionEvent::UpdateInstanceOwnership { owns } => {
                update_instance_ownership(world, owns)
            }
            _ => {}
        }
    }

    fn on_encounter_unit(In(ev): In<SessionEvent>, mut units: ResMut<EncounterUnits>) {
        if let SessionEvent::EncounterUnit { update } = ev {
            debug!("ui_instance: encounter unit {update:?}");
            units.apply(update);
        }
    }

    /// `SMSG_RAID_INSTANCE_MESSAGE` (`0x50ca80`): a countdown or expiry line, or the welcome event (`0x50cc44`), each raised in the handler.
    pub(crate) fn raid_instance_message(world: &mut World, message: RaidInstanceMessage) {
        if ui_not_loaded(world) {
            return hold(world, HeldRaise::Message(message));
        }
        if let Some((locked, extended)) = message.welcome {
            let name = world.get_non_send_resource::<UiScript>().map(|script| {
                map_name_with_difficulty(
                    message.map,
                    message.difficulty,
                    world.get_resource::<benilla_assets::MapCatalogRes>(),
                    world.get_resource::<crate::ui_transfer::MapDifficulties>(),
                    &|token: &str| script.engine_text(token),
                )
            });
            let Some(name) = name else { return };
            debug!(
                "ui_instance: RAID_INSTANCE_WELCOME {name:?} {} {locked} {extended}",
                message.seconds
            );
            fire(
                world,
                "RAID_INSTANCE_WELCOME",
                vec![
                    ScriptValue::Str(name),
                    ScriptValue::Int(i64::from(message.seconds)),
                    ScriptValue::Int(i64::from(locked)),
                    ScriptValue::Int(i64::from(extended)),
                ],
            );
            return;
        }
        match raid_instance_line(&message) {
            Some(line) => show_line(world, line),
            None => debug!(
                "ui_instance: SMSG_RAID_INSTANCE_MESSAGE type {} has no arm — silent, as the \
                 reference's jump table is",
                message.message_type
            ),
        }
    }

    /// `SMSG_INSTANCE_RESET` (`0x50ccd0`): clear the latch before the body is read (`0x50ccd9`), then add `INSTANCE_RESET_SUCCESS`.
    pub(crate) fn instance_reset(world: &mut World, map: u32) {
        if let Some(mut state) = world.get_resource_mut::<InstanceState>() {
            state.clear_last_instance();
        }
        show_line(
            world,
            LockoutLine::plain("INSTANCE_RESET_SUCCESS", LineMap::Name(map)),
        );
    }

    /// `SMSG_INSTANCE_RESET_FAILED` (`0x50cda0`): one of three refusals. Deviation: reason 3 and
    /// up prints nothing, where the reference prints an uninitialized stack buffer.
    pub(crate) fn instance_reset_failed(world: &mut World, failure: InstanceResetFailed) {
        match InstanceResetFailure::from_wire(failure.reason) {
            Some(reason) => show_line(
                world,
                LockoutLine::plain(reason.token(), LineMap::Name(failure.map)),
            ),
            None => debug!(
                "ui_instance: SMSG_INSTANCE_RESET_FAILED reason {} has no line",
                failure.reason
            ),
        }
    }

    /// `SMSG_RESET_FAILED_NOTIFY` (`0x50cee0`): `RESET_FAILED_NOTIFY`, the body unread.
    pub(crate) fn reset_failed_notify(world: &mut World) {
        show_line(
            world,
            LockoutLine::plain("RESET_FAILED_NOTIFY", LineMap::None),
        );
    }

    /// `SMSG_INSTANCE_LOCK_WARNING_QUERY` (`0x6e2e90` -> `0x513b20`): the lock clock written, then its event.
    pub(crate) fn instance_lock_warning(
        world: &mut World,
        warning: InstanceLockWarning,
        now: Instant,
    ) {
        let Some(mut state) = world.get_resource_mut::<InstanceState>() else {
            return;
        };
        let event = state.lock.set(warning, now);
        if ui_not_loaded(world) {
            return hold(world, HeldRaise::Lock(warning, now));
        }
        fire(world, event, Vec::new());
    }

    /// `SMSG_UPDATE_LAST_INSTANCE` (`0x4fe100`): a map with a `Map.dbc` row goes through the latch against the object manager's map (`0x4fe13e` -> `0x4d37e0`), at the handler (`0x4fe149`); in a port's batch still the map being left (`0x403dcb`, `0x6334f0`).
    pub(crate) fn update_last_instance(world: &mut World, map: u32) {
        let here = world
            .get_resource::<crate::net::LoadedMap>()
            .and_then(|m| m.0);
        let (known, resettable) = {
            let inputs = MapTables::of(world);
            (inputs.known(map), inputs.resettable(map))
        };
        if !known {
            return;
        }
        if let Some(mut state) = world.get_resource_mut::<InstanceState>() {
            let now = state.now_secs();
            state.note_last_instance(map, here, resettable, now, LatchWriter::Packet);
        }
    }

    /// `SMSG_UPDATE_INSTANCE_OWNERSHIP` (`0x4fb990`): one store, no line.
    pub(crate) fn update_instance_ownership(world: &mut World, owns: bool) {
        if let Some(mut state) = world.get_resource_mut::<InstanceState>() {
            state.set_ownership(owns);
        }
    }

    /// `SMSG_INSTANCE_SAVE_CREATED` (`0x52bb10`): flag 0 stops the lock clock (`0x52bb54`) and then adds `INSTANCE_SAVED`; flag 1 adds it wrapped. Deviation: flag 2 and up prints nothing, where the reference prints an uninitialized stack buffer.
    pub(crate) fn instance_save_created(world: &mut World, flag: u32) {
        let debug_notice = match flag {
            0 => {
                let stop = InstanceLockWarning {
                    ms: 0,
                    completed_mask: 0,
                    extending: false,
                };
                instance_lock_warning(world, stop, Instant::now());
                false
            }
            1 => true,
            other => {
                debug!("ui_instance: SMSG_INSTANCE_SAVE_CREATED flag {other} has no arm — no line");
                return;
            }
        };
        show_line(
            world,
            LockoutLine {
                debug_notice,
                ..LockoutLine::plain("INSTANCE_SAVED", LineMap::None)
            },
        );
    }
}

/// Whether `map` is resettable at the current dungeon difficulty (`0x5195f1`-`0x519616`).
fn resettable(
    map: u32,
    maps: Option<&benilla_assets::MapCatalogRes>,
    difficulties: Option<&crate::ui_transfer::MapDifficulties>,
    difficulty: u32,
) -> bool {
    if !matches!(maps.and_then(|c| c.0.instance_type(map)), Some(1 | 2)) {
        return false;
    }
    difficulty > 3
        || difficulties
            .and_then(|d| benilla_formats::find_map_difficulty(&d.0, map as i32, difficulty as i32))
            .is_none_or(|r| r.raid_duration == 0)
}

/// The map catalog, the difficulty rows and the group, the inputs of [`resettable`] and the instance verbs.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ResetInputs<'w> {
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
    difficulties: Option<Res<'w, crate::ui_transfer::MapDifficulties>>,
    group: Option<Res<'w, crate::ui_party::GroupState>>,
}

/// [`ResetInputs`]' tables over a `&World`, for an exclusive handler.
struct MapTables<'a> {
    maps: Option<&'a benilla_assets::MapCatalogRes>,
    difficulties: Option<&'a crate::ui_transfer::MapDifficulties>,
    group: Option<&'a crate::ui_party::GroupState>,
}

impl<'a> MapTables<'a> {
    /// The tables as an exclusive system holds them.
    fn of(world: &'a World) -> Self {
        Self {
            maps: world.get_resource(),
            difficulties: world.get_resource(),
            group: world.get_resource(),
        }
    }

    fn resettable(&self, map: u32) -> bool {
        let difficulty = self.group.map_or(0, |g| g.current_dungeon_difficulty());
        resettable(map, self.maps, self.difficulties, difficulty)
    }

    fn known(&self, map: u32) -> bool {
        self.maps.is_some_and(|c| c.0.instance_type(map).is_some())
    }
}

impl ResetInputs<'_> {
    fn tables(&self) -> MapTables<'_> {
        MapTables {
            maps: self.maps.as_deref(),
            difficulties: self.difficulties.as_deref(),
            group: self.group.as_deref(),
        }
    }
}

/// What the instance verbs read at the call: the lockout globals, the lock clock and the map the game UI stands on (`[0xbd088c]`).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct InstanceLive<'w> {
    state: Option<Res<'w, InstanceState>>,
    inputs: ResetInputs<'w>,
}

impl InstanceLive<'_> {
    /// `map`'s `Map.dbc` record (`0x517d70`), `None` for no row.
    pub(crate) fn map_record(&self, map: i32) -> Option<MapRecordView> {
        let map = u32::try_from(map).ok()?;
        let c = &self.inputs.maps.as_deref()?.0;
        Some(MapRecordView {
            instance_type: c.instance_type(map)?,
            name: c.name(map).unwrap_or_default().to_string(),
            dynamic_difficulty: c.has_dynamic_difficulty(map),
        })
    }

    /// The record of the map the game UI stands on (`0x5156a3`, `0x51a8ca`, `0x517d86`).
    pub(crate) fn current_map_record(&self) -> Option<MapRecordView> {
        let here = self.state.as_deref()?.ui_map?;
        self.map_record(i32::try_from(here).ok()?)
    }

    /// `CanShowResetInstances`' predicate at the call (`0x5194e0`).
    pub(crate) fn can_show_reset_instances(&self) -> bool {
        let Some(state) = self.state.as_deref() else {
            return false;
        };
        // The map read at the call (`0x5194ec`).
        let here = state.ui_map;
        let tables = self.inputs.tables();
        let facts = MapFacts {
            known: &|m| tables.known(m),
            resettable: &|m| tables.resettable(m),
        };
        state.can_reset(here, &facts, state.now_secs())
    }

    /// The lock clock read now (`0x513b90`).
    pub(crate) fn lock(&self) -> InstanceLock {
        self.state
            .as_deref()
            .map_or_else(InstanceLock::default, |s| s.lock.read(Instant::now()))
    }
}

/// The load's map write (`0x403bf9` -> `0x4d776a`): the map left latched, then `[0xbd088c]` the new map, ahead of the load's closes.
pub(crate) fn load_map(world: &mut World, map: u32) {
    let resettable_left = {
        let left = world.get_resource::<InstanceState>().and_then(|s| s.ui_map);
        left.is_some_and(|m| MapTables::of(world).resettable(m))
    };
    // Only a load that replaces this session's object manager walked out of the map left.
    let writer = if world
        .get_resource::<crate::net::LoadedMap>()
        .is_some_and(|m| m.0.is_some())
    {
        LatchWriter::WorldEntry
    } else {
        LatchWriter::Packet
    };
    if let Some(mut state) = world.get_resource_mut::<InstanceState>() {
        state.load_map(map, resettable_left, writer);
    }
}

/// The game UI's world leave's lock leg (`0x528ea9`-`0x528ebb`): the clock zeroed, then `INSTANCE_LOCK_STOP`, ahead of `PLAYER_LEAVING_WORLD` (`0x528edc`).
pub(crate) fn leave_world(world: &mut World) {
    if let Some(mut state) = world.get_resource_mut::<InstanceState>() {
        state.lock = LockClock::default();
    }
    fire(world, "INSTANCE_LOCK_STOP", Vec::new());
}

/// The encounter's world leave (`0x5edb10`), skipped on a `/reload`: a cross-map worldport and a
/// logout drop the boss slots.
fn encounter_leave_world(
    mut ports: MessageReader<crate::net::WorldportMessage>,
    mut logged_out: MessageReader<crate::net::LoggedOutMessage>,
    mut units: ResMut<EncounterUnits>,
) {
    let ported = ports.read().filter(|w| w.needs_ack).count() > 0;
    let out = logged_out.read().count() > 0;
    if (ported || out) && !units.slots.is_empty() {
        units.clear();
    }
}

/// Drop the witness and any held raise at logout, as the next login may be another character. The reference's globals stay (its clear runs only on `SMSG_INSTANCE_RESET`).
fn clear_witness_on_logout(
    mut state: ResMut<InstanceState>,
    mut logged_out: MessageReader<crate::net::LoggedOutMessage>,
    mut commands: Commands,
) {
    if logged_out.read().next().is_some() {
        state.forget_witness();
        commands.remove_resource::<PreUiRaises>();
    }
}

pub(crate) struct UiInstancePlugin;

impl Plugin for UiInstancePlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.init_resource::<InstanceState>()
            .init_resource::<EncounterUnits>()
            .add_systems(
                Update,
                (
                    // After the drain that writes the logout message.
                    clear_witness_on_logout.after(crate::net::apply_net_updates),
                    // Before the feeds that read the slots, so a port's frame pushes no boss.
                    encounter_leave_world
                        .after(crate::net::apply_net_updates)
                        .before(crate::ui_script::UiPress),
                ),
            );
    }
}

#[cfg(test)]
mod tests;
