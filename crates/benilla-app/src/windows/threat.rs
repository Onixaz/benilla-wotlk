//! Each held unit's threat list (`SMSG_HIGHEST_THREAT_UPDATE` and `SMSG_THREAT_UPDATE` at
//! `0x741c90`, `SMSG_THREAT_REMOVE` at `0x737b20`, `SMSG_THREAT_CLEAR` at `0x734b00`, and the unit's
//! disable at `0x734fd0`), which the threat verbs read live at the call ([`ThreatLive`]). Each
//! update runs what 12340 runs at its step: `UNIT_THREAT_SITUATION_UPDATE` and
//! `UNIT_THREAT_LIST_UPDATE` queued with the frame's unique signals (`0x6143f0`, sent at
//! `0x614760`), the aggro sounds, the overhead `COMBAT_THREAT_*` world text (`0x719220`), the
//! threat tutorial and the unit tooltip's rebuild (`0x512ab0`). A change of the warning option,
//! the group list and the world entry signal both events with no unit (`0x519df0`).

use std::collections::HashMap;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::{ThreatEntry, ThreatList, UiScript, THREAT_WARNING_EVENTS};

use crate::net::NetHandlerApp;
use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{GuidIndex, ObjectStore, SelfGuid};

/// `0x71c3b0`'s sound when the player reaches the highest's threat (`threatPlaySounds`).
const SOUND_AT_HIGHEST: u32 = 15262;
/// `0x737620`'s sound when the player's tanking status moves (`threatPlaySounds`).
const SOUND_TANK_STATUS: u32 = 15263;
/// The level `0x52b370` asks before the threat tutorial.
const TUTORIAL_LEVEL: u32 = 14;

/// One of the two signals the lists queue, by unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Signal {
    Situation,
    List,
}

impl Signal {
    fn event(self) -> &'static str {
        match self {
            Signal::Situation => "UNIT_THREAT_SITUATION_UPDATE",
            Signal::List => "UNIT_THREAT_LIST_UPDATE",
        }
    }
}

/// A held unit's list and its client flag `0x8`: the player was just added to it, which mutes
/// the player's first status edge.
#[derive(Default)]
struct Held {
    list: ThreatList,
    player_new: bool,
}

/// Every held unit's list, the state 12340 keeps on the unit (`+0xfd8` and its table).
#[derive(Resource, Default)]
pub(crate) struct Threat {
    lists: HashMap<u64, Held>,
}

impl Threat {
    /// `guid`'s status on `mob`'s list as `0x7374c0` answers it, 0 for a mob holding no list.
    pub(crate) fn status(&self, mob: u64, guid: u64) -> u8 {
        self.lists
            .get(&mob)
            .map_or(0, |held| held.list.calculate(guid).1.status)
    }
}

/// What an update runs at its step besides its writes: the sound (`threatPlaySounds` read at the
/// call), the overhead threat world text (`0x719220`), the unique signal, the tooltip's rebuild,
/// and the tutorial when the player joins a list.
trait Steps {
    fn threat(&mut self) -> &mut Threat;
    /// The active player (`0x4d3790`).
    fn me(&self) -> u64;
    fn sound(&mut self, id: u32);
    fn world_text(&mut self, unit: u64, old: u8, new: u8);
    fn signal(&mut self, guid: u64, signal: Signal);
    fn tooltip(&mut self, unit: u64);
    /// The threat map's add for the player (`0x52b370`): the tutorial behind its gates.
    fn joined(&mut self);
}

/// `0x7416f0`: the entry for `guid`, made at status 1, percent 255 and threat 0 if new, which
/// flags the list when it is the player and enters the target's list map (`0x52b370`).
fn create_entry(o: &mut impl Steps, unit: u64, guid: u64) -> usize {
    let me = o.me();
    let held = o.threat().lists.entry(unit).or_default();
    if let Some(i) = held.list.entries.iter().position(|e| e.guid == guid) {
        return i;
    }
    held.list.entries.push(ThreatEntry {
        guid,
        status: 1,
        percent: 0xff,
        threat: 0,
        in_melee: false,
    });
    let i = held.list.entries.len() - 1;
    if guid == me {
        held.player_new = true;
        o.joined();
    }
    i
}

/// `0x71c3b0`: the entry's percent of `highest` (100 for a zero highest, 0 for no threat, else
/// capped at 250), its status from it, 1 under 100 and 2 at or over; a status edge signals.
fn update_entry(o: &mut impl Steps, unit: u64, i: usize, highest: i32) -> bool {
    let me = o.me();
    let held = o.threat().lists.get_mut(&unit).expect("held list");
    let e = &mut held.list.entries[i];
    let percent = if highest == 0 {
        100
    } else if e.threat <= 0 {
        0
    } else {
        // Truncated to a byte as the reference stores it, so a negative highest wraps.
        let scaled = 100 * i64::from(e.threat) / i64::from(highest);
        if scaled >= 250 {
            250
        } else {
            scaled as u8
        }
    };
    if percent == e.percent {
        return false;
    }
    e.percent = percent;
    let status = if percent < 100 { 1 } else { 2 };
    let (guid, old) = (e.guid, e.status);
    let active = guid == me;
    let mut changed = false;
    if status != old {
        let was_new = held.player_new;
        e.status = status;
        if active {
            if status == 2 && old == 1 {
                o.sound(SOUND_AT_HIGHEST);
            }
            if !was_new {
                o.world_text(unit, old, status);
            }
        }
        o.signal(guid, Signal::Situation);
        changed = true;
    }
    if active {
        o.threat()
            .lists
            .get_mut(&unit)
            .expect("held list")
            .player_new = false;
        o.tooltip(unit);
    }
    changed
}

/// `0x737620`: the highest's status, 3 with anyone else at 2, else 4; an edge signals, and
/// sounds for the player unless just added.
fn update_status(o: &mut impl Steps, unit: u64) {
    let me = o.me();
    let held = o.threat().lists.get_mut(&unit).expect("held list");
    let highest = held.list.highest;
    let Some(top) = held.list.entries.iter().position(|e| e.guid == highest) else {
        return;
    };
    let insecure = held
        .list
        .entries
        .iter()
        .any(|e| e.guid != highest && e.status == 2);
    let status = if insecure { 3 } else { 4 };
    if status != held.list.entries[top].status {
        let old = held.list.entries[top].status;
        let notify = highest == me && !held.player_new;
        held.list.entries[top].status = status;
        if notify {
            o.world_text(unit, old, status);
            o.sound(SOUND_TANK_STATUS);
        }
        o.signal(highest, Signal::Situation);
    }
    if highest == me {
        o.threat()
            .lists
            .get_mut(&unit)
            .expect("held list")
            .player_new = false;
        o.tooltip(unit);
    }
}

/// `0x7417a0`: a new highest first when the packet names one (entered when non-zero), then
/// each entry's threat; the percents recompute against the highest's threat, over the whole
/// list when the highest is in it or the packet named it, else over the packet's entries.
fn update(o: &mut impl Steps, unit: u64, highest: Option<u64>, entries: &[(u64, u32)]) {
    o.threat().lists.entry(unit).or_default();
    let mut highest_in_list = highest.is_some();
    if let Some(h) = highest {
        o.threat()
            .lists
            .get_mut(&unit)
            .expect("held list")
            .list
            .highest = h;
        if h != 0 {
            create_entry(o, unit, h);
        }
    }
    let top_guid = o.threat().lists[&unit].list.highest;
    let mut touched = Vec::with_capacity(entries.len());
    for &(guid, threat) in entries {
        let i = create_entry(o, unit, guid);
        // The wire's dword, kept signed.
        o.threat()
            .lists
            .get_mut(&unit)
            .expect("held list")
            .list
            .entries[i]
            .threat = threat as i32;
        if guid == top_guid {
            highest_in_list = true;
        }
        touched.push(i);
    }
    let mut changed = false;
    let top = o.threat().lists[&unit]
        .list
        .entry(top_guid)
        .map(|e| e.threat);
    if let (true, Some(top_threat)) = (top_guid != 0, top) {
        let indices: Vec<usize> = if highest_in_list {
            (0..o.threat().lists[&unit].list.entries.len()).collect()
        } else {
            touched
        };
        for i in indices {
            if o.threat().lists[&unit].list.entries[i].guid != top_guid
                && update_entry(o, unit, i, top_threat)
            {
                changed = true;
            }
        }
    }
    if highest.is_some() || changed {
        update_status(o, unit);
    }
    o.signal(unit, Signal::List);
}

/// `0x737750`: `guid` off the list, the highest cleared if it was; an entry at 2 or over
/// recomputes the highest's status.
fn remove(o: &mut impl Steps, unit: u64, guid: u64) {
    let me = o.me();
    let Some(held) = o.threat().lists.get_mut(&unit) else {
        return;
    };
    let Some(i) = held.list.entries.iter().position(|e| e.guid == guid) else {
        return;
    };
    let mut update = false;
    if guid == held.list.highest {
        held.list.highest = 0;
    } else if held.list.entries[i].status > 1 {
        update = true;
    }
    held.list.entries.remove(i);
    o.signal(guid, Signal::Situation);
    if update {
        update_status(o, unit);
    }
    o.signal(unit, Signal::List);
    if guid == me {
        o.tooltip(unit);
    }
}

/// `0x7345c0`: every entry off in order, each signalled, then the highest cleared; an empty
/// list does nothing.
fn clear(o: &mut impl Steps, unit: u64) {
    let Some(held) = o.threat().lists.get_mut(&unit) else {
        return;
    };
    if held.list.entries.is_empty() {
        return;
    }
    let gone = std::mem::take(&mut held.list.entries);
    held.list.highest = 0;
    for e in gone {
        o.signal(e.guid, Signal::Situation);
    }
    o.signal(unit, Signal::List);
    o.tooltip(unit);
}

/// The steps over the `World`, where the handler runs them: Lua is lent the `World` with no
/// borrow held.
struct AtStep<'w> {
    world: &'w mut World,
    me: u64,
}

impl Steps for AtStep<'_> {
    fn threat(&mut self) -> &mut Threat {
        self.world.resource_mut::<Threat>().into_inner()
    }

    fn me(&self) -> u64 {
        self.me
    }

    fn sound(&mut self, id: u32) {
        // `threatPlaySounds`' value at the sound's step.
        let play = self
            .world
            .get_non_send_resource::<UiScript>()
            .and_then(|s| s.cvar("threatPlaySounds"))
            .is_some_and(|v| v.trim().parse::<i64>().unwrap_or(0) != 0);
        if play {
            let kit = benilla_ui::script::SoundRequest::KitId(id as i32);
            crate::sound::ui::play_request(self.world, kit);
        }
    }

    fn world_text(&mut self, unit: u64, old: u8, new: u8) {
        let Some(key) = threat_world_text_key(old, new) else {
            return;
        };
        let Some(anchor) = self
            .world
            .get_resource::<GuidIndex>()
            .and_then(|i| i.0.get(&unit).copied())
        else {
            return;
        };
        // `0x719226`-`0x719291`: gated on `0xbd08c0` and the `threatWorldText` CVar (`0xbd0a10`),
        // then the global string lookup (`0x819d40`), where a missing key reads empty.
        let text = self
            .world
            .get_non_send_resource::<UiScript>()
            .and_then(|s| {
                if !s.threat_world_text_on() {
                    return None;
                }
                s.lua()
                    .globals()
                    .get::<Option<String>>(key.as_str())
                    .ok()
                    .flatten()
                    .filter(|t| !t.is_empty())
            });
        if let (Some(text), Some(mut spawns)) = (
            text,
            self.world
                .get_resource_mut::<Messages<crate::units::combat_text::CombatTextSpawn>>(),
        ) {
            spawns.write(crate::units::combat_text::CombatTextSpawn {
                anchor,
                text,
                category: 10,
                color: None,
            });
        }
    }

    fn signal(&mut self, guid: u64, signal: Signal) {
        crate::ui_host::script::live::queue_unit_signal(self.world, guid, signal.event());
    }

    fn tooltip(&mut self, unit: u64) {
        crate::ui_host::script::safe_world::lend(self.world, |s| s.refresh_unit_tooltip(unit));
    }

    fn joined(&mut self) {
        // Our level read off our object as the entry is made.
        let level = self
            .world
            .get_resource::<GuidIndex>()
            .and_then(|i| i.0.get(&self.me).copied())
            .and_then(|e| self.world.get::<ObjectStore>(e))
            .and_then(|s| s.0.unit_level())
            .unwrap_or(0);
        crate::ui_host::script::safe_world::lend(self.world, |s| {
            if s.threat_warning_enabled() && level >= TUTORIAL_LEVEL {
                s.trigger_tutorial(crate::windows::tutorial::id::THREAT);
            }
        });
    }
}

/// `0x719241`-`0x719277`: the GlobalString key for a threat status edge (`old` -> `new`), or
/// `None` for the two suppressed transitions (`2 -> 1` and `3 -> 4`).
fn threat_world_text_key(old: u8, new: u8) -> Option<String> {
    if matches!((old, new), (2, 1) | (3, 4)) {
        return None;
    }
    let dir = if new > old { "INCREASE" } else { "DECREASE" };
    Some(format!("COMBAT_THREAT_{dir}_{new}"))
}

pub(crate) struct UiThreatPlugin;

impl Plugin for UiThreatPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Threat>()
            .net_handler(SessionEventKind::Connected, on_login)
            .net_handler(SessionEventKind::ThreatUpdate, on_threat)
            .net_handler(SessionEventKind::ThreatRemove, on_threat)
            .net_handler(SessionEventKind::ThreatClear, on_threat)
            .add_observer(on_cvar);
    }
}

/// `0x519df0`'s two signals, fired in place rather than with the frame's unique signals.
pub(crate) fn fire_warning_events(ui: &mut UiEvents) {
    for event in THREAT_WARNING_EVENTS {
        ui.fire(event, Vec::new());
    }
}

/// A host-side `threatWarning` move (a config load, the console's default reset): the callback
/// (`0x51d990`); a script's set ran it in its call.
fn on_cvar(ev: On<crate::host::cvars::CvarChanged>, mut ui: ResMut<UiEvents>) {
    if !ev.from_vm && ev.is("threatWarning") {
        fire_warning_events(&mut ui);
    }
}

/// A login holds no unit yet, so no list: the logout's disables took them.
fn on_login(In(ev): In<SessionEvent>, mut threat: ResMut<Threat>) {
    if let SessionEvent::Connected { .. } = ev {
        threat.lists.clear();
    }
}

/// Whether `guid` is a held unit, the object lookup with the unit mask (`0x4d4db0`).
fn held_unit(world: &World, guid: u64) -> bool {
    world
        .get_resource::<GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
        .and_then(|e| world.get::<ObjectStore>(e))
        .is_some_and(ObjectStore::is_unit)
}

/// The three handlers (`0x741c90`, `0x737b20`, `0x734b00`): each reads its unit first and drops
/// the packet for a unit not held, then runs the list's update with each step at its place.
fn on_threat(In(ev): In<SessionEvent>, world: &mut World) {
    let unit = match &ev {
        SessionEvent::ThreatUpdate(u) => u.unit,
        SessionEvent::ThreatRemove { unit, .. } | SessionEvent::ThreatClear { unit } => *unit,
        _ => return,
    };
    if !held_unit(world, unit) || !world.contains_resource::<Threat>() {
        return;
    }
    let me = world
        .get_resource::<SelfGuid>()
        .and_then(|g| g.0)
        .unwrap_or(0);
    let mut at = AtStep { world, me };
    match ev {
        SessionEvent::ThreatUpdate(u) => update(&mut at, u.unit, u.highest, &u.entries),
        SessionEvent::ThreatRemove { unit, victim } => remove(&mut at, unit, victim),
        SessionEvent::ThreatClear { unit } => clear(&mut at, unit),
        _ => {}
    }
}

/// The unit's disable (`0x734fd0`), as it leaves the object manager: its list cleared
/// (`0x7345c0`), each signal and the tooltip at this step, and the list gone with the unit.
pub(crate) fn unit_disabled(world: &mut World, guid: u64) {
    if !world
        .get_resource::<Threat>()
        .is_some_and(|t| t.lists.contains_key(&guid))
    {
        return;
    }
    let me = world
        .get_resource::<SelfGuid>()
        .and_then(|g| g.0)
        .unwrap_or(0);
    clear(&mut AtStep { world, me }, guid);
    world.resource_mut::<Threat>().lists.remove(&guid);
}

/// What the threat verbs read at the call: the held units' lists and the two bodies' melee range.
#[derive(SystemParam)]
pub(crate) struct ThreatLive<'w, 's> {
    threat: Option<Res<'w, Threat>>,
    index: Option<Res<'w, GuidIndex>>,
    units: Query<'w, 's, (&'static ObjectStore, &'static Transform)>,
}

impl ThreatLive<'_, '_> {
    /// A held unit's descriptor and place, the object lookup with the unit mask (`0x4d4db0`).
    fn unit(&self, guid: u64) -> Option<(&ObjectStore, &Transform)> {
        let &e = self.index.as_ref()?.0.get(&guid)?;
        self.units.get(e).ok().filter(|(s, _)| s.is_unit())
    }

    /// `mob`'s list at the call with each entry's melee range measured now: in range when
    /// `max(reachA + reachB + 4/3, 5)` squared reaches the squared distance (`0x737575` ->
    /// `0x4f5f40`, `0x73758d`); `None` for a mob not held or holding no list.
    pub(crate) fn list(&self, mob: u64) -> Option<ThreatList> {
        let (owner, owner_tf) = self.unit(mob)?;
        let mut list = self.threat.as_ref()?.lists.get(&mob)?.list.clone();
        for e in &mut list.entries {
            e.in_melee = self.unit(e.guid).is_some_and(|(other, tf)| {
                let reach = (owner.0.unit_combat_reach() + other.0.unit_combat_reach() + 4.0 / 3.0)
                    .max(5.0);
                reach * reach >= owner_tf.translation.distance_squared(tf.translation)
            });
        }
        Some(list)
    }

    /// The highest status `guid` holds on a held unit's list (`0x52a1a0` -> `0x519d50`), whose
    /// walk skips a unit no longer held.
    pub(crate) fn situation(&self, guid: u64) -> u8 {
        let Some(threat) = self.threat.as_ref() else {
            return 0;
        };
        benilla_ui::script::max_threat_level(
            threat
                .lists
                .iter()
                .filter(|(&mob, _)| self.unit(mob).is_some())
                .map(|(_, held)| &held.list),
            guid,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u64 = 0x10;
    const TANK: u64 = 0x21;
    const MOB: u64 = 0xF130_0000_0C35_0001;

    /// `threatWarning` 2 gates the threat tutorial on the group (`0x52b370`), read inside the
    /// handler as our entry is made, against the group the `World` holds, with no unit fixture: in
    /// a party it fires, alone it does not.
    #[test]
    fn the_threat_tutorial_reads_the_group_held_at_the_entry() {
        use bevy::ecs::system::RunSystemOnce;
        let tutorials = |grouped: bool| {
            let mut world = World::new();
            world.init_resource::<Threat>();
            world.insert_resource(crate::windows::tutorial::Tutorials::banked_for_test());
            world.init_resource::<crate::windows::party::GroupState>();
            world.insert_resource(SelfGuid(Some(ME)));
            let me = world
                .spawn((
                    benilla_session::net::SelfPlayer,
                    benilla_session::net::Guid(ME),
                    Transform::default(),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                        (benilla_protocol::field::FIELD_UNIT_LEVEL, TUTORIAL_LEVEL),
                    ])),
                ))
                .id();
            let mob = world
                .spawn((
                    Transform::default(),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                        benilla_protocol::field::FIELD_OBJECT_TYPE,
                        0x9,
                    )])),
                ))
                .id();
            let mut index = GuidIndex::default();
            index.0.insert(ME, me);
            index.0.insert(MOB, mob);
            world.insert_resource(index);
            if grouped {
                world
                    .resource_mut::<crate::windows::party::GroupState>()
                    .members
                    .push(benilla_protocol::messages::GroupMemberEntry {
                        name: "Bob".into(),
                        guid: TANK,
                        status: 1,
                        flags: 0,
                        roles: 0,
                    });
                world
                    .resource_mut::<crate::windows::party::GroupState>()
                    .reseat_party();
            }
            let script = UiScript::new().expect("a VM");
            script.register_cvars([("threatWarning", "2")]);
            world.insert_non_send_resource(script);
            let joined = SessionEvent::ThreatUpdate(benilla_protocol::messages::ThreatUpdate {
                unit: MOB,
                highest: None,
                entries: vec![(ME, 10)],
            });
            world.run_system_once_with(on_threat, joined).unwrap();
            world
                .resource_mut::<crate::windows::tutorial::Tutorials>()
                .take_shown_for_test()
                .len()
        };
        assert_eq!(tutorials(true), 1);
        assert_eq!(tutorials(false), 0);
    }

    /// The steps recorded: each signal once per frame as the unique queue keeps it (`0x6143f0`),
    /// the sounds before their CVar gate, the tooltip rebuilds and the joins.
    #[derive(Default)]
    struct Steps0 {
        threat: Threat,
        signals: Vec<(u64, Signal)>,
        sounds: Vec<u32>,
        texts: Vec<(u64, u8, u8)>,
        tooltips: Vec<u64>,
        joins: usize,
    }

    impl Steps for Steps0 {
        fn threat(&mut self) -> &mut Threat {
            &mut self.threat
        }
        fn me(&self) -> u64 {
            ME
        }
        fn sound(&mut self, id: u32) {
            self.sounds.push(id);
        }
        fn world_text(&mut self, unit: u64, old: u8, new: u8) {
            self.texts.push((unit, old, new));
        }
        fn signal(&mut self, guid: u64, signal: Signal) {
            if !self.signals.contains(&(guid, signal)) {
                self.signals.push((guid, signal));
            }
        }
        fn tooltip(&mut self, unit: u64) {
            self.tooltips.push(unit);
        }
        fn joined(&mut self) {
            self.joins += 1;
        }
    }

    impl Steps0 {
        fn update(&mut self, unit: u64, highest: Option<u64>, entries: &[(u64, u32)], _me: u64) {
            update(self, unit, highest, entries);
        }
        fn remove(&mut self, unit: u64, guid: u64, _me: u64) {
            remove(self, unit, guid);
        }
        fn clear(&mut self, unit: u64) {
            clear(self, unit);
        }
        fn lists(&self) -> &HashMap<u64, Held> {
            &self.threat.lists
        }
    }

    fn status(t: &Steps0, guid: u64) -> (u8, u8) {
        let e = t.lists()[&MOB].list.entry(guid).unwrap();
        (e.status, e.percent)
    }

    /// A pull: the highest update makes the tank the highest, alone at 4, and the player under it
    /// at 1 with its percent; the tank's own percent stays 255.
    #[test]
    fn a_highest_update_sets_statuses_and_percents() {
        let mut t = Steps0::default();
        t.update(MOB, Some(TANK), &[(TANK, 20_000), (ME, 13_000)], ME);
        assert_eq!(t.lists()[&MOB].list.highest, TANK);
        assert_eq!(status(&t, TANK), (4, 255));
        assert_eq!(status(&t, ME), (1, 65));
        assert_eq!(
            t.signals,
            [(TANK, Signal::Situation), (MOB, Signal::List)],
            "the player stays at 1, so only the tank's status moved"
        );
        assert_eq!(t.joins, 1, "the player joined a list");
        assert!(t.sounds.is_empty());
    }

    /// The plate flash's read (`0x98eb13` -> `0x7374c0`): the entry's status, 0 off the list and for
    /// a mob holding none.
    #[test]
    fn the_plate_reads_the_players_status_on_the_mobs_list() {
        let mut t = Steps0::default();
        assert_eq!(t.threat.status(MOB, ME), 0);
        t.update(MOB, Some(TANK), &[(TANK, 20_000), (ME, 13_000)], ME);
        assert_eq!(t.threat.status(MOB, TANK), 4);
        assert_eq!(t.threat.status(MOB, ME), 1);
        assert_eq!(t.threat.status(MOB, 0x99), 0);
    }

    /// The player passes the tank: 2 with the at-highest sound, the tank to 3 with no sound,
    /// each signalled once however many packets land in a frame.
    #[test]
    fn passing_the_highest_makes_the_tank_insecure() {
        let mut t = Steps0::default();
        t.update(MOB, Some(TANK), &[(TANK, 20_000), (ME, 13_000)], ME);
        t.signals.clear();
        t.update(MOB, None, &[(ME, 21_000)], ME);
        t.update(MOB, None, &[(ME, 22_000)], ME);
        assert_eq!(status(&t, ME), (2, 110));
        assert_eq!(status(&t, TANK), (3, 255));
        assert_eq!(t.sounds, [SOUND_AT_HIGHEST]);
        assert_eq!(
            t.signals,
            [
                (ME, Signal::Situation),
                (TANK, Signal::Situation),
                (MOB, Signal::List)
            ]
        );
    }

    /// The player as the highest: the first tanking edge is muted by the new-entry flag, a later
    /// one sounds.
    #[test]
    fn the_players_tank_edge_sounds_after_its_first() {
        let mut t = Steps0::default();
        t.update(MOB, Some(ME), &[(ME, 500), (TANK, 100)], ME);
        assert_eq!(status(&t, ME), (4, 255));
        assert!(t.sounds.is_empty(), "muted: the player was just added");
        t.update(MOB, None, &[(TANK, 600)], ME);
        assert_eq!(status(&t, ME), (3, 255));
        assert_eq!(t.sounds, [SOUND_TANK_STATUS]);
    }

    /// Removing an entry at 2 recomputes the highest; removing the highest clears it; a clear
    /// signals each entry, then the list, and an empty list signals nothing.
    #[test]
    fn remove_and_clear_signal_as_the_reference_does() {
        let mut t = Steps0::default();
        t.update(MOB, Some(TANK), &[(TANK, 100), (ME, 120)], ME);
        assert_eq!(status(&t, TANK), (3, 255));
        t.signals.clear();
        t.remove(MOB, ME, ME);
        assert_eq!(status(&t, TANK), (4, 255));
        assert_eq!(
            t.signals,
            [
                (ME, Signal::Situation),
                (TANK, Signal::Situation),
                (MOB, Signal::List)
            ]
        );
        t.remove(MOB, TANK, ME);
        assert_eq!(t.lists()[&MOB].list.highest, 0);
        t.update(MOB, None, &[(ME, 5)], ME);
        t.signals.clear();
        t.clear(MOB);
        assert_eq!(t.signals, [(ME, Signal::Situation), (MOB, Signal::List)]);
        assert!(t.lists()[&MOB].list.entries.is_empty());
        t.signals.clear();
        t.clear(MOB);
        assert!(t.signals.is_empty());
    }

    /// Percent laws: a zero highest reads 100, no threat 0, and the cap is 250.
    #[test]
    fn percents_follow_the_highests_threat() {
        let mut t = Steps0::default();
        t.update(MOB, Some(TANK), &[(TANK, 0), (ME, 7)], ME);
        assert_eq!(status(&t, ME), (2, 100));
        t.update(MOB, None, &[(TANK, 10), (ME, 0)], ME);
        assert_eq!(status(&t, ME), (1, 0));
        t.update(MOB, None, &[(ME, 1_000)], ME);
        assert_eq!(status(&t, ME), (2, 250));
    }

    /// `#690` (`0x719220`): `2 -> 1` and `3 -> 4` are suppressed, other edges format
    /// `COMBAT_THREAT_{INCREASE|DECREASE}_{new}`, gated on `threat_warning_enabled()` and
    /// `threatWorldText`, and emit category 10 over the mob.
    #[test]
    fn threat_world_text_keys_and_cvar_gates() {
        assert_eq!(threat_world_text_key(2, 1), None);
        assert_eq!(threat_world_text_key(3, 4), None);
        assert_eq!(
            threat_world_text_key(1, 2).as_deref(),
            Some("COMBAT_THREAT_INCREASE_2")
        );
        assert_eq!(
            threat_world_text_key(4, 3).as_deref(),
            Some("COMBAT_THREAT_DECREASE_3")
        );
        assert_eq!(
            threat_world_text_key(2, 4).as_deref(),
            Some("COMBAT_THREAT_INCREASE_4")
        );

        let mut app = App::new();
        app.add_message::<crate::units::combat_text::CombatTextSpawn>()
            .init_resource::<Threat>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>();
        let mob_e = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(MOB, mob_e);
        app.world_mut().resource_mut::<SelfGuid>().0 = Some(ME);

        let script = UiScript::new().unwrap();
        script.register_cvars([("threatWarning", "3"), ("threatWorldText", "1")]);
        script
            .run(
                r#"
                COMBAT_THREAT_DECREASE_0 = "dec0"
                COMBAT_THREAT_DECREASE_1 = "dec1"
                COMBAT_THREAT_DECREASE_2 = "dec2"
                COMBAT_THREAT_INCREASE_1 = "inc1"
                COMBAT_THREAT_INCREASE_3 = "inc3"
                "#,
            )
            .unwrap();
        app.insert_non_send_resource(script);

        let mut at = AtStep {
            world: app.world_mut(),
            me: ME,
        };
        // Initial pull joins ME at 1 (player_new = true -> cleared on first update_entry).
        update(&mut at, MOB, Some(TANK), &[(TANK, 100), (ME, 50)]);
        // Crossing to 2 asks for COMBAT_THREAT_INCREASE_2, which the stock strings do not ship:
        // the empty text shows nothing (`0x71928e`).
        update(&mut at, MOB, None, &[(ME, 100)]);
        assert!(app
            .world_mut()
            .resource_mut::<Messages<crate::units::combat_text::CombatTextSpawn>>()
            .drain()
            .next()
            .is_none());
        // 2 -> 3, the insecure aggro, is a shipped key: category 10 over MOB.
        let mut at = AtStep {
            world: app.world_mut(),
            me: ME,
        };
        at.world_text(MOB, 2, 3);
        let spawned: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<crate::units::combat_text::CombatTextSpawn>>()
            .drain()
            .map(|m| (m.anchor, m.text, m.category))
            .collect();
        assert_eq!(spawned, vec![(mob_e, "inc3".to_string(), 10)]);

        // Dropping back to 1 is suppressed (`2 -> 1`).
        let mut at = AtStep {
            world: app.world_mut(),
            me: ME,
        };
        update(&mut at, MOB, None, &[(ME, 10)]);
        assert!(app
            .world_mut()
            .resource_mut::<Messages<crate::units::combat_text::CombatTextSpawn>>()
            .drain()
            .next()
            .is_none());

        // With threatWorldText = 0, a shipped edge emits nothing.
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .set_cvar_host("threatWorldText", "0");
        let mut at = AtStep {
            world: app.world_mut(),
            me: ME,
        };
        at.world_text(MOB, 2, 3);
        assert!(app
            .world_mut()
            .resource_mut::<Messages<crate::units::combat_text::CombatTextSpawn>>()
            .drain()
            .next()
            .is_none());
    }
}
