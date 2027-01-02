//! The group packet handlers. [`GroupState`] names the messages each packet implies and these queue
//! them by key, as the reference's error display takes a message id: the catalog row gives the
//! text, the surface and the sound. [`member_deactivated`] and [`roster_deactivated`] are the
//! object layer's hooks on a roster member's stream-out.

use benilla_protocol::messages::{GroupLootInfo, GroupMemberEntry, PartyMemberStatsInfo};
use bevy::prelude::*;

use benilla_protocol::{SessionEvent, SessionEventKind};

use super::difficulty::RaidMap;
use super::{GroupState, NameWait, RosterStep, GROUPTYPE_RAID};
use crate::frames::action::signals::SignalSink;
use crate::net::NetHandlerApp;
use crate::ui_host::script::live::{UiEvents, UniqueSignals};
use crate::units::names::NameCache;
use benilla_session::net::{ClientCommand, GuidIndex, NetCommands, ObjectStore, SelfGuid};
use benilla_ui::frames::action::errors::UiError;

/// The frame's unique signals (`0x615020`), absent in a bare app.
type Signals<'w> = Option<NonSendMut<'w, UniqueSignals>>;

/// Queue `event` with the frame's unique signals (`0x615020`).
fn unique(signals: &mut Signals, event: &'static str) {
    if let Some(signals) = signals.as_mut() {
        signals.unique_signal(event);
    }
}
use crate::units::unit_auras::UnitAuras;
use benilla_protocol::messages::{party_operation, party_result};

/// The join chime, played by name.
const INVITE_ACCEPT_SOUND: &str = "igPlayerInviteAccept";

/// One handler per group kind.
pub(crate) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.net_handler(K::GroupInvite, on_invite)
        .net_handler(K::GroupDecline, on_decline)
        .net_handler(K::GroupCancel, on_cancel)
        .net_handler(K::GroupActionThrottled, on_keyed_notice)
        .net_handler(K::ReadyCheckError, on_keyed_notice)
        .net_handler(K::PartySquelch, on_keyed_notice)
        .net_handler(K::EchoPartySquelch, on_echo_squelch)
        .net_handler(K::GroupUninvited, on_uninvited)
        .net_handler(K::GroupLeaderChanged, on_leader_changed)
        .net_handler(K::GroupDestroyed, on_destroyed)
        .net_handler(K::GroupList, on_list)
        .net_handler(K::RealGroupUpdate, on_real_group_update)
        .net_handler(K::PartyCommandResult, on_command_result)
        .net_handler(K::PartyMemberStats, on_member_stats)
        .net_handler(K::RaidTargetSet, on_raid_target)
        .net_handler(K::RaidTargetList, on_raid_target)
        .net_handler(K::ReadyCheckStarted, on_ready_check)
        .net_handler(K::ReadyCheckConfirm, on_ready_check)
        .net_handler(K::ReadyCheckFinished, on_ready_check)
        .net_handler(K::RaidInstanceInfo, on_raid_instance_info)
        .net_handler(K::DungeonDifficulty, on_difficulty)
        .net_handler(K::RaidDifficulty, on_difficulty);
}

/// The party and raid inits of the game init (`0x52b7d8` -> `0x52d0e0`, `0x52b83c` -> `0x5756c0`),
/// run at the world entry ahead of the UI init and the login, so the UI loads with no earlier
/// character's group and the login's `SMSG_GROUP_LIST` is kept:
/// the slots, the leader index -1 (`0x52d13e`), group loot at 2 (`0x52d178`, `0x52d18e`), the
/// raid count 0 (`0x57573f`) and the roster's battleground bit 0xff (`0x57575d`). Neither the
/// leave-world (`0x528c30`) nor the shutdown (`0x52bc10`, `0x574310`) clears them, so the group
/// stands through `PLAYER_LEAVING_WORLD` and `PLAYER_LOGOUT`.
pub(crate) fn initialize_game(world: &mut World) {
    if let Some(mut group) = world.get_resource_mut::<GroupState>() {
        group.initialize_game();
    }
}

/// The current map's raid wording, off `Map.dbc` and `MapDifficulty.dbc`.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct CurrentRaidMap<'w> {
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
    here: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
    rows: Option<Res<'w, crate::frames::transfer::MapDifficulties>>,
    difficulty: Option<Res<'w, crate::frames::lfg::InstanceDifficulty>>,
}

impl CurrentRaidMap<'_> {
    pub(super) fn kind(&self) -> RaidMap {
        RaidMap::of(
            self.here.as_ref().map(|m| m.0),
            self.maps.as_deref(),
            self.rows.as_deref().map_or(&[], |r| &r.0),
            self.difficulty.as_deref().map_or(0, |d| d.0),
        )
    }
}

/// `MSG_SET_DUNGEON_DIFFICULTY` and `MSG_SET_RAID_DIFFICULTY` (both arms of `0x526530`).
fn on_difficulty(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    map: CurrentRaidMap,
    me: Option<Res<SelfGuid>>,
    commands: Option<Res<NetCommands>>,
) {
    let lines = match ev {
        SessionEvent::DungeonDifficulty(set) => group.apply_dungeon_difficulty(set),
        SessionEvent::RaidDifficulty(set) => {
            let me = me.and_then(|m| m.0).unwrap_or(0);
            let (request, lines) = group.apply_raid_difficulty(set, &map.kind(), me);
            if let Some((request, commands)) = request.zip(commands) {
                let _ = commands.0.send(request);
            }
            lines
        }
        _ => return,
    };
    push_group_lines(&mut *ui, lines);
}

/// `SMSG_GROUP_INVITE` (`0x6df1a0`): an invite we can take raises `PARTY_INVITE_REQUEST` with the
/// inviter's name (`0x6df267` -> `0x512540`) ahead of its line.
fn on_invite(In(ev): In<SessionEvent>, mut group: ResMut<GroupState>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::GroupInvite {
        can_accept,
        inviter,
    } = ev
    {
        let lines = group.apply_invited(can_accept, &inviter);
        if can_accept {
            ui.fire(
                "PARTY_INVITE_REQUEST",
                vec![benilla_ui::script::ScriptValue::Str(inviter)],
            );
        }
        push_group_lines(&mut *ui, lines);
    }
}

fn on_decline(In(ev): In<SessionEvent>, mut group: ResMut<GroupState>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::GroupDecline { name } = ev {
        declined(&mut group, &mut *ui, &name);
    }
}

/// `SMSG_GROUP_CANCEL` (`0x6cbd10`): the invite is gone; `PARTY_INVITE_CANCEL` hides the popup
/// (`0x6cbd24` -> `0x512560`).
fn on_cancel(In(ev): In<SessionEvent>, mut group: ResMut<GroupState>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::GroupCancel { .. } = ev {
        group.pending_invite = None;
        ui.fire("PARTY_INVITE_CANCEL", Vec::new());
    }
}

/// The notices that read at most a flag and show one line: the throttles `0x6cbe80` and
/// `0x5725a0`, and our own silencing, `0x5725c0` (nonzero silenced).
fn on_keyed_notice(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
    let key = match ev {
        SessionEvent::GroupActionThrottled => "ERR_GROUP_ACTION_THROTTLED",
        SessionEvent::ReadyCheckError => "ERR_READY_CHECK_THROTTLED",
        SessionEvent::PartySquelch { silenced: true } => "ERR_PLAYER_SILENCED",
        SessionEvent::PartySquelch { silenced: false } => "ERR_PLAYER_UNSILENCED",
        _ => return,
    };
    ui.line(UiError::key(key));
}

/// `SMSG_ECHO_PARTY_SQUELCH` (`0x572610`): the member's cached name, never queried (`0x57264c`),
/// fills the echo; with none cached nothing shows.
fn on_echo_squelch(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>, names: Res<NameCache>) {
    if let SessionEvent::EchoPartySquelch { guid, silenced } = ev {
        let Some(name) = names.peek(guid) else {
            return;
        };
        let key = if silenced {
            "ERR_PLAYER_SILENCED_ECHO"
        } else {
            "ERR_PLAYER_UNSILENCED_ECHO"
        };
        ui.line(UiError::s(key, name));
    }
}

/// `SMSG_GROUP_UNINVITE` (`0x6cbe10`): the party clear-all, its line, then `CANCEL_SUMMON`.
fn on_uninvited(In(ev): In<SessionEvent>, group: Res<GroupState>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::GroupUninvited = ev {
        let lines = group.apply_uninvited();
        queue_clear_all(&group, &mut ui);
        push_group_lines(&mut *ui, lines);
        // The dungeon finder's party info clear (`0x6cbe1e` -> `0x55b120`).
        ui.world(crate::frames::lfg::clear_party_info);
        crate::frames::summon::cancel(&mut ui);
    }
}

/// The current difficulties before the party clear-all empties the party (`0x52d6e8`).
fn removal_start(group: &GroupState) -> (u32, u32) {
    (
        group.current_dungeon_difficulty(),
        group.current_raid_difficulty(),
    )
}

/// The party clear-all with 1 (`0x52d6e0`) queued as its step, then the lines for a difficulty the
/// emptied party changes (`0x52d87b`).
fn queue_clear_all(group: &GroupState, ui: &mut UiEvents) {
    let lines = group.emptied_party_lines();
    ui.world(clear_all_step);
    push_group_lines(ui, lines);
}

/// The clear-all's step: the targeted clear on each slot whose object is not held, or on a held
/// one's unheld pet (`0x52d7da`, `0x52d7a7`), the writes, then `PARTY_MEMBERS_CHANGED` and
/// `PLAYER_ROLES_ASSIGNED` queued with the frame's unique signals (`0x52d885`, `0x52d88f`).
fn clear_all_step(world: &mut World) {
    let Some(group) = world.get_resource::<GroupState>() else {
        return;
    };
    let slots: Vec<u64> = group.party_slots().map(|m| m.guid).collect();
    for guid in slots {
        clear_departed_target(world, guid);
    }
    let _ = world.resource_mut::<GroupState>().clear_all();
    unique_in(world, "PARTY_MEMBERS_CHANGED");
    unique_in(world, "PLAYER_ROLES_ASSIGNED");
}

/// The current map's raid wording, read at a step.
fn raid_map_kind(map: CurrentRaidMap) -> RaidMap {
    map.kind()
}

/// Queue `event` with the frame's unique signals (`0x615020`) from a step.
fn unique_in(world: &mut World, event: &'static str) {
    if let Some(mut signals) = world.get_non_send_resource_mut::<UniqueSignals>() {
        signals.unique_signal(event);
    }
}

/// The targeted clear (`0x5241b0`) on a member that leaves the party or the roster: their own guid
/// when their object is not held (`0x52d7da`, `0x6d8f0c`, `0x5754dd`), else their charm or summon
/// when that is not held (`0x52d7a7`, `0x6d8ef1`, `0x5754c3`).
fn clear_departed_target(world: &mut World, guid: u64) {
    if let Some(target) = departed_target(world, guid) {
        crate::target::deselect_guid_now(world, target);
    }
}

/// The guid [`clear_departed_target`] clears for `guid`, if any.
fn departed_target(world: &World, guid: u64) -> Option<u64> {
    let index = world.get_resource::<GuidIndex>();
    match index.and_then(|i| i.0.get(&guid).copied()) {
        None => Some(guid),
        Some(entity) => world
            .get::<ObjectStore>(entity)
            .and_then(|s| s.0.unit_pet_guid())
            .filter(|pet| !index.is_some_and(|i| i.0.contains_key(pet))),
    }
}

fn on_leader_changed(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    self_guid: Res<SelfGuid>,
    names: Res<NameCache>,
    commands: Res<NetCommands>,
) {
    if let SessionEvent::GroupLeaderChanged { name } = ev {
        leader_changed(&mut group, &mut *ui, &name, &self_guid, &names, &commands);
    }
}

/// `SMSG_GROUP_DESTROYED` (`0x6cbe40`): its line, the party clear-all, then `CANCEL_SUMMON`. The
/// clear-all runs as the step after the line (`0x6cbe4b` before `0x6cbe55`).
fn on_destroyed(In(ev): In<SessionEvent>, group: Res<GroupState>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::GroupDestroyed = ev {
        if let Some(line) = group.destroyed_line() {
            ui.line(line);
        }
        queue_clear_all(&group, &mut ui);
        // The dungeon finder's party info clear (`0x6cbe5a` -> `0x55b120`).
        ui.world(crate::frames::lfg::clear_party_info);
        crate::frames::summon::cancel(&mut ui);
    }
}

/// What `SMSG_GROUP_LIST` reads before its first write (`0x6d8a75`-`0x6d8b3a`, `0x574f36`).
#[derive(Clone, Copy)]
struct ListBefore {
    /// The current difficulties.
    difficulty: (u32, u32),
    /// The party leader and our role byte.
    leader: u64,
    roles: u8,
    /// The party slots held.
    slots: u32,
    /// Whether a raid roster was held, and its rank-2 row.
    roster: bool,
    raid_leader: u64,
    /// Whether a slot or a roster was held before the clear-all (`0x6d8b21`, `0x6d8b53`).
    held: bool,
    /// The real party counted and the real raid did not: a conversion's start (`0x6d8d4c`).
    party_only: bool,
}

/// One `SMSG_GROUP_LIST`'s inputs past the member loop, carried from step to step.
struct ListTail {
    group_type: u8,
    own_flags: u8,
    own_assignments: u8,
    own_roles: u8,
    members: Vec<GroupMemberEntry>,
    /// The list's row count, kept once the rows are written.
    rows: usize,
    leader: u64,
    loot: Option<GroupLootInfo>,
    difficulties: Option<benilla_protocol::messages::GroupDifficulties>,
    lfg_restricted: bool,
    lfg_slot: u32,
    lfg_status: u8,
    battleground: bool,
    before: ListBefore,
    /// The old roster's rows (ours among them), empty with no roster held.
    old_roster: Vec<u64>,
    /// The new-group line, and each held slot that leaves with its line when its name is cached
    /// (`0x6d8e7b`).
    lines: Vec<UiError>,
    departed: Vec<(u64, Option<UiError>)>,
    raid_lines: Vec<UiError>,
    /// The roster lines whose name is still to come, registered at the rebuild's line step.
    line_waits: Vec<(u64, &'static str)>,
    roster: RosterStep,
    invite_accept: bool,
    /// Whether the loot setter moved a field so far.
    loot_changed: bool,
}

impl ListTail {
    fn raid(&self) -> bool {
        self.group_type == GROUPTYPE_RAID
    }
}

/// `SMSG_GROUP_LIST` (`0x6d8870`), each write at its step between 12340's raises: the before-state
/// and the clear-all with 0 (`0x6d8b43`) here; then per seat its join line (`0x6d8c64`) and the
/// seat (`0x6d8cc9`); then [`list_after_loop`], [`list_loot`], [`list_roster`] and [`list_end`].
fn on_list(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    self_guid: Res<SelfGuid>,
    names: Res<NameCache>,
    // Real: the stale window is wall-clock seconds (`0x6d8945`).
    clock: Res<Time<Real>>,
) {
    let SessionEvent::GroupList {
        group_type,
        own_flags,
        own_assignments,
        own_roles,
        members,
        leader,
        loot,
        difficulties,
        lfg_restricted,
        lfg_slot,
        lfg_status,
        battleground,
        group_guid,
        counter,
        ..
    } = ev
    else {
        return;
    };
    if group.list_is_stale(battleground, group_guid, counter, clock.elapsed_secs_f64()) {
        debug!("ui_party: stale group list {group_guid:#x} #{counter} skipped");
        return;
    }
    let old_slots: Vec<u64> = group.party_slots().map(|m| m.guid).collect();
    let roster = group.in_raid();
    let before = ListBefore {
        difficulty: removal_start(&group),
        leader: group.leader,
        roles: group.own_roles,
        slots: old_slots.len() as u32,
        roster,
        raid_leader: group.raid_leader,
        held: !old_slots.is_empty() || roster,
        party_only: group.real_party_members != 0 && group.real_raid_members == 0,
    };
    let old_roster: Vec<u64> = if roster {
        group
            .members
            .iter()
            .map(|m| m.guid)
            .chain(self_guid.0)
            .collect()
    } else {
        Vec::new()
    };
    let (shown, seats, line_waits) = group.plan_list(
        group_type,
        own_flags,
        &members,
        leader,
        self_guid.0,
        false,
        battleground,
        Some(&names),
    );
    // A party list's leaves, the held slots it no longer seats, as the plan names them.
    let departed = if group_type == GROUPTYPE_RAID {
        Vec::new()
    } else {
        old_slots
            .iter()
            .copied()
            .filter(|g| !seats.iter().any(|(m, _)| m.guid == *g))
            .map(|g| (g, names.peek(g).map(|n| UiError::s("ERR_LEFT_GROUP_S", n))))
            .collect()
    };
    // The clear-all with 0 (`0x6d8b43`): no targeted clear and no tail.
    let _ = group.clear_all();
    let mut joins = shown.joined.into_iter();
    for (m, joined) in seats {
        if joined {
            if let Some(line) = joins.next() {
                ui.line(line);
            }
        }
        ui.world(move |world| seat_step(world, m));
    }
    let tail = ListTail {
        group_type,
        own_flags,
        own_assignments,
        own_roles,
        rows: members.len(),
        members,
        leader,
        loot,
        difficulties,
        lfg_restricted,
        lfg_slot,
        lfg_status,
        battleground,
        before,
        old_roster,
        // Held, the plan's lines are the leaves, which `departed` carries with their clears.
        lines: if before.held { Vec::new() } else { shown.lines },
        departed,
        raid_lines: shown.raid_lines,
        line_waits,
        roster: shown.roster,
        invite_accept: shown.invite_accept,
        loot_changed: false,
    };
    ui.world(move |world| list_after_loop(world, tail));
}

/// One seat of the member loop (`0x52d410`): the slot and its record, the stats request for a new
/// member we hold no object for, the targeted clear on an offline one (`0x52d626`), then the name
/// asked with its callback (`0x52d667`), never cancelled.
fn seat_step(world: &mut World, m: GroupMemberEntry) {
    let guid = m.guid;
    let offline = world
        .run_system_cached_with(seat_member, m)
        .unwrap_or(false);
    if offline {
        crate::target::deselect_guid_now(world, guid);
    }
    let _ = world.run_system_cached_with(register_party_name, guid);
}

fn seat_member(
    In(m): In<GroupMemberEntry>,
    mut group: ResMut<GroupState>,
    index: Res<GuidIndex>,
    commands: Res<NetCommands>,
) -> bool {
    if m.guid == 0 || group.party.len() >= 4 {
        return false;
    }
    let online = m.listed_online();
    group.seat(&m);
    seat_new_records(&mut group, &[(m.guid, online)], &index, &commands);
    !online
}

fn register_party_name(
    In(guid): In<u64>,
    names: Res<NameCache>,
    mut name_waits: Option<ResMut<crate::units::names::NameWaits>>,
    commands: Res<NetCommands>,
) {
    if names.resolve(guid, &commands).is_none() {
        if let Some(waits) = name_waits.as_deref_mut() {
            wait(waits, guid, NameWait::Party);
        }
    }
}

/// Link the group's `wait` on `guid`'s record, at the tail of every module's (`0x67d7df` -> `0x66ccb0`).
fn wait(waits: &mut crate::units::names::NameWaits, guid: u64, wait: NameWait) {
    waits.wait(
        crate::units::names::NameKey::Player(guid),
        crate::units::names::NameWait::Party(wait),
    );
}

/// Link `wait` on `guid`'s record through the world's name wait list.
fn wait_in(world: &mut World, guid: u64, w: NameWait) {
    if let Some(mut waits) = world.get_resource_mut::<crate::units::names::NameWaits>() {
        wait(&mut waits, guid, w);
    }
}

/// The list past its member loop (`0x6d8d42`-`0x6d8e87`): the real counts, with
/// `PARTY_CONVERTED_TO_RAID` queued (`0x6d8d5c`); the leader setter (`0x6d8d94` -> `0x52bc80`); the
/// LFG-restricted setter, which fires (`0x52c0f8`); the threat warning's signals (`0x6d8db2`);
/// `PARTY_MEMBERS_CHANGED` queued (`0x6d8dbc`);
/// the chime, the new-group line (`0x6d8e08`) and each leave line followed by its targeted clear
/// (`0x6d8e87`, `0x6d8f10`).
fn list_after_loop(world: &mut World, tail: ListTail) {
    let Some(mut group) = world.get_resource_mut::<GroupState>() else {
        return;
    };
    let mut converted = false;
    if !tail.battleground {
        group.set_real_counts(tail.raid(), tail.rows, tail.leader);
        converted = tail.raid() && tail.before.party_only && group.real_raid_members != 0;
    }
    // The clear-all zeroed the leader, so every list naming one signals (`0x52bce4`).
    let led = group.set_party_leader(tail.leader);
    // The dungeon finder's slot setter (`0x6d8d9d` -> `0x52c0a0`): against the slot the clear-all
    // just zeroed, so every list naming a slot fires `LFG_UPDATE`.
    let lfg_moved = group.lfg_slot != tail.lfg_slot;
    group.lfg_slot = tail.lfg_slot;
    let restricted = group.set_lfg_restricted(tail.lfg_restricted);
    if converted {
        unique_in(world, "PARTY_CONVERTED_TO_RAID");
    }
    if led {
        unique_in(world, "PARTY_LEADER_CHANGED");
    }
    unique_in(world, "PARTY_MEMBERS_CHANGED");
    let Some(mut ui) = world.get_resource_mut::<UiEvents>() else {
        return;
    };
    // The slot setter fires `LFG_UPDATE` (`0x6d8d9d` -> `0x52c0ba`).
    if lfg_moved {
        ui.fire("LFG_UPDATE", Vec::new());
    }
    if restricted {
        ui.fire("PARTY_LFG_RESTRICTED", Vec::new());
    }
    // `0x6d8db2` -> `0x521be0`, on every list, the empty one included.
    crate::frames::threat::fire_warning_events(&mut ui);
    // The chime (`0x6d8dd5`), behind both setters' events and ahead of the new-group line (`0x6d8e08`).
    if tail.invite_accept {
        ui.world(|world| {
            let cue = benilla_ui::script::SoundRequest::KitName(INVITE_ACCEPT_SOUND.to_string());
            crate::sound::ui::play_request(world, cue);
        });
    }
    let mut tail = tail;
    push_group_lines(&mut *ui, std::mem::take(&mut tail.lines));
    for (guid, line) in std::mem::take(&mut tail.departed) {
        if let Some(line) = line {
            ui.line(line);
        }
        ui.world(move |world| clear_departed_target(world, guid));
    }
    ui.world(move |world| list_loot(world, tail));
}

/// The list's own fields for a list with rows (`0x6d8f83`-`0x6d8f9b`: our flags and role byte),
/// then the loot setter, forced onto no held group (`0x6d8faf` -> `0x52bd90`); a list with none
/// runs the loot reset (`0x6d8fd6` -> `0x52d8a0`).
fn list_loot(world: &mut World, tail: ListTail) {
    let Some(mut group) = world.get_resource_mut::<GroupState>() else {
        return;
    };
    match tail.loot.filter(|_| tail.rows != 0) {
        Some(new) => {
            group.own_assignments = tail.own_assignments;
            group.own_roles = tail.own_roles;
            // The dungeon finder's status byte (`0x6d8f9b`).
            group.lfg_flags = tail.lfg_status;
            loot_method_step(world, tail, new);
        }
        None => {
            // Method group, nobody, uncommon, then the opt-out cleared with its send (`0x52d8c1`
            // -> `0x52cb40`); nothing signals.
            group.loot = None;
            group.opt_out_of_loot = false;
            if let Some(commands) = world.get_resource::<NetCommands>() {
                let _ = commands.0.send(ClientCommand::OptOutOfLoot { on: false });
            }
            list_roster(world, tail);
        }
    }
}

/// The stored loot, the reset's while none is (`0x52d8a0`).
fn stored_loot(group: &mut GroupState) -> &mut GroupLootInfo {
    group.loot.get_or_insert(GroupLootInfo {
        method: 3,
        master: 0,
        threshold: 2,
    })
}

/// The loot setter's method leg (`0x52bd90`): a changed or forced method is written, then its line
/// shows (`0x52bddf`).
fn loot_method_step(world: &mut World, mut tail: ListTail, new: GroupLootInfo) {
    let force = !tail.before.held;
    let mut group = world.resource_mut::<GroupState>();
    let stored = stored_loot(&mut group);
    let mut line = None;
    if force || stored.method != new.method {
        stored.method = new.method;
        line = match new.method {
            0 => Some("ERR_SET_LOOT_FREEFORALL"),
            1 => Some("ERR_SET_LOOT_ROUNDROBIN"),
            2 => Some("ERR_SET_LOOT_MASTER"),
            3 => Some("ERR_SET_LOOT_GROUP"),
            4 => Some("ERR_SET_LOOT_NBG"),
            _ => None,
        };
        tail.loot_changed = true;
    }
    let mut ui = world.resource_mut::<UiEvents>();
    if let Some(key) = line {
        ui.line(UiError::key(key));
    }
    ui.world(move |world| loot_master_step(world, tail, new));
}

/// The master leg: a changed or forced looter is written; under master loot it shows
/// `ERR_NEW_LOOT_MASTER_S` with its cached name, or registers the name's callback (`0x52be2f`).
fn loot_master_step(world: &mut World, mut tail: ListTail, new: GroupLootInfo) {
    let force = !tail.before.held;
    let mut line = None;
    let moved = {
        let group = world.resource::<GroupState>();
        force || group.loot.map_or(0, |l| l.master) != new.master
    };
    if moved {
        stored_loot(&mut world.resource_mut::<GroupState>()).master = new.master;
        if new.master != 0 && new.method == 2 {
            let name = world
                .run_system_cached_with(resolve_name, new.master)
                .ok()
                .flatten();
            match name {
                Some(name) => line = Some(UiError::s("ERR_NEW_LOOT_MASTER_S", &name)),
                None => wait_in(world, new.master, NameWait::Master),
            }
        }
        tail.loot_changed = true;
    }
    let mut ui = world.resource_mut::<UiEvents>();
    if let Some(line) = line {
        ui.line(line);
    }
    ui.world(move |world| loot_threshold_step(world, tail, new));
}

/// A player's cached name, asked when missing.
fn resolve_name(
    In(guid): In<u64>,
    names: Res<NameCache>,
    commands: Res<NetCommands>,
) -> Option<String> {
    names.resolve(guid, &commands).map(str::to_string)
}

/// The threshold leg: a changed or forced threshold is written, then its line shows (`0x52beae`);
/// any leg's change queues `PARTY_LOOT_METHOD_CHANGED` (`0x52be73`, `0x52bebb`). The list's
/// difficulties are written at the next step, once the setter returns (`0x6d8fc3`).
fn loot_threshold_step(world: &mut World, mut tail: ListTail, new: GroupLootInfo) {
    let force = !tail.before.held;
    let mut group = world.resource_mut::<GroupState>();
    let stored = stored_loot(&mut group);
    let moved = force || stored.threshold != new.threshold;
    if moved {
        stored.threshold = new.threshold;
        tail.loot_changed = true;
    }
    if tail.loot_changed {
        unique_in(world, "PARTY_LOOT_METHOD_CHANGED");
    }
    let mut ui = world.resource_mut::<UiEvents>();
    if moved {
        ui.line(UiError::args(
            "ERR_SET_LOOT_THRESHOLD_S",
            vec![benilla_ui::frames::action::errors::FillArg::Global(
                format!("ITEM_QUALITY{}_DESC", new.threshold),
            )],
        ));
    }
    ui.world(move |world| {
        // The list's difficulties after the loot setter returns (`0x6d8fc3`-`0x6d8fce`).
        if let Some(d) = tail.difficulties {
            world.resource_mut::<GroupState>().difficulties = d;
        }
        list_roster(world, tail);
    });
}

/// The raid roster's leg: a raid list's rebuild (`0x6d9072` -> `0x574f10`), whose lines show
/// before its write; a party list's clear when a roster is held or no slot is seated
/// (`0x6d907f`-`0x6d908c` -> `0x572f90`), whose line shows before its write; otherwise the wire
/// list's write alone.
fn list_roster(world: &mut World, mut tail: ListTail) {
    match tail.roster {
        RosterStep::Rebuilt { .. } | RosterStep::Cleared { .. } => {
            // A line whose name missed registers its callback at its step (`0x575062`, `0x575169`).
            for (guid, key) in std::mem::take(&mut tail.line_waits) {
                let _ = world.run_system_cached_with(resolve_name, guid);
                wait_in(world, guid, NameWait::Line(key));
            }
            let lines = std::mem::take(&mut tail.raid_lines);
            let mut ui = world.resource_mut::<UiEvents>();
            // The rebuild's head triggers Raid Groups (`0x574f2c`): its count holds us, never 0 (`0x6d9038`).
            if let RosterStep::Rebuilt { .. } = tail.roster {
                crate::frames::tutorial::queue_trigger(
                    &mut ui,
                    crate::frames::tutorial::id::RAID_GROUPS,
                );
            }
            push_group_lines(&mut *ui, lines);
            if let RosterStep::Rebuilt { .. } = tail.roster {
                ui.world(move |world| roster_rebuild(world, tail));
            } else {
                ui.world(move |world| roster_clear(world, tail));
            }
        }
        RosterStep::None => {
            let members = std::mem::take(&mut tail.members);
            world.resource_mut::<GroupState>().write_roster(
                tail.group_type,
                tail.own_flags,
                members,
            );
            list_end(world, tail);
        }
    }
}

/// The rebuild's write and its tail (`0x574f10`): the old roster's name registrations cancelled
/// while a count is pending (`0x574f7a`), the rows written, each row's name asked with its
/// callback, ours among them, counting the misses (`0x5753b5`); the targeted clear on each removed
/// row (`0x5754dd`, `0x5754c3`); the stats request for each added row we hold no object for;
/// `RAID_ROSTER_UPDATE` with no name pending (`0x575608`), `PLAYER_ROLES_ASSIGNED` (`0x575616`),
/// the board ask onto a roster that was empty (`0x57561e`-`0x57565e`) and the ready check's
/// roster leg with the removed rows and the old rank-2 row (`0x57568f`).
fn roster_rebuild(world: &mut World, mut tail: ListTail) {
    let members = std::mem::take(&mut tail.members);
    let me = world.get_resource::<SelfGuid>().and_then(|s| s.0);
    let rows: Vec<(u64, bool)> = members
        .iter()
        .map(|m| (m.guid, m.listed_online()))
        .collect();
    // The old rows are walked for departures only when the roster was last rebuilt off a list of
    // this one's battleground bit (`0x575113`-`0x57511e`); the bit is then stored (`0x5751df`).
    let departures = world.resource::<GroupState>().roster_battleground == Some(tail.battleground);
    let removed: Vec<u64> = tail
        .old_roster
        .iter()
        .copied()
        .filter(|g| departures && Some(*g) != me && !rows.iter().any(|(r, _)| r == g))
        .collect();
    if world.resource::<GroupState>().raid_names_pending != 0 {
        if let Some(mut waits) = world.get_resource_mut::<crate::units::names::NameWaits>() {
            for &guid in &tail.old_roster {
                waits.cancel_on(crate::units::names::NameKey::Player(guid), |w| {
                    w == crate::units::names::NameWait::Party(NameWait::Raid)
                });
            }
        }
    }
    {
        let mut group = world.resource_mut::<GroupState>();
        group.roster_battleground = Some(tail.battleground);
        group.raid_names_pending = 0;
        group.write_roster(tail.group_type, tail.own_flags, members);
        // Our row off the active player at list time (`0x6d9002`); without one the stored row stands.
        group.raid_self = me.or(group.raid_self);
    }
    let guids: Vec<u64> = rows.iter().map(|(g, _)| *g).chain(me).collect();
    for guid in guids {
        let missed = world
            .run_system_cached_with(resolve_name, guid)
            .ok()
            .flatten()
            .is_none();
        if missed {
            wait_in(world, guid, NameWait::Raid);
            world.resource_mut::<GroupState>().raid_names_pending += 1;
        }
    }
    for &guid in &removed {
        clear_departed_target(world, guid);
    }
    let _ = world.run_system_cached_with(seat_rows, rows);
    let pending = world.resource::<GroupState>().raid_names_pending;
    let removed_rows = removed.len() as u32;
    let old_leader = if tail.before.roster {
        tail.before.raid_leader
    } else {
        0
    };
    let mut ui = world.resource_mut::<UiEvents>();
    if pending == 0 {
        ui.fire("RAID_ROSTER_UPDATE", Vec::new());
    }
    ui.fire("PLAYER_ROLES_ASSIGNED", Vec::new());
    if !tail.before.roster {
        ui.world(ask_raid_targets);
    }
    ui.write(move |s| s.ready_check_roster_update(removed_rows, old_leader));
    ui.world(move |world| list_end(world, tail));
}

/// The record leg for every row at the rebuild: a new row's placeholder and its stats request.
fn seat_rows(
    In(rows): In<Vec<(u64, bool)>>,
    mut group: ResMut<GroupState>,
    index: Res<GuidIndex>,
    commands: Res<NetCommands>,
) {
    seat_new_records(&mut group, &rows, &index, &commands);
}

/// The roster clear (`0x572f90`): a held roster's count zeroed and `RAID_ROSTER_UPDATE`, then the
/// board emptied (`0x573007`) and `RAID_TARGET_UPDATE` and `PLAYER_ROLES_ASSIGNED` fired
/// (`0x573056`, `0x573062`). The pending name count is left (`[0xbeb618]`).
fn roster_clear(world: &mut World, mut tail: ListTail) {
    let members = std::mem::take(&mut tail.members);
    world
        .resource_mut::<GroupState>()
        .write_roster(tail.group_type, tail.own_flags, members);
    let mut ui = world.resource_mut::<UiEvents>();
    if let RosterStep::Cleared { dropped: true } = tail.roster {
        ui.fire("RAID_ROSTER_UPDATE", Vec::new());
    }
    ui.world(|world| {
        world.resource_mut::<GroupState>().raid_targets = [0; 8];
        let mut ui = world.resource_mut::<UiEvents>();
        ui.fire("RAID_TARGET_UPDATE", Vec::new());
        ui.fire("PLAYER_ROLES_ASSIGNED", Vec::new());
    });
    ui.world(move |world| list_end(world, tail));
}

/// The list's end: a party list with rows onto no held group asks for the board
/// (`0x6d9091`-`0x6d90d6`); the quest givers are re-asked when the raid roster came or went with
/// our object held (`0x6d90fb`-`0x6d9165`); the difficulty lines (`0x6d91c9`); `PLAYER_ROLES_ASSIGNED`
/// on a role change (`0x6d91e7`); then the bar's refresh (`0x6d91ef`) and the ready check's party
/// leg with the slots lost and the old leader (`0x6d920f`).
fn list_end(world: &mut World, tail: ListTail) {
    if !tail.raid() && tail.rows != 0 && !tail.before.held {
        ask_raid_targets(world);
    }
    let me = world.get_resource::<SelfGuid>().and_then(|s| s.0);
    let me_held = me.is_some_and(|me| {
        world
            .get_resource::<GuidIndex>()
            .is_some_and(|i| i.0.contains_key(&me))
    });
    let kind = world
        .run_system_cached(raid_map_kind)
        .unwrap_or(RaidMap::Other);
    let group = world.resource::<GroupState>();
    let flipped = tail.before.roster != group.in_raid();
    let (dungeon, raid) = tail.before.difficulty;
    let lines = group.difficulty_lines(dungeon, raid, &kind);
    let roles_moved = tail.before.roles != group.own_roles;
    let lost = tail
        .before
        .slots
        .saturating_sub(group.party_slots().count() as u32);
    if flipped && me_held {
        crate::units::quest_markers::ask_all(world);
    }
    let old_leader = tail.before.leader;
    // The join edge (`0x6d918a`): nothing held before and a member seated, or a first raid.
    let joining = (!tail.before.held && tail.rows != 0) || (!tail.before.roster && tail.raid());
    let mut ui = world.resource_mut::<UiEvents>();
    // The dungeon finder's party join (`0x6d91bc` -> `0x559310`), ahead of the difficulty lines.
    if joining {
        ui.world(crate::frames::lfg::joining_party);
    }
    push_group_lines(&mut *ui, lines);
    if roles_moved {
        ui.fire("PLAYER_ROLES_ASSIGNED", Vec::new());
    }
    ui.world(crate::frames::action::usable_cache::step(
        crate::frames::action::usable_cache::Pass::Bar,
    ));
    ui.write(move |s| s.ready_check_roster_update(lost, old_leader));
}

/// `MSG_RAID_TARGET_UPDATE` with mode `0xff`, the board ask (`0x6d90b9`-`0x6d90d6`), at its step.
fn ask_raid_targets(world: &mut World) {
    if let Some(commands) = world.get_resource::<NetCommands>() {
        let _ = commands.0.send(ClientCommand::RequestRaidTargets);
    }
}

/// `SMSG_REAL_GROUP_UPDATE` (`0x6cc300`): the real counts, then `PARTY_MEMBERS_CHANGED` queued
/// with the frame's unique signals (`0x6cc392`).
fn on_real_group_update(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut signals: Signals,
) {
    if let SessionEvent::RealGroupUpdate {
        flags,
        count,
        leader,
    } = ev
    {
        group.apply_real_group_update(flags, count, leader);
        unique(&mut signals, "PARTY_MEMBERS_CHANGED");
    }
}

/// `SMSG_PARTY_COMMAND_RESULT` (`0x6cbec0`); our leave's ack runs the party clear-all before its
/// line and ends in `CANCEL_SUMMON` (`0x6cbf14`-`0x6cbf2e`).
fn on_command_result(In(ev): In<SessionEvent>, group: Res<GroupState>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::PartyCommandResult {
        operation,
        member,
        result,
        value,
    } = ev
    {
        let line = group.apply_command_result(operation, &member, result, value);
        let left = operation == party_operation::LEAVE && result == party_result::OK;
        if left {
            queue_clear_all(&group, &mut ui);
        }
        let swap_failed =
            operation == party_operation::SWAP && result == party_result::IN_COMBAT_OR_SWAP_FAILED;
        // By key, so the catalog row picks the surface; `None` is the reference's silence.
        if let Some(line) = line {
            ui.line(line);
        }
        // A failed swap's line, then `RAID_ROSTER_UPDATE` (`0x6cc255`).
        if swap_failed {
            ui.fire("RAID_ROSTER_UPDATE", Vec::new());
        }
        // The kick vote's reason ask, naming the member, with no line (`0x6cc274`).
        if result == party_result::VOTE_KICK_REASON_NEEDED {
            ui.fire(
                "VOTE_KICK_REASON_NEEDED",
                vec![benilla_ui::script::ScriptValue::Str(member.clone())],
            );
        }
        if left {
            // The dungeon finder's party info clear (`0x6cbf22` -> `0x55b120`).
            ui.world(crate::frames::lfg::clear_party_info);
            crate::frames::summon::cancel(&mut ui);
        }
    }
}

/// `SMSG_PARTY_MEMBER_STATS` and `_FULL` (`0x6cf9b0`): the record patched, then `UNIT_AURA` queued
/// for the member when its aura block moved (`0x6cf808`) and, with a pet named, for the pet when
/// the pet's block moved (`0x6cf941`), each fired at the frame's flush.
fn on_member_stats(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut arena: Option<ResMut<crate::frames::arena::ArenaOpponents>>,
    signals: Option<NonSendMut<crate::ui_host::script::live::UniqueSignals>>,
    (mut ui, vehicles): (
        ResMut<crate::ui_host::script::live::UiEvents>,
        Option<Res<crate::units::vehicle::VehicleTables>>,
    ),
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
) {
    if let SessionEvent::PartyMemberStats { guid, full, info } = ev {
        // `0x6cf9fa`: the arena byte adds the opponent (and its pet, `0x6cfc45`) before the
        // record is read (`0x6cfa1d`), stored (`0x6cfdfe`) and dispatched.
        let opponent_added = info.arena_opponent
            && arena.as_deref_mut().is_some_and(|arena| {
                crate::frames::arena::add_from_stats(
                    arena,
                    guid,
                    info.pet_guid,
                    &crate::frames::arena::pet_of(&index, &stores),
                    &mut ui,
                );
                true
            });
        // `0x6cfda4`-`0x6cfdd2`: a newly streamed arena opponent forces a full change mask once.
        let forced = arena
            .as_deref_mut()
            .is_some_and(|a| a.take_force_refresh(guid));
        // Only a full packet or one carrying a block can move one.
        let moves = forced || full || info.auras.is_some() || info.pet_auras.is_some();
        let before = moves.then(|| group.aura_blocks(guid));
        // The stored record's seat id, 0 with no record: the change mask's seat bit `0x80000` is
        // the old record's seat against the new (`0x6cfd79` -> `0x6cba60`, `+0x308`), not the
        // packet's own flag.
        let seat_of = |group: &GroupState| {
            group
                .stats
                .get(&guid)
                .and_then(|s| s.vehicle_seat)
                .unwrap_or(0)
        };
        let seat_before = seat_of(&group);
        let old = group.stats.get(&guid).cloned().unwrap_or_default();
        // An opponent's own record (`0x5497c0`), which no roster write drops. After an add it is
        // a later step, so the add's `"seen"` listeners read the record as it stood.
        if opponent_added {
            let info = info.clone();
            ui.world(move |world| {
                if let Some(mut arena) =
                    world.get_resource_mut::<crate::frames::arena::ArenaOpponents>()
                {
                    arena.merge_stats(guid, full, &info);
                }
            });
        } else if let Some(arena) = arena.as_deref_mut() {
            arena.merge_stats(guid, full, &info);
        }
        group.apply_stats(guid, full, *info);
        let seat_after = seat_of(&group);
        // The dispatch after the record's store (`0x6cfe4d` -> `0x6cf740`): the member's and its
        // pet's signals, the auras' queued, then the seat's arm for a member whose seat moved.
        if let Some(new) = group.stats.get(&guid) {
            member_stat_signals(&mut ui, guid, &old, new, forced);
        }
        // The pet's model arm (`0x6cf8a8` -> `0x512b50` -> `0x618110`), between the member's aura
        // arm and its pet's: `UNIT_PORTRAIT_UPDATE` then `UNIT_MODEL_CHANGED`, unique (`0x61814e`, `0x618161`).
        let pet_model = group.stats.get(&guid).and_then(|new| {
            let pet = new.pet_guid.unwrap_or(0);
            (pet != 0 && (forced || old.pet_model_id.unwrap_or(0) != new.pet_model_id.unwrap_or(0)))
                .then_some(pet)
        });
        if let Some(mut signals) = signals {
            let after = group.aura_blocks(guid);
            if forced || before.as_ref().is_some_and(|before| before.0 != after.0) {
                signals.unique_unit_signal(guid, "UNIT_AURA");
            }
            if let Some(pet) = pet_model {
                signals.unique_unit_signal(pet, "UNIT_PORTRAIT_UPDATE");
                signals.unique_unit_signal(pet, "UNIT_MODEL_CHANGED");
            }
            if after.2 != 0 && (forced || before.as_ref().is_some_and(|before| before.1 != after.1))
            {
                signals.unique_unit_signal(after.2, "UNIT_AURA");
            }
        }
        if let Some(vehicles) = vehicles
            .as_deref()
            .filter(|_| forced || seat_after != seat_before)
        {
            crate::units::vehicle::party_seat_events(&mut ui, vehicles, guid, seat_after);
        }
    }
}

/// The stats dispatch's unit signals (`0x6cf740`), each to every token naming its unit: the status
/// word moved signals health and the power type's event in place of their own arms (`0x6cf743`);
/// then level, health, maximum health, the power type, power and maximum, the faction on status
/// bits `0x12`, `UNIT_PET` on a new pet guid (`0x6cf876`); with a pet named, its name update
/// (`0x6cf8a0` -> `0x512b00`) and its health, power and their maxima. Status bit `0x20` is the
/// mask's high bit (`0x6cfad2`), which the mask test (`0x6cf743`) does not see: compares ignore it.
fn member_stat_signals(
    ui: &mut UiEvents,
    guid: u64,
    old: &benilla_protocol::messages::PartyMemberStatsInfo,
    new: &benilla_protocol::messages::PartyMemberStatsInfo,
    forced: bool,
) {
    let power = |ty: Option<u8>| crate::frames::unit::power_event(ty.unwrap_or(0));
    let max_power = |ty: Option<u8>| crate::frames::unit::max_power_event(ty.unwrap_or(0));
    let mut signal = |unit: u64, event: Option<&'static str>| {
        if let Some(event) = event {
            ui.unit_signal(unit, event, Vec::new());
        }
    };
    // Status bit `0x20` comes from the mask's high bit (`0x6cfad2`), not the dispatch mask.
    let status =
        |r: &benilla_protocol::messages::PartyMemberStatsInfo| r.status.unwrap_or(0) & !0x20;
    let status_moved = forced || status(old) != status(new);
    if status_moved {
        signal(guid, Some("UNIT_HEALTH"));
        signal(guid, power(new.power_type));
    }
    if forced || old.level.unwrap_or(0) != new.level.unwrap_or(0) {
        signal(guid, Some("UNIT_LEVEL"));
    }
    if !status_moved && old.cur_hp.unwrap_or(0) != new.cur_hp.unwrap_or(0) {
        signal(guid, Some("UNIT_HEALTH"));
    }
    if forced || old.max_hp.unwrap_or(0) != new.max_hp.unwrap_or(0) {
        signal(guid, Some("UNIT_MAXHEALTH"));
    }
    if forced || old.power_type.unwrap_or(0) != new.power_type.unwrap_or(0) {
        signal(guid, Some("UNIT_DISPLAYPOWER"));
    }
    if !status_moved && old.cur_power.unwrap_or(0) != new.cur_power.unwrap_or(0) {
        signal(guid, power(new.power_type));
    }
    if forced || old.max_power.unwrap_or(0) != new.max_power.unwrap_or(0) {
        signal(guid, max_power(new.power_type));
    }
    if (status(old) ^ status(new)) & 0x12 != 0 {
        signal(guid, Some("UNIT_FACTION"));
    }
    if forced || old.pet_guid.unwrap_or(0) != new.pet_guid.unwrap_or(0) {
        signal(guid, Some("UNIT_PET"));
    }
    let pet = new.pet_guid.unwrap_or(0);
    if pet == 0 {
        return;
    }
    if forced || old.pet_name != new.pet_name {
        signal(pet, Some("UNIT_NAME_UPDATE"));
    }
    if forced || old.pet_cur_hp.unwrap_or(0) != new.pet_cur_hp.unwrap_or(0) {
        signal(pet, Some("UNIT_HEALTH"));
    }
    if forced || old.pet_max_hp.unwrap_or(0) != new.pet_max_hp.unwrap_or(0) {
        signal(pet, Some("UNIT_MAXHEALTH"));
    }
    if forced || old.pet_power_type.unwrap_or(0) != new.pet_power_type.unwrap_or(0) {
        signal(pet, Some("UNIT_DISPLAYPOWER"));
    }
    if forced || old.pet_cur_power.unwrap_or(0) != new.pet_cur_power.unwrap_or(0) {
        signal(pet, power(new.pet_power_type));
    }
    if forced || old.pet_max_power.unwrap_or(0) != new.pet_max_power.unwrap_or(0) {
        signal(pet, max_power(new.pet_power_type));
    }
}

/// `MSG_RAID_TARGET_UPDATE` (`0x5743b0`): the board's writes, then `RAID_TARGET_UPDATE` once per
/// packet (`0x57449b`), then, after a one-mark update naming its setter, the last pair's target, when
/// nonzero, gets the `CHAT_MSG_TARGETICONS` line (`0x5744cf` -> `0x50b0f0`): only for a target we
/// hold, with the setter's name cached, never queried. The target is named with `follow` on
/// (`0x50b153` -> `0x4fd0e0` -> `0x72a000`), so an image-aura holder reads as its caster.
#[allow(clippy::too_many_arguments)] // one handler's full input set
fn on_raid_target(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    names: Res<NameCache>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
    commands: Res<NetCommands>,
    images: (
        Query<&crate::units::unit_auras::UnitAuras>,
        Option<Res<crate::frames::action::Spells>>,
        Option<Res<crate::game_world::go_templates::GameObjectTemplates>>,
    ),
) {
    let (auras, spells, go_templates) = images;
    let notice = match ev {
        SessionEvent::RaidTargetSet { setter, marks } => {
            group.apply_raid_targets(&marks);
            marks.last().copied().and_then(|(icon, target)| {
                if setter == 0 || target == 0 {
                    return None;
                }
                index.0.get(&target).and_then(|e| stores.get(*e).ok())?;
                let setter = names.peek(setter)?.to_string();
                let in_view = |g: u64| index.0.get(&g).copied();
                let target = crate::units::nameplates::resolve_unit_name(
                    target,
                    true,
                    |g| in_view(g).and_then(|e| stores.get(e).ok()),
                    |g| in_view(g).and_then(|e| auras.get(e).ok()),
                    |id| {
                        spells
                            .as_deref()
                            .and_then(|s| s.catalog.get(id))
                            .map(|d| d.effect_apply_aura)
                    },
                    &names,
                    go_templates.as_deref(),
                    &commands,
                );
                Some((setter, icon, MarkTarget::of(target)))
            })
        }
        SessionEvent::RaidTargetList { entries } => {
            group.apply_raid_target_list(&entries);
            None
        }
        _ => return,
    };
    ui.fire("RAID_TARGET_UPDATE", Vec::new());
    if let Some((setter, icon, target)) = notice {
        ui.world(move |world| target_icon_line(world, &setter, icon, target));
    }
}

/// The mark line (`0x50b0f0`): `TARGET_ICON_SET` over the setter's name twice, the icon's number
/// and the target's name, added through the chat add. While the name resolves it is the unit name's
/// text for a unit it cannot name (`0x50b153` -> `0x4fd0e0` -> `0x72a24d`-`0x72a267`).
fn target_icon_line(world: &mut World, setter: &str, icon: u8, target: MarkTarget) {
    let Some(script) = world.get_non_send_resource::<benilla_ui::script::UiScript>() else {
        return;
    };
    let get = |key: &str| {
        let text = script.lua().globals().get::<String>(key).ok();
        text.filter(|t| !t.is_empty())
    };
    let Some(template) = get("TARGET_ICON_SET") else {
        return;
    };
    let target = match target {
        MarkTarget::Named(name) => name,
        MarkTarget::Unknown => script.unknown_being(),
        MarkTarget::UnknownObject => script.unknown_object(),
    };
    let text = benilla_ui::strings::fill(
        &template,
        &[
            benilla_ui::strings::Arg::S(setter),
            benilla_ui::strings::Arg::S(setter),
            benilla_ui::strings::Arg::D(i64::from(icon) + 1),
            benilla_ui::strings::Arg::S(&target),
        ],
    );
    crate::frames::chat::add_now(
        world,
        crate::frames::chat::ChatLine::from(benilla_ui::frames::chat::event::ChatEvent::text_only(
            benilla_ui::frames::chat::event::ChatEventKind::TargetIcons,
            text,
        )),
    );
}

/// The mark line's target name (`0x72a000`), held until the line is added with the VM: a name,
/// or which text stands for none, the unit name's own or, for an out-of-view image caster, the
/// by-guid name's (`0x72a18a` -> `0x74d750`, `0x74d8ef`-`0x74d90b`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum MarkTarget {
    Named(String),
    Unknown,
    UnknownObject,
}

impl MarkTarget {
    fn of(name: crate::units::nameplates::UnitName<'_>) -> Self {
        match name {
            crate::units::nameplates::UnitName::Own(Some(name)) => Self::Named(name.to_owned()),
            crate::units::nameplates::UnitName::Own(None) => Self::Unknown,
            crate::units::nameplates::UnitName::ByGuid(who) => {
                who.text_or_none().map_or(Self::UnknownObject, Self::Named)
            }
        }
    }
}

/// The three ready-check packets, each its handler's port in the engine with the `World` lent: the
/// start (`0x574d50`), whose `READY_CHECK` (`0x5747d0`) waits on the initiator's name, the confirm
/// (`0x5744f0`), whose `READY_CHECK_CONFIRM` names the tokens naming the member (`0x60bb70`), and
/// the finish (`0x572560`).
fn on_ready_check(
    In(ev): In<SessionEvent>,
    mut ui: ResMut<UiEvents>,
    names: Res<NameCache>,
    mut name_waits: Option<ResMut<crate::units::names::NameWaits>>,
    commands: Res<NetCommands>,
) {
    // The name asked with its callback (`0x574edb` -> `0x574d00`); a cached one fires at once. A
    // registration outlives a finish and a second start, each answering on its own.
    let name = match &ev {
        SessionEvent::ReadyCheckStarted { initiator } => {
            let name = names.resolve(*initiator, &commands).map(str::to_string);
            if name.is_none() {
                if let Some(waits) = name_waits.as_deref_mut() {
                    wait(waits, *initiator, NameWait::ReadyCheck);
                }
            }
            name
        }
        _ => None,
    };
    match ev {
        SessionEvent::ReadyCheckStarted { initiator } => ui.write(move |s| {
            s.ready_check_armed(initiator);
            if let Some(name) = name {
                s.ready_check_initiated(&name);
            }
        }),
        SessionEvent::ReadyCheckConfirm { guid, ready } => {
            ui.write(move |s| s.ready_check_confirmed(guid, ready));
        }
        SessionEvent::ReadyCheckFinished => ui.write(|s| s.ready_check_finished()),
        _ => {}
    }
}

/// `SMSG_RAID_INSTANCE_INFO` (`0x501030`): the list, then `UPDATE_INSTANCE_INFO` (`0x501122`).
fn on_raid_instance_info(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
) {
    if let SessionEvent::RaidInstanceInfo { entries } = ev {
        group.apply_raid_instance_info(entries);
        ui.fire("UPDATE_INSTANCE_INFO", Vec::new());
    }
}

/// Show the messages an `apply_*` named, each at the display (`0x5216f0`) in the handler's turn.
fn push_group_lines(errors: &mut impl SignalSink, lines: Vec<UiError>) {
    for line in lines {
        errors.line(line);
    }
}

fn declined(group: &mut GroupState, errors: &mut impl SignalSink, name: &str) {
    push_group_lines(errors, group.apply_declined(name));
}

/// Our own name, cached from login (`session::connected`), picks the line; this never queries.
fn leader_changed(
    group: &mut GroupState,
    errors: &mut impl SignalSink,
    name: &str,
    self_guid: &SelfGuid,
    names: &NameCache,
    net_commands: &NetCommands,
) {
    let own = self_guid
        .0
        .and_then(|g| names.resolve(g, net_commands).map(str::to_string));
    push_group_lines(errors, group.apply_leader_changed(name, own.as_deref()));
}

/// `SMSG_GROUP_LIST`'s record leg: a known member's record carries over, its online bit rewritten
/// by [`GroupState::apply_list`], and nothing is sent; a new member gets the 1/1 placeholder and,
/// when we hold no object for them, a stats request. A listed member therefore owns a record, so an
/// unseen one shows full bars, not 0/0, until their stats land.
fn seat_new_records(
    group: &mut GroupState,
    seats: &[(u64, bool)],
    index: &GuidIndex,
    net_commands: &NetCommands,
) {
    for (guid, online) in seats {
        // `apply_list` kept only the staying members' records, so a missing one means new.
        if group.stats.contains_key(guid) {
            continue;
        }
        group
            .stats
            .insert(*guid, PartyMemberStatsInfo::placeholder(*online));
        if !index.0.contains_key(guid) {
            let _ = net_commands
                .0
                .send(ClientCommand::RequestPartyMemberStats { guid: *guid });
        }
    }
}

/// The despawn hook (object destroyed or out of range): for a roster member, fill their record from
/// the live descriptor and aura table (`0x6e12e0`), then request their stats. Nothing happens off
/// the roster or without an object, since the hook is a virtual on the object. A party slot's then
/// queues `PARTY_MEMBER_DISABLE` with the frame's unique signals (`0x52c82c`), its only firing
/// site, from the player's disable (`0x6e60b5`) and destructor (`0x6e7024`); true when it does.
#[must_use]
pub(crate) fn member_deactivated(
    guid: u64,
    group: &mut GroupState,
    held: Option<(&ObjectStore, Option<&UnitAuras>)>,
    net_commands: &NetCommands,
) -> bool {
    let Some((store, auras)) = held else {
        return false;
    };
    if !group.members.iter().any(|m| m.guid == guid) {
        return false;
    }
    let auras = auras
        .into_iter()
        .flat_map(UnitAuras::iter)
        .map(|a| (a.spell_id, a.flags));
    group
        .stats
        .entry(guid)
        .or_default()
        .snapshot_descriptor(&store.0, auras);
    let _ = net_commands
        .0
        .send(ClientCommand::RequestPartyMemberStats { guid });
    is_party_slot(group, guid)
}

/// The player's post-init (`0x6e82f0`) and re-enable (`0x6e1d81`) hook: a party slot's object
/// queues `PARTY_MEMBER_ENABLE` with the frame's unique signals (`0x52c845`); true when it does.
pub(crate) fn member_enabled(group: &GroupState, guid: u64) -> bool {
    is_party_slot(group, guid)
}

/// `guid` holds one of the four party slots (`0x52c780`-`0x52c7a1`).
fn is_party_slot(group: &GroupState, guid: u64) -> bool {
    guid != 0 && group.party_slots().any(|m| m.guid == guid)
}

/// [`member_deactivated`] for every streamed roster member: a cross-map transfer's teardown, where
/// the reference destroys each object and runs the hook on each; true when a party slot's ran.
#[must_use]
pub(crate) fn roster_deactivated(
    group: &mut GroupState,
    index: &GuidIndex,
    stores: &Query<&mut ObjectStore>,
    auras: &Query<&UnitAuras>,
    net_commands: &NetCommands,
) -> bool {
    let streamed: Vec<u64> = group
        .members
        .iter()
        .map(|m| m.guid)
        .filter(|g| index.0.contains_key(g))
        .collect();
    let mut disabled = false;
    for guid in streamed {
        disabled |= member_deactivated(
            guid,
            group,
            held_member(index, stores, auras, guid),
            net_commands,
        );
    }
    disabled
}

/// The streamed object of `guid` and its aura table, as [`member_deactivated`] takes them.
pub(crate) fn held_member<'a>(
    index: &GuidIndex,
    stores: &'a Query<&mut ObjectStore>,
    auras: &'a Query<&UnitAuras>,
    guid: u64,
) -> Option<(&'a ObjectStore, Option<&'a UnitAuras>)> {
    let &entity = index.0.get(&guid)?;
    Some((stores.get(entity).ok()?, auras.get(entity).ok()))
}

/// One of the group's callbacks at its turn on `guid`'s record (`0x52c3c0`, `0x572d60`,
/// `0x52bbc0`, `0x574d00`), in the answer's turn.
pub(crate) fn name_callback(world: &mut World, guid: u64, named: bool, wait: NameWait) {
    // The record the callback looks up again: a denial leaves none (`0x67a322`).
    let record = world
        .get_resource::<NameCache>()
        .and_then(|n| n.peek(guid))
        .filter(|n| named && !n.is_empty())
        .map(str::to_string);
    match wait {
        NameWait::Party => {
            crate::ui_host::script::live::queue_unit_signal(world, 0, "PARTY_MEMBERS_CHANGED");
        }
        // The count-down: an answer that finds the count zero or empties it signals
        // (`0x572d60`-`0x572d83`).
        NameWait::Raid => {
            let Some(mut group) = world.get_resource_mut::<GroupState>() else {
                return;
            };
            let signal = match group.raid_names_pending {
                0 => true,
                n => {
                    group.raid_names_pending = n - 1;
                    n == 1
                }
            };
            if signal {
                crate::ui_host::script::safe_world::raise(world, "RAID_ROSTER_UPDATE", Vec::new());
                crate::ui_host::script::live::queue_unit_signal(world, 0, "PARTY_MEMBERS_CHANGED");
            }
        }
        // The master looter's line, only with a record (`0x52bbf2`-`0x52bbf7`).
        NameWait::Master => {
            if let Some(name) = &record {
                line_now(world, UiError::s("ERR_NEW_LOOT_MASTER_S", name));
            }
        }
        // `READY_CHECK`, only with a record (`0x574d32`-`0x574d37`).
        NameWait::ReadyCheck => {
            if let Some(name) = record {
                crate::ui_host::script::safe_world::lend(world, |s| s.ready_check_initiated(&name));
            }
        }
        // The roster line whose name missed, shown only on success (`0x572d99`, `0x572496`).
        NameWait::Line(key) => {
            if let Some(name) = &record {
                line_now(world, UiError::s(key, name));
            }
        }
    }
}

/// A name callback's line, its chat add and event run before the next callback, as the display
/// returns inside the callback (`0x5216f0`).
fn line_now(world: &mut World, line: UiError) {
    crate::frames::action::show_line_in_world(world, "ui_party", line);
    crate::ui_host::script::live::fire_handler_events(world);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_host::script::live::UniqueSignals;
    use benilla_protocol::guid;
    use benilla_protocol::messages::member_status;
    use benilla_session::net::ClientCommand;

    /// The group's callbacks linked on the name records, in link order.
    fn name_waits(world: &World) -> Vec<(u64, NameWait)> {
        world
            .resource::<crate::units::names::NameWaits>()
            .waiting()
            .iter()
            .filter_map(|&(key, wait)| match (key, wait) {
                (
                    crate::units::names::NameKey::Player(g),
                    crate::units::names::NameWait::Party(w),
                ) => Some((g, w)),
                _ => None,
            })
            .collect()
    }

    /// Link the group's callback `wait` on `guid`'s record.
    fn push_wait(world: &mut World, (guid, w): (u64, NameWait)) {
        wait_in(world, guid, w);
    }

    /// `guid`'s record answered (`named`) or denied: the group's callbacks on it, in link order.
    fn name_landed(world: &mut World, guid: u64, named: bool) {
        let waits = world
            .resource_mut::<crate::units::names::NameWaits>()
            .take(crate::units::names::NameKey::Player(guid));
        for wait in waits {
            if let crate::units::names::NameWait::Party(w) = wait {
                name_callback(world, guid, named, w);
            }
        }
    }

    fn member(g: u64, name: &str) -> GroupMemberEntry {
        GroupMemberEntry {
            name: name.into(),
            guid: g,
            status: 1, // ONLINE
            flags: 0,
            roles: 0,
        }
    }

    // ── The out-of-range record ──────────────────────────────────────────────

    /// Unit descriptor field indices, build 5875.
    const HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
    const MAXHEALTH: u16 = benilla_protocol::field::FIELD_UNIT_MAXHEALTH;
    /// `UNIT_FIELD_POWER2`/`MAXPOWER2`, the rage slot (`POWER1 + POWER_RAGE`).
    const POWER2: u16 = benilla_protocol::field::FIELD_UNIT_POWER1 + 1;
    const MAXPOWER2: u16 = benilla_protocol::field::FIELD_UNIT_MAXPOWER1 + 1;
    const LEVEL: u16 = benilla_protocol::field::FIELD_UNIT_LEVEL;
    const BYTES_0: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_0;

    fn asked(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<u64> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::RequestPartyMemberStats { guid } => Some(guid),
                _ => None,
            })
            .collect()
    }

    fn grouped(members: &[GroupMemberEntry]) -> GroupState {
        let mut group = GroupState::default();
        group.apply_list(0, 0, members.to_vec(), members[0].guid, None, None);
        group
    }

    /// A raid leader's difficulty echo on Icecrown Citadel sends the heroic bit (`0x525611`).
    #[test]
    fn a_dynamic_maps_difficulty_echo_asks_for_the_player_difficulty() {
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let maps = benilla_formats::load_map_catalog(&mut chain).expect("Map.dbc");
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(benilla_assets::MapCatalogRes(maps));
        world.insert_resource(benilla_world::world_map::CurrentMap(631));
        world.insert_resource(SelfGuid(Some(0x5E1F)));
        world.insert_resource(NetCommands(tx));
        world.init_resource::<UiEvents>();
        world.insert_resource(GroupState {
            in_group: true,
            group_type: GROUPTYPE_RAID,
            leader: 0x5E1F,
            ..Default::default()
        });
        let set = benilla_protocol::messages::DifficultySet {
            difficulty: 2,
            set_player: true,
            set_group: true,
        };
        world
            .run_system_once_with(on_difficulty, SessionEvent::RaidDifficulty(set))
            .unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::ChangePlayerDifficulty { difficulty: 1 })
        ));
    }

    #[test]
    fn a_members_despawn_snapshots_their_descriptor_and_asks_for_their_stats() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let guid = 0x1234;
        let mut group = grouped(&[member(guid, "Brisca"), member(0x99, "Aldwyn")]);
        let _ = asked(&rx); // start from an empty queue

        // A warrior: rage is stored raw, ten times the shown value, as in the descriptor.
        let store = ObjectStore(benilla_protocol::messages::ObjectFields::from_pairs(&[
            (HEALTH, 2400),
            (MAXHEALTH, 3000),
            (POWER2, 570),
            (MAXPOWER2, 1000),
            (LEVEL, 41),
            (BYTES_0, 1 << 24), // POWER_RAGE in BYTES_0 byte 3
        ]));
        assert!(
            member_deactivated(guid, &mut group, Some((&store, None)), &net),
            "a party slot's disable signals (`0x52c82c`)"
        );

        let rec = group.stats.get(&guid).expect("the member has a record");
        assert_eq!(
            (rec.cur_hp, rec.max_hp, rec.level),
            (Some(2400), Some(3000), Some(41)),
            "the bars keep the numbers they were showing at the edge"
        );
        assert_eq!(
            (rec.power_type, rec.cur_power, rec.max_power),
            (Some(1), Some(570), Some(1000)),
            "RAW power, like the reference's record — the ÷10 happens at the read"
        );
        assert_eq!((rec.shown_power(), rec.shown_max_power()), (57, 100));
        assert_eq!(
            rec.status,
            Some(member_status::ONLINE.into()),
            "an object you can see belongs to an online, living, unflagged player"
        );
        assert_eq!(asked(&rx), vec![guid], "and the server is asked, once");
    }

    /// `0x6e14a8`-`0x6e14fa`: an aura is copied when its id is set and its flags have an effect
    /// bit, packed from slot 0 with its flags; of the pet block only the guid is written
    /// (`0x6e14fc`-`0x6e151e`), and the status takes the AFK and DND player flags (`0x6e1354`).
    #[test]
    fn a_members_despawn_snapshots_their_auras_and_only_their_pets_guid() {
        const SUMMON: u16 = benilla_protocol::field::FIELD_UNIT_SUMMON;
        const PLAYER_FLAGS: u16 = benilla_protocol::field::FIELD_PLAYER_FLAGS;
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let guid = 0x1234;
        let pet_guid = 0xF140_0000_0000_0077;
        let mut group = grouped(&[member(guid, "Brisca")]);
        group.stats.insert(
            guid,
            PartyMemberStatsInfo {
                pet_name: Some("Whelp".into()),
                pet_cur_hp: Some(900),
                ..PartyMemberStatsInfo::default()
            },
        );

        let store = ObjectStore(benilla_protocol::messages::ObjectFields::from_pairs(&[
            (HEALTH, 2400),
            (SUMMON, pet_guid as u32),
            (SUMMON + 1, (pet_guid >> 32) as u32),
            (PLAYER_FLAGS, 0x2 | 0x4),
        ]));
        let auras = UnitAuras::of(
            0x99,
            &[
                (0, 1126, 0x19), // live, helpful
                (1, 6673, 0x10), // no effect bit
                (5, 589, 0x81),  // live, harmful
            ],
        );
        assert!(member_deactivated(
            guid,
            &mut group,
            Some((&store, Some(&auras))),
            &net
        ));

        let rec = group.stats.get(&guid).expect("the member has a record");
        let aura = |slot, spell_id, flags| benilla_protocol::messages::RecordAura {
            slot,
            spell_id,
            flags,
        };
        assert_eq!(
            rec.auras,
            Some(vec![aura(0, 1126, 0x19), aura(1, 589, 0x81)]),
            "the effectless aura is dropped and the rest packed from slot 0"
        );
        assert_eq!(rec.pet_guid, Some(pet_guid));
        assert_eq!(
            (rec.pet_name.as_deref(), rec.pet_cur_hp),
            (Some("Whelp"), Some(900)),
            "the rest of the pet block is left as it was"
        );
        assert_eq!(
            rec.status,
            Some(u16::from(
                member_status::ONLINE | member_status::AFK | member_status::DND
            ))
        );

        // No aura table and no pet: an empty block and no pet guid.
        let bare = ObjectStore(benilla_protocol::messages::ObjectFields::from_pairs(&[(
            HEALTH, 2400,
        )]));
        assert!(member_deactivated(
            guid,
            &mut group,
            Some((&bare, None)),
            &net
        ));
        let rec = group.stats.get(&guid).unwrap();
        assert_eq!((rec.pet_guid, rec.auras.clone()), (None, Some(vec![])));
    }

    /// The record takes the power and health fields, not `SMSG_POWER_UPDATE`'s and
    /// `SMSG_HEALTH_UPDATE`'s predicted copies (`0x6e13d1`, `0x6e139c`).
    #[test]
    fn a_members_despawn_snapshots_the_fields_under_a_prediction() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let guid = 0x1234;
        let mut group = grouped(&[member(guid, "Brisca")]);
        let mut store = ObjectStore(benilla_protocol::messages::ObjectFields::from_pairs(&[
            (HEALTH, 2400),
            (benilla_protocol::field::FIELD_UNIT_POWER1, 1500),
        ]));
        assert!(store.0.set_predicted_power(0, 900));
        assert!(store.0.set_predicted_health(2000));
        assert!(member_deactivated(
            guid,
            &mut group,
            Some((&store, None)),
            &net
        ));
        let rec = group.stats.get(&guid).expect("the member has a record");
        assert_eq!((rec.cur_hp, rec.cur_power), (Some(2400), Some(1500)));
    }

    #[test]
    fn a_despawn_that_is_not_a_party_member_asks_nothing() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut group = grouped(&[member(0x1234, "Brisca")]);
        let _ = asked(&rx);
        // A live object, so only the roster gate can stop it.
        let store = ObjectStore(benilla_protocol::messages::ObjectFields::from_pairs(&[(
            HEALTH, 40,
        )]));
        assert!(!member_deactivated(
            0xdead,
            &mut group,
            Some((&store, None)),
            &net
        ));
        assert!(asked(&rx).is_empty());
        assert!(!group.stats.contains_key(&0xdead));

        // The object gate alone: a roster member we hold no object for asks nothing.
        assert!(!member_deactivated(0x1234, &mut group, None, &net));
        assert!(asked(&rx).is_empty());
    }

    // ── The packets' handlers ────────────────────────────────────────────────────────────

    fn handler_world() -> bevy::ecs::world::World {
        let mut world = bevy::ecs::world::World::new();
        world.init_resource::<GroupState>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<NameCache>();
        world.init_resource::<crate::units::names::NameWaits>();
        world.init_resource::<GuidIndex>();
        let (tx, _rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world
    }

    fn player_guid(counter: u64) -> u64 {
        counter | (u64::from(guid::HIGH_PLAYER) << 48)
    }

    fn command_result(operation: u32, result: u32) -> SessionEvent {
        SessionEvent::PartyCommandResult {
            operation,
            member: String::new(),
            result,
            value: 0,
        }
    }

    /// `0x6cbe2a`, `0x6cbe66`, `0x6cbf2e`: the kick, the disband and our leave's ack each owe
    /// `CANCEL_SUMMON`; another command result does not.
    #[test]
    fn the_three_ways_out_of_a_group_owe_cancel_summon() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = handler_world();
        world
            .run_system_once_with(on_uninvited, SessionEvent::GroupUninvited)
            .unwrap();
        world
            .run_system_once_with(on_destroyed, SessionEvent::GroupDestroyed)
            .unwrap();
        for (operation, result) in [
            (party_operation::LEAVE, party_result::OK),
            (party_operation::INVITE, party_result::OK),
            (party_operation::LEAVE, party_result::NOT_IN_GROUP),
        ] {
            world
                .run_system_once_with(on_command_result, command_result(operation, result))
                .unwrap();
        }
        // The disband's clear-all runs as the step after its line (`0x6cbe55`).
        UiEvents::run_steps(&mut world);
        let fired = world
            .resource::<crate::ui_host::script::live::UiEvents>()
            .names();
        let summons = fired.iter().filter(|e| **e == "CANCEL_SUMMON").count();
        assert_eq!(summons, 3);
    }

    /// `0x6cbf14`: our leave's ack runs the party clear-all, whose difficulty line comes first, and
    /// then shows `ERR_LEFT_GROUP_YOU`.
    #[test]
    fn the_leave_ack_prints_the_difficulty_change_before_its_own_line() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = handler_world();
        {
            let mut g = world.resource_mut::<GroupState>();
            g.apply_list(0, 0, vec![member(0x11, "Aldwyn")], 0x11, None, None);
            g.difficulties.dungeon = 1;
        }
        let leave = command_result(party_operation::LEAVE, party_result::OK);
        crate::frames::action::take_lines_in_turn();
        world
            .run_system_once_with(on_command_result, leave)
            .unwrap();
        let keys: Vec<&str> = crate::frames::action::take_lines_in_turn()
            .iter()
            .map(|e| e.key)
            .collect();
        assert_eq!(
            keys,
            ["ERR_DUNGEON_DIFFICULTY_CHANGED_S", "ERR_LEFT_GROUP_YOU"]
        );
        // The clear-all's step, each line at the display in the handler's turn (`0x6cbf1d`), the
        // dungeon finder's party info clear (`0x6cbf22`), then `CANCEL_SUMMON` (`0x6cbf2e`).
        assert_eq!(
            world
                .resource::<crate::ui_host::script::live::UiEvents>()
                .names(),
            ["<world>", "<world>", "<world>", "<world>", "CANCEL_SUMMON"]
        );
    }

    /// `0x6cbd10`: the withdrawn invite clears the popup's inviter, which the invite edge answers
    /// with `PARTY_INVITE_CANCEL`.
    #[test]
    fn a_withdrawn_invite_clears_the_pending_inviter() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = handler_world();
        world
            .resource_mut::<GroupState>()
            .apply_invited(true, "Bob");
        let cancel = SessionEvent::GroupCancel {
            inviter: "Bob".into(),
        };
        world.run_system_once_with(on_cancel, cancel).unwrap();
        assert_eq!(world.resource::<GroupState>().pending_invite, None);
    }

    /// `0x5743b0`: every packet moves the board, an icon past 7 skipped (`0x574479`), then raises
    /// `RAID_TARGET_UPDATE` (`0x57449b`); the line follows it only for a one-mark update with a
    /// nonzero setter and a nonzero last target (`0x5744a8`-`0x5744c4`), a held one with the
    /// setter's name cached (`0x50b0f0`).
    #[test]
    fn a_one_mark_update_owes_the_line_only_for_a_named_setter_and_a_held_target() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = handler_world();
        let (setter, target, stranger, away) = (
            player_guid(1),
            player_guid(2),
            player_guid(3),
            player_guid(4),
        );
        {
            let mut names = world.resource_mut::<NameCache>();
            names.insert_player(setter, "Aldwyn".into(), None);
            names.insert_player(target, "Brisca".into(), None);
        }
        let held = world.spawn(ObjectStore::default()).id();
        world.resource_mut::<GuidIndex>().0.insert(target, held);
        let mark = |setter, marks: Vec<(u8, u64)>| SessionEvent::RaidTargetSet { setter, marks };
        let mut seen = Vec::new();
        for ev in [
            mark(setter, vec![(7, target)]),
            mark(stranger, vec![(6, target)]),
            mark(setter, vec![(5, away)]),
            mark(setter, vec![(4, 0)]),
            mark(0, vec![(3, target)]),
            mark(setter, vec![(8, away)]),
            mark(setter, vec![]),
            SessionEvent::RaidTargetList {
                entries: vec![(1, target), (9, away)],
            },
        ] {
            world.run_system_once_with(on_raid_target, ev).unwrap();
            seen.push(world.resource_mut::<UiEvents>().set_aside().names());
        }
        let only = vec!["RAID_TARGET_UPDATE"];
        assert_eq!(
            seen,
            [
                vec!["RAID_TARGET_UPDATE", "<world>"],
                only.clone(),
                only.clone(),
                only.clone(),
                only.clone(),
                only.clone(),
                only.clone(),
                only,
            ],
            "every packet signals; the line only for the cached setter's mark on a held unit"
        );
        let g = world.resource::<GroupState>();
        let mut board = [0; 8];
        board[1] = target;
        assert_eq!(
            g.raid_targets, board,
            "the list replaces the board, icon 9 skipped"
        );
    }

    /// `0x50b0f0`: the line fills `TARGET_ICON_SET` with the setter twice, the icon's number and
    /// the target, `UNKNOWNOBJECT` while the name resolves (the unit name's text, "Unknown Being"
    /// when that is empty: `0x72a24d`-`0x72a267`), as a `CHAT_MSG_TARGETICONS` line at its step
    /// after `RAID_TARGET_UPDATE`.
    #[test]
    fn a_mark_line_is_a_target_icons_line_after_the_update() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = handler_world();
        world.init_resource::<crate::frames::chat::ChatLog>();
        let script = benilla_ui::script::UiScript::new().unwrap();
        script
            .run(r#"TARGET_ICON_SET = "[%s|%s] %d on %s" UNKNOWNOBJECT = "Unknown""#)
            .unwrap();
        world.insert_non_send_resource(script);
        let (setter, named, unnamed) = (player_guid(1), player_guid(2), player_guid(3));
        world
            .resource_mut::<NameCache>()
            .insert_player(setter, "Aldwyn".into(), None);
        world
            .resource_mut::<NameCache>()
            .insert_player(named, "Brisca".into(), None);
        for guid in [named, unnamed] {
            let held = world.spawn(ObjectStore::default()).id();
            world.resource_mut::<GuidIndex>().0.insert(guid, held);
        }
        for (shown, marks) in [vec![(7, named)], vec![(0, unnamed)], vec![(1, unnamed)]]
            .into_iter()
            .enumerate()
        {
            if shown == 2 {
                world
                    .non_send_resource::<benilla_ui::script::UiScript>()
                    .run(r#"UNKNOWNOBJECT = """#)
                    .unwrap();
            }
            let ev = SessionEvent::RaidTargetSet { setter, marks };
            world.run_system_once_with(on_raid_target, ev).unwrap();
            assert!(UiEvents::walk_to_for_test(&mut world, "RAID_TARGET_UPDATE"));
            let log = world.resource::<crate::frames::chat::ChatLog>();
            assert_eq!(
                log.pending_lines().len(),
                shown,
                "no line ahead of its update"
            );
            UiEvents::run_steps(&mut world);
            let _ = world.resource_mut::<UiEvents>().set_aside();
        }
        assert_eq!(
            world
                .resource::<crate::frames::chat::ChatLog>()
                .pending_events(),
            [
                (
                    Some(benilla_ui::frames::chat::event::ChatEventKind::TargetIcons),
                    "[Aldwyn|Aldwyn] 8 on Brisca".to_string()
                ),
                (
                    Some(benilla_ui::frames::chat::event::ChatEventKind::TargetIcons),
                    "[Aldwyn|Aldwyn] 1 on Unknown".to_string()
                ),
                (
                    Some(benilla_ui::frames::chat::event::ChatEventKind::TargetIcons),
                    "[Aldwyn|Aldwyn] 2 on Unknown Being".to_string()
                ),
            ]
        );
    }

    /// `0x50b153` -> `0x4fd0e0` -> `0x72a000` with `follow` on: a marked unit holding an applied
    /// aura 279 (`SPELL_AURA_INITIALIZE_IMAGES`) is named by the aura's caster.
    #[test]
    fn a_mark_line_names_an_image_by_its_caster() {
        use bevy::ecs::system::RunSystemOnce;
        const IMAGE_SPELL: u32 = 58836;
        let mut world = handler_world();
        world.init_resource::<crate::frames::chat::ChatLog>();
        let script = benilla_ui::script::UiScript::new().unwrap();
        script
            .run(r#"TARGET_ICON_SET = "[%s|%s] %d on %s" UNKNOWNOBJECT = "Unknown""#)
            .unwrap();
        world.insert_non_send_resource(script);
        let (setter, mage, image) = (player_guid(1), player_guid(2), player_guid(3));
        world
            .resource_mut::<NameCache>()
            .insert_player(setter, "Aldwyn".into(), None);
        world
            .resource_mut::<NameCache>()
            .insert_player(mage, "Jaina".into(), None);
        world
            .resource_mut::<NameCache>()
            .insert_player(image, "Brisca".into(), None);
        let held = world
            .spawn((
                ObjectStore::default(),
                crate::units::unit_auras::UnitAuras::of(mage, &[(0, IMAGE_SPELL, 0x1)]),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(image, held);
        world.insert_resource(crate::frames::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(
                    IMAGE_SPELL,
                    benilla_formats::SpellDisplay {
                        effect_apply_aura: [279, 0, 0],
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            ),
            ..crate::frames::action::Spells::empty_for_tests()
        });
        let ev = SessionEvent::RaidTargetSet {
            setter,
            marks: vec![(7, image)],
        };
        world.run_system_once_with(on_raid_target, ev).unwrap();
        assert!(UiEvents::walk_to_for_test(&mut world, "RAID_TARGET_UPDATE"));
        UiEvents::run_steps(&mut world);
        assert_eq!(
            world
                .resource::<crate::frames::chat::ChatLog>()
                .pending_events(),
            [(
                Some(benilla_ui::frames::chat::event::ChatEventKind::TargetIcons),
                "[Aldwyn|Aldwyn] 8 on Jaina".to_string()
            )]
        );
    }

    /// The mark line's unit name (`0x50b153` -> `0x4fd0e0` -> `0x72a000`) names an image whose
    /// caster is out of view by guid (`0x72a18a` -> `0x74d750`): a player's name joined with its
    /// realm (`0x4fd220`), and an uncached one the by-guid name's text, "UKNOWNOBJECT" when
    /// `UNKNOWNOBJECT` is empty (`0x74d90b`).
    #[test]
    fn a_mark_line_names_an_out_of_view_image_caster_by_guid() {
        use bevy::ecs::system::RunSystemOnce;
        const IMAGE_SPELL: u32 = 58836;
        for (cached, target) in [(true, "Jaina-Dalaran"), (false, "UKNOWNOBJECT")] {
            let mut world = handler_world();
            world.init_resource::<crate::frames::chat::ChatLog>();
            let script = benilla_ui::script::UiScript::new().unwrap();
            script
                .run(r#"TARGET_ICON_SET = "[%s|%s] %d on %s" UNKNOWNOBJECT = """#)
                .unwrap();
            world.insert_non_send_resource(script);
            let (setter, mage, image) = (player_guid(1), player_guid(2), player_guid(3));
            {
                let mut names = world.resource_mut::<NameCache>();
                names.insert_player(setter, "Aldwyn".into(), None);
                names.insert_player(image, "Brisca".into(), None);
                if cached {
                    names.insert_player(mage, "Jaina".into(), None);
                    names.set_player_realm(mage, "Dalaran".into());
                }
            }
            let held = world
                .spawn((
                    ObjectStore::default(),
                    crate::units::unit_auras::UnitAuras::of(mage, &[(0, IMAGE_SPELL, 0x1)]),
                ))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(image, held);
            world.insert_resource(crate::frames::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(
                        IMAGE_SPELL,
                        benilla_formats::SpellDisplay {
                            effect_apply_aura: [279, 0, 0],
                            ..Default::default()
                        },
                    )]
                    .into_iter()
                    .collect(),
                ),
                ..crate::frames::action::Spells::empty_for_tests()
            });
            let ev = SessionEvent::RaidTargetSet {
                setter,
                marks: vec![(7, image)],
            };
            world.run_system_once_with(on_raid_target, ev).unwrap();
            assert!(UiEvents::walk_to_for_test(&mut world, "RAID_TARGET_UPDATE"));
            UiEvents::run_steps(&mut world);
            assert_eq!(
                world
                    .resource::<crate::frames::chat::ChatLog>()
                    .pending_events(),
                [(
                    Some(benilla_ui::frames::chat::event::ChatEventKind::TargetIcons),
                    format!("[Aldwyn|Aldwyn] 8 on {target}")
                )]
            );
        }
    }

    /// `0x6cbe80`, `0x5725a0`, `0x5725c0`: one line each; `0x57264c`: the echo names a cached
    /// member and shows nothing for an uncached one.
    #[test]
    fn the_notices_show_their_lines_and_the_echo_needs_a_cached_name() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = handler_world();
        crate::frames::action::take_lines_in_turn();
        let member = player_guid(7);
        world
            .resource_mut::<NameCache>()
            .insert_player(member, "Brisca".into(), None);
        for ev in [
            SessionEvent::GroupActionThrottled,
            SessionEvent::ReadyCheckError,
            SessionEvent::PartySquelch { silenced: true },
            SessionEvent::PartySquelch { silenced: false },
        ] {
            world.run_system_once_with(on_keyed_notice, ev).unwrap();
        }
        for (guid, silenced) in [(member, true), (player_guid(8), true), (member, false)] {
            let ev = SessionEvent::EchoPartySquelch { guid, silenced };
            world.run_system_once_with(on_echo_squelch, ev).unwrap();
        }
        assert_eq!(
            crate::frames::action::take_lines_in_turn(),
            vec![
                UiError::key("ERR_GROUP_ACTION_THROTTLED"),
                UiError::key("ERR_READY_CHECK_THROTTLED"),
                UiError::key("ERR_PLAYER_SILENCED"),
                UiError::key("ERR_PLAYER_UNSILENCED"),
                UiError::s("ERR_PLAYER_SILENCED_ECHO", "Brisca"),
                UiError::s("ERR_PLAYER_UNSILENCED_ECHO", "Brisca"),
            ]
        );
    }

    // ── The list's writes ────────────────────────────────────────────────────────────────

    /// A party (0) or raid (1) list of `rows` led by `leader`, through [`on_list`] and every step.
    fn send_rows(
        world: &mut World,
        group_type: u8,
        rows: Vec<GroupMemberEntry>,
        leader: u64,
    ) -> Handled {
        handle(
            world,
            run_list,
            group_list(group_type, rows, leader, loot(3, 0, 2)),
        )
    }

    fn name_queries(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<u64> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::NameQuery { guid } => Some(guid),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_roster_warms_every_member_into_the_name_cache_once() {
        let (mut world, rx) = list_world();
        let (leader, far) = (player_guid(7), player_guid(8));
        let rows = || vec![member(leader, "Aldwyn"), member(far, "Brisca")];
        send_rows(&mut world, 0, rows(), leader);
        assert_eq!(
            name_queries(&rx),
            vec![leader, far],
            "both asked, in roster order"
        );
        assert_eq!(
            name_waits(&world),
            [(leader, NameWait::Party), (far, NameWait::Party)],
            "each slot's callback registered (`0x52d410` -> `0x52c3c0`)"
        );

        // The answer lands for one of them; the re-sent roster asks for neither.
        world
            .resource_mut::<NameCache>()
            .insert_player(leader, "Aldwyn".into(), Some((1, 4, 1)));
        send_rows(&mut world, 0, rows(), leader);
        assert!(
            name_queries(&rx).is_empty(),
            "a re-sent roster re-asks nothing"
        );
        assert!(
            name_waits(&world).contains(&(far, NameWait::Party)),
            "a slot's registration outlives the next list (`0x52d667`)"
        );
        assert_eq!(
            world.resource::<NameCache>().player_traits(leader),
            Some((1, 4, 1))
        );
    }

    /// The rebuild counts the rows whose name has not landed, ours among them, and holds its
    /// `RAID_ROSTER_UPDATE` back while any is pending (`0x575608`).
    #[test]
    fn a_raid_list_signals_the_roster_only_once_every_name_is_held() {
        let (mut world, _rx) = list_world();
        let (a, b) = (player_guid(7), player_guid(8));
        let raid = |world: &mut World, group_type: u8| {
            let rows = vec![member(a, "Aldwyn"), member(b, "Brisca")];
            send_rows(world, group_type, rows, a)
                .fired
                .contains(&"RAID_ROSTER_UPDATE")
        };
        assert!(!raid(&mut world, 1), "no name held");
        let put = |world: &mut World, guid, name: &str| {
            world
                .resource_mut::<NameCache>()
                .insert_player(guid, name.into(), None);
        };
        put(&mut world, a, "Aldwyn");
        assert!(!raid(&mut world, 1), "one member's to come");
        put(&mut world, b, "Brisca");
        assert!(!raid(&mut world, 1), "our own row's to come");
        put(&mut world, ME, "Me");
        assert!(raid(&mut world, 1), "every name held");
        assert!(raid(&mut world, 1), "and the same list again");
        // A party's list runs the clear, which signals for the raid it drops.
        assert!(raid(&mut world, 0));
    }

    /// `0x52d667`, `0x572f90`, `0x572d60`: a party slot's name registration outlives the next
    /// list, and so does a raid row's across the roster clear, whose pending count it then counts
    /// down: its answer queues `PARTY_MEMBERS_CHANGED` and fires `RAID_ROSTER_UPDATE`.
    #[test]
    fn a_name_registration_outlives_the_next_list_and_the_roster_clear() {
        let (mut world, _rx) = list_world();
        let (a, x) = (player_guid(7), player_guid(8));
        world
            .resource_mut::<NameCache>()
            .insert_player(a, "Aldwyn".into(), None);
        world
            .resource_mut::<NameCache>()
            .insert_player(ME, "Me".into(), None);
        let raid_x = GroupMemberEntry {
            flags: 1,
            ..member(x, "Xan")
        };
        send_rows(&mut world, 1, vec![member(a, "Aldwyn"), raid_x], a);
        assert_eq!(world.resource::<GroupState>().raid_names_pending, 1);
        // The party list clears the roster and leaves the count.
        send_rows(&mut world, 0, vec![member(a, "Aldwyn")], a);
        assert_eq!(world.resource::<GroupState>().raid_names_pending, 1);
        world
            .resource_mut::<NameCache>()
            .insert_player(x, "Xan".into(), None);
        crate::frames::action::take_lines_in_turn();
        name_landed(&mut world, x, true);
        let group = world.resource::<GroupState>();
        assert_eq!(group.raid_names_pending, 0);
        assert!(name_waits(&world).is_empty());
        let unique = world.non_send_resource::<UniqueSignals>().names();
        assert!(unique.contains(&"PARTY_MEMBERS_CHANGED"), "{unique:?}");
    }

    #[test]
    fn a_join_plays_the_invite_accept_chime_and_a_resync_does_not() {
        const CHIME: &str = r#"KitName("igPlayerInviteAccept")"#;
        let (mut world, _rx) = list_world();
        crate::sound::ui::played::take();
        let send = |world: &mut World, members: Vec<GroupMemberEntry>| {
            send_rows(world, 0, members, 7);
            crate::sound::ui::played::take()
        };
        // The chime is a step behind the two setters' events (`0x52c0ba`, `0x52c0f8`) and the threat warning's (`0x6d8db2`), ahead of the new-group line's (`0x6d8dd5`, `0x6d8e08`).
        let mut lfg = group_list(8, vec![member(7, "Aldwyn")], 7, loot(3, 0, 2));
        if let SessionEvent::GroupList {
            lfg_restricted,
            lfg_slot,
            ..
        } = &mut lfg
        {
            (*lfg_restricted, *lfg_slot) = (true, 261);
        }
        run_list(In(lfg), &mut world);
        assert!(UiEvents::walk_to_for_test(&mut world, "LFG_UPDATE"));
        assert!(
            crate::sound::ui::played::take().is_empty(),
            "nothing plays ahead of the handler's events"
        );
        let queued = world.resource::<UiEvents>().lines();
        assert_eq!(
            queued[..5],
            [
                "LFG_UPDATE",
                "PARTY_LFG_RESTRICTED",
                "UNIT_THREAT_SITUATION_UPDATE",
                "UNIT_THREAT_LIST_UPDATE",
                "<world>"
            ],
            "{queued:?}"
        );
        UiEvents::walk_for_test(&mut world);
        assert_eq!(crate::sound::ui::played::take(), [CHIME]);
        world.non_send_resource_mut::<UniqueSignals>().clear();
        handle(&mut world, run_list, leave_list());
        crate::sound::ui::played::take();
        assert_eq!(
            send(&mut world, vec![member(7, "Aldwyn")]),
            [CHIME],
            "our first party"
        );
        assert!(
            send(&mut world, vec![member(7, "Aldwyn")]).is_empty(),
            "a resync is silent"
        );
        assert_eq!(
            send(&mut world, vec![member(7, "Aldwyn"), member(8, "Brisca")]),
            [CHIME],
            "a member joining our party"
        );
        assert_eq!(
            benilla_ui::messages::by_key("ERR_JOINED_GROUP_S").and_then(|r| r.sound),
            None,
            "the join line's own row carries no sound, so the chime is the only one"
        );
    }

    #[test]
    fn a_roster_new_member_is_seated_at_one_one_and_asked_for_only_when_unseen() {
        let (mut world, rx) = list_world();
        let (near, far) = (0x11u64, 0x22u64);
        let held = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(near, held);
        let roster = vec![member(near, "Aldwyn"), member(far, "Brisca")];
        send_rows(&mut world, 0, roster.clone(), near);
        assert_eq!(asked(&rx), vec![far], "only the member we do not hold");
        for guid in [near, far] {
            let group = world.resource::<GroupState>();
            let rec = group.stats.get(&guid).expect("every member owns a record");
            assert_eq!(
                (rec.cur_hp, rec.max_hp, rec.cur_power, rec.max_power),
                (Some(1), Some(1), Some(1), Some(1)),
                "a full bar, not an empty one, until the stats land"
            );
        }
        world.resource_mut::<GroupState>().apply_stats(
            far,
            true,
            PartyMemberStatsInfo {
                cur_hp: Some(900),
                max_hp: Some(1100),
                ..PartyMemberStatsInfo::default()
            },
        );
        send_rows(&mut world, 0, roster, near);
        assert!(
            asked(&rx).is_empty(),
            "a resync of a known roster asks nothing"
        );
        assert_eq!(
            world
                .resource::<GroupState>()
                .stats
                .get(&far)
                .map(|r| (r.cur_hp, r.max_hp)),
            Some((Some(900), Some(1100))),
            "and the record it already had survives the resync"
        );
    }

    /// A re-sent list that moves only a member's status rewrites the online bit of the record the
    /// member already owns, asks nothing, and leaves the rest of the record.
    #[test]
    fn a_resent_list_moves_a_known_members_online_bit_and_keeps_its_record() {
        let (mut world, rx) = list_world();
        let far = 0x22u64;
        let send = |world: &mut World, status: u8| {
            let row = GroupMemberEntry {
                status,
                ..member(far, "Brisca")
            };
            send_rows(world, 0, vec![row], far);
        };
        send(&mut world, member_status::ONLINE);
        world.resource_mut::<GroupState>().apply_stats(
            far,
            false,
            PartyMemberStatsInfo {
                cur_hp: Some(900),
                pet_guid: Some(0xF140_0000_0000_0077),
                ..PartyMemberStatsInfo::default()
            },
        );
        assert!(
            world.resource::<GroupState>().stats[&far].is_online(),
            "seated from the row"
        );
        let _ = asked(&rx);
        send(&mut world, member_status::OFFLINE);
        let group = world.resource::<GroupState>();
        let rec = &group.stats[&far];
        assert!(!rec.is_online(), "the row's byte moved the record's bit");
        assert_eq!(
            (rec.cur_hp, rec.pet_guid),
            (Some(900), Some(0xF140_0000_0000_0077)),
            "and nothing else"
        );
        assert!(asked(&rx).is_empty(), "no stats request for a known member");
        send(&mut world, member_status::ONLINE);
        assert!(world.resource::<GroupState>().stats[&far].is_online());
    }

    const ME: u64 = 0x10;

    /// [`handler_world`] with the list handler's own inputs and the frame's unique signals.
    fn list_world() -> (World, crossbeam_channel::Receiver<ClientCommand>) {
        let mut world = handler_world();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(SelfGuid(Some(ME)));
        world.init_resource::<Time<Real>>();
        world.insert_non_send_resource(UniqueSignals::default());
        (world, rx)
    }

    fn group_list(
        group_type: u8,
        members: Vec<GroupMemberEntry>,
        leader: u64,
        loot: Option<GroupLootInfo>,
    ) -> SessionEvent {
        SessionEvent::GroupList {
            group_type,
            own_flags: 0,
            own_assignments: 0,
            own_roles: 0,
            members,
            leader,
            loot,
            difficulties: None,
            lfg_restricted: false,
            lfg_status: 0,
            lfg_slot: 0,
            battleground: false,
            group_guid: 0,
            counter: 0,
        }
    }

    fn loot(method: u8, master: u64, threshold: u8) -> Option<GroupLootInfo> {
        Some(GroupLootInfo {
            method,
            master,
            threshold,
        })
    }

    /// The all-zero list a server sends on a leave.
    fn leave_list() -> SessionEvent {
        group_list(0, Vec::new(), 0, None)
    }

    /// One handler run, then its steps: what it queued in order (a line or step `<world>`), every
    /// entry in turn once each step ran where it stands (`walk`), the events among them (`fired`),
    /// the frame's unique signals it queued, and the lines it showed.
    struct Handled {
        queued: Vec<&'static str>,
        walk: Vec<&'static str>,
        fired: Vec<&'static str>,
        unique: Vec<&'static str>,
        lines: Vec<UiError>,
    }

    fn handle(
        world: &mut World,
        handler: fn(In<SessionEvent>, &mut World),
        ev: SessionEvent,
    ) -> Handled {
        crate::frames::action::take_lines_in_turn();
        handler(In(ev), world);
        let queued = world.resource::<UiEvents>().names();
        let walk = UiEvents::walk_for_test(world);
        let fired = walk.iter().copied().filter(|e| *e != "<world>").collect();
        let mut signals = world.non_send_resource_mut::<UniqueSignals>();
        let unique = signals.names();
        signals.clear();
        Handled {
            queued,
            walk,
            fired,
            unique,
            lines: crate::frames::action::take_lines_in_turn(),
        }
    }

    fn run_list(In(ev): In<SessionEvent>, world: &mut World) {
        use bevy::ecs::system::RunSystemOnce;
        world.run_system_once_with(on_list, ev).unwrap();
    }

    /// `0x52d834`, `0x52bc86`: the clear-all zeroes the leader, so every list naming one queues
    /// `PARTY_LEADER_CHANGED`, changed or not, and the all-zero list does not.
    #[test]
    fn every_list_naming_a_leader_signals_the_leader_and_the_leave_list_does_not() {
        let (mut world, _rx) = list_world();
        let party = || group_list(0, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
        for (ev, leader) in [(party(), true), (party(), true), (leave_list(), false)] {
            let unique = handle(&mut world, run_list, ev).unique;
            assert_eq!(
                unique.contains(&"PARTY_LEADER_CHANGED"),
                leader,
                "{unique:?}"
            );
            assert!(
                unique.contains(&"PARTY_MEMBERS_CHANGED"),
                "every list (`0x6d8dbc`)"
            );
        }
    }

    /// `0x6d8db2` -> `0x521be0`: every list signals the threat warning, the empty one that ends a
    /// group included; the removal and the disband do not (`0x6cbe10`, `0x6cbe40`).
    #[test]
    fn every_group_list_signals_the_threat_warning_and_a_removal_does_not() {
        use benilla_ui::script::THREAT_WARNING_EVENTS;
        let (mut world, _rx) = list_world();
        let party = || group_list(0, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
        let warned = |handled: Handled| -> Vec<&'static str> {
            let fired = handled.fired.into_iter();
            fired
                .filter(|e| THREAT_WARNING_EVENTS.contains(e))
                .collect()
        };
        for ev in [party(), leave_list()] {
            assert_eq!(
                warned(handle(&mut world, run_list, ev)),
                THREAT_WARNING_EVENTS
            );
        }
        for (handler, ev) in [
            (
                run_uninvited as fn(In<SessionEvent>, &mut World),
                SessionEvent::GroupUninvited,
            ),
            (run_destroyed, SessionEvent::GroupDestroyed),
        ] {
            handle(&mut world, run_list, party());
            assert!(warned(handle(&mut world, handler, ev)).is_empty());
        }
    }

    fn run_uninvited(In(ev): In<SessionEvent>, world: &mut World) {
        use bevy::ecs::system::RunSystemOnce;
        world.run_system_once_with(on_uninvited, ev).unwrap();
    }

    fn run_destroyed(In(ev): In<SessionEvent>, world: &mut World) {
        use bevy::ecs::system::RunSystemOnce;
        world.run_system_once_with(on_destroyed, ev).unwrap();
    }

    /// `0x52bd90`: only the loot setter signals the method, on a forced or moved field; the reset
    /// of a list with no rows (`0x52d8a0`) signals nothing.
    #[test]
    fn only_the_loot_setter_signals_the_loot_method() {
        let (mut world, _rx) = list_world();
        // The leave line reads the cached name (`0x6d8e7b`).
        world
            .resource_mut::<NameCache>()
            .insert_player(0x22, "Aldwyn".into(), None);
        let party = |l| group_list(0, vec![member(0x22, "Aldwyn")], 0x22, l);
        let plmc = |world: &mut World, ev| {
            let h = handle(world, run_list, ev);
            let keys: Vec<&str> = h.lines.iter().map(|l| l.key).collect();
            (h.unique.contains(&"PARTY_LOOT_METHOD_CHANGED"), keys)
        };
        assert_eq!(
            plmc(&mut world, party(loot(3, 0, 2))),
            (true, vec!["ERR_SET_LOOT_GROUP", "ERR_SET_LOOT_THRESHOLD_S"]),
            "onto no held group the setter is forced"
        );
        assert_eq!(
            plmc(&mut world, party(loot(3, 0, 2))),
            (false, vec![]),
            "a resync"
        );
        assert_eq!(
            plmc(&mut world, party(loot(3, 0, 3))),
            (true, vec!["ERR_SET_LOOT_THRESHOLD_S"]),
            "the threshold alone"
        );
        assert_eq!(
            plmc(&mut world, party(loot(3, 0x33, 3))),
            (true, vec![]),
            "a master looter outside master loot: no line, still a change"
        );
        assert_eq!(
            plmc(&mut world, leave_list()),
            (false, vec!["ERR_LEFT_GROUP_S"]),
            "the reset signals nothing"
        );
    }

    /// `0x52be2f`: an unknown master looter's name is asked with its callback, whose answer shows
    /// `ERR_NEW_LOOT_MASTER_S` (`0x52bbc0`); a known one shows at once.
    #[test]
    fn an_unknown_master_looter_is_named_when_the_answer_lands() {
        let (mut world, _rx) = list_world();
        let master = player_guid(0x33);
        let list = group_list(
            0,
            vec![member(master, "Brisca")],
            master,
            loot(2, master, 2),
        );
        let lines = handle(&mut world, run_list, list).lines;
        assert!(
            !lines.iter().any(|l| l.key == "ERR_NEW_LOOT_MASTER_S"),
            "{lines:?}"
        );
        assert_eq!(
            name_waits(&world),
            [(master, NameWait::Party), (master, NameWait::Master)],
            "the seat's callback, then the setter's (`0x52d667` before `0x52be2f`)"
        );
        world
            .resource_mut::<NameCache>()
            .insert_player(master, "Brisca".into(), None);
        crate::frames::action::take_lines_in_turn();
        name_landed(&mut world, master, true);
        assert!(name_waits(&world).is_empty());
    }

    /// `0x6d8c64` before `0x6d8dad`: a slot new to a held party shows its join line in the member
    /// loop, ahead of `PARTY_LFG_RESTRICTED`; the leave lines follow it (`0x6d8e87`).
    #[test]
    fn a_join_line_shows_before_the_restricted_signal_and_a_leave_line_after() {
        let (mut world, _rx) = list_world();
        world
            .resource_mut::<NameCache>()
            .insert_player(0x23, "Brisca".into(), None);
        let lfg = |members, restricted| {
            let mut ev = group_list(0, members, 0x22, loot(3, 0, 2));
            if let SessionEvent::GroupList { lfg_restricted, .. } = &mut ev {
                *lfg_restricted = restricted;
            }
            ev
        };
        handle(
            &mut world,
            run_list,
            lfg(vec![member(0x22, "Aldwyn")], false),
        );
        let h = handle(
            &mut world,
            run_list,
            lfg(vec![member(0x22, "Aldwyn"), member(0x23, "Brisca")], true),
        );
        assert_eq!(h.lines[0], UiError::s("ERR_JOINED_GROUP_S", "Brisca"));
        // The join line is the handler's own; the restricted signal comes from a later step.
        assert!(
            !h.queued.contains(&"PARTY_LFG_RESTRICTED"),
            "{:?}",
            h.queued
        );
        assert!(h.fired.contains(&"PARTY_LFG_RESTRICTED"));
        let h = handle(
            &mut world,
            run_list,
            lfg(vec![member(0x22, "Aldwyn")], true),
        );
        assert_eq!(h.lines[0], UiError::s("ERR_LEFT_GROUP_S", "Brisca"));
        // The leave line and its targeted clear are the two steps right after the signals.
        let at = h
            .walk
            .iter()
            .position(|e| *e == "PARTY_LFG_RESTRICTED")
            .unwrap();
        assert_eq!(
            &h.walk[at..at + 5],
            [
                "PARTY_LFG_RESTRICTED",
                "UNIT_THREAT_SITUATION_UPDATE",
                "UNIT_THREAT_LIST_UPDATE",
                "<world>",
                "<world>"
            ]
        );
    }

    /// `0x6d9091`-`0x6d90d6`: a party list with members onto no held group asks for the icon
    /// board; the raid rebuild asks onto no held roster (`0x57561e`-`0x57565e`); a resync and an
    /// empty list do not.
    #[test]
    fn joining_a_party_or_a_raid_asks_for_the_raid_target_board() {
        let (mut world, rx) = list_world();
        let send = |world: &mut World, ev| {
            handle(world, run_list, ev);
            rx.try_iter()
                .filter(|c| matches!(c, ClientCommand::RequestRaidTargets))
                .count()
        };
        let party = |t| group_list(t, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
        assert_eq!(send(&mut world, party(0)), 1, "joining a party");
        assert_eq!(send(&mut world, party(0)), 0, "a resync");
        assert_eq!(send(&mut world, party(1)), 1, "the party becoming a raid");
        assert_eq!(send(&mut world, party(1)), 0, "a raid's resync");
        assert_eq!(send(&mut world, leave_list()), 0, "leaving");
        assert_eq!(
            send(&mut world, group_list(0, vec![], ME, None)),
            0,
            "a list of nobody"
        );
    }

    /// `0x6d90fb`-`0x6d9165`: the quest givers are re-asked when the raid roster comes or goes
    /// with our object held, not on every list.
    #[test]
    fn the_quest_givers_are_reasked_only_when_the_raid_roster_flips() {
        let (mut world, rx) = list_world();
        let me = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(ME, me);
        let party = |t| group_list(t, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
        let mut asks = Vec::new();
        for ev in [party(0), party(0), party(1), party(1), party(0)] {
            handle(&mut world, run_list, ev);
            let asked = rx
                .try_iter()
                .filter(|c| matches!(c, ClientCommand::QuestgiverStatusMultipleQuery));
            asks.push(asked.count());
        }
        assert_eq!(asks, [0, 0, 1, 0, 1]);
    }

    /// `0x572f90`: the clear drops a held roster with its line and `RAID_ROSTER_UPDATE`, then
    /// empties the board (`0x573007`) and fires `RAID_TARGET_UPDATE` and `PLAYER_ROLES_ASSIGNED`.
    #[test]
    fn the_roster_clear_empties_the_board_after_its_signal() {
        let (mut world, _rx) = list_world();
        let rows = || vec![member(0x22, "Aldwyn")];
        handle(
            &mut world,
            run_list,
            group_list(1, rows(), 0x22, loot(3, 0, 2)),
        );
        world
            .resource_mut::<GroupState>()
            .apply_raid_target(7, 0x22);
        let fired = handle(
            &mut world,
            run_list,
            group_list(0, rows(), 0x22, loot(3, 0, 2)),
        )
        .fired;
        let roster = fired
            .iter()
            .position(|e| *e == "RAID_ROSTER_UPDATE")
            .unwrap();
        assert_eq!(
            &fired[roster..roster + 3],
            [
                "RAID_ROSTER_UPDATE",
                "RAID_TARGET_UPDATE",
                "PLAYER_ROLES_ASSIGNED"
            ]
        );
        assert_eq!(world.resource::<GroupState>().raid_targets, [0; 8]);
    }

    /// `0x6cc255`: a failed swap's line, then `RAID_ROSTER_UPDATE`.
    #[test]
    fn a_failed_swap_signals_the_raid_roster_after_its_line() {
        let (mut world, _rx) = list_world();
        fn run(In(ev): In<SessionEvent>, world: &mut World) {
            use bevy::ecs::system::RunSystemOnce;
            world.run_system_once_with(on_command_result, ev).unwrap();
        }
        let swap = command_result(
            party_operation::SWAP,
            party_result::IN_COMBAT_OR_SWAP_FAILED,
        );
        let h = handle(&mut world, run, swap);
        assert_eq!(h.lines, [UiError::key("ERR_GROUP_SWAP_FAILED")]);
        assert_eq!(h.queued, ["<world>", "RAID_ROSTER_UPDATE"]);
    }

    /// `0x574edb` -> `0x574d00`: each start's name registration answers on its own, a finish
    /// between them notwithstanding.
    #[test]
    fn every_ready_check_start_waits_on_its_own_name_registration() {
        let (mut world, _rx) = list_world();
        fn run(In(ev): In<SessionEvent>, world: &mut World) {
            use bevy::ecs::system::RunSystemOnce;
            world.run_system_once_with(on_ready_check, ev).unwrap();
        }
        let initiator = player_guid(0x44);
        let start = || SessionEvent::ReadyCheckStarted { initiator };
        handle(&mut world, run, start());
        handle(&mut world, run, SessionEvent::ReadyCheckFinished);
        handle(&mut world, run, start());
        assert_eq!(
            name_waits(&world),
            [
                (initiator, NameWait::ReadyCheck),
                (initiator, NameWait::ReadyCheck)
            ]
        );
        world
            .resource_mut::<NameCache>()
            .insert_player(initiator, "Aldwyn".into(), None);
        name_landed(&mut world, initiator, true);
        assert!(name_waits(&world).is_empty());
    }

    /// `0x5744f0`: the confirm's `READY_CHECK_CONFIRM` names each token naming the member, read
    /// off the lent `World` at the packet's step (`0x60bb70`), with no unit fixture.
    #[test]
    fn a_ready_check_confirm_names_the_members_token_off_the_world() {
        let (mut world, _rx) = list_world();
        fn run(In(ev): In<SessionEvent>, world: &mut World) {
            use bevy::ecs::system::RunSystemOnce;
            world.run_system_once_with(on_ready_check, ev).unwrap();
            crate::ui_host::script::live::fire_handler_events(world);
        }
        let (a, b) = (player_guid(1), player_guid(2));
        for (guid, name) in [(ME, "Me"), (a, "Aldwyn"), (b, "Brisca")] {
            world
                .resource_mut::<NameCache>()
                .insert_player(guid, name.into(), None);
        }
        send_rows(
            &mut world,
            0,
            vec![member(a, "Aldwyn"), member(b, "Brisca")],
            ME,
        );
        let script = benilla_ui::script::UiScript::new().unwrap();
        script
            .run(
                r#"READY = {}
                   local f = CreateFrame("Frame")
                   f:RegisterEvent("READY_CHECK_CONFIRM")
                   f:SetScript("OnEvent", function(_, _, unit, ready)
                       table.insert(READY, unit .. ":" .. tostring(ready))
                   end)"#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        run(
            In(SessionEvent::ReadyCheckStarted { initiator: ME }),
            &mut world,
        );
        let confirm = SessionEvent::ReadyCheckConfirm {
            guid: b,
            ready: true,
        };
        run(In(confirm), &mut world);
        let seen: Vec<String> = world
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval("return READY")
            .unwrap();
        assert_eq!(seen, ["party2:true"]);
    }

    /// `0x52c780`-`0x52c7a1`: only a party slot's object enables and disables its member.
    #[test]
    fn only_a_party_slot_enables_its_member() {
        let mut group = GroupState::default();
        let raid = vec![
            member(0x22, "Aldwyn"),
            GroupMemberEntry {
                flags: 1,
                ..member(0x23, "Brisca")
            },
        ];
        group.apply_list(1, 0, raid, 0x22, None, None);
        assert!(member_enabled(&group, 0x22), "our subgroup's slot");
        assert!(
            !member_enabled(&group, 0x23),
            "a raid row in another subgroup"
        );
        assert!(!member_enabled(&group, 0x99), "a stranger");
        let _ = group.clear_all();
        assert!(
            !member_enabled(&group, 0x22),
            "the clear-all emptied the slots"
        );
    }

    /// A list with its header's dungeon finder slot set.
    fn with_slot(mut ev: SessionEvent, slot: u32) -> SessionEvent {
        if let SessionEvent::GroupList { lfg_slot, .. } = &mut ev {
            *lfg_slot = slot;
        }
        ev
    }

    /// `0x52d858`, `0x6d8d9d` -> `0x52c0a0`: the clear-all zeroes the dungeon finder slot, so every
    /// list naming one queues `LFG_UPDATE`, changed or not, ahead of the restricted setter's
    /// `PARTY_LFG_RESTRICTED` (`0x6d8dad`); the all-zero list queues none.
    #[test]
    fn every_list_naming_a_dungeon_finder_slot_queues_lfg_update() {
        let (mut world, _rx) = list_world();
        let party = |restricted| {
            let ev = group_list(0, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
            with_slot(list_with(ev, 0, restricted, 0), 0x0600_0105)
        };
        let fired = handle(&mut world, run_list, party(true)).fired;
        let at = |e| fired.iter().position(|f| *f == e);
        assert!(
            at("LFG_UPDATE") < at("PARTY_LFG_RESTRICTED") && at("LFG_UPDATE").is_some(),
            "{fired:?}"
        );
        assert!(handle(&mut world, run_list, party(true))
            .fired
            .contains(&"LFG_UPDATE"));
        assert!(!handle(&mut world, run_list, leave_list())
            .fired
            .contains(&"LFG_UPDATE"));
    }

    /// The join edge (`0x6d918a` -> `0x6d91bc` -> `0x559310`): a first list seating a member asks the
    /// dungeon finder's status again; a resent one, with the group already held, does not.
    #[test]
    fn a_first_list_asks_the_dungeon_finder_status_and_a_resent_one_does_not() {
        let (mut world, rx) = list_world();
        world.init_resource::<crate::frames::lfg::LfgEngine>();
        let party = || group_list(0, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
        let asks = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
            rx.try_iter()
                .filter(|c| {
                    matches!(
                        c,
                        ClientCommand::Lfg(benilla_ui::script::LfgRequest::GetStatus)
                    )
                })
                .count()
        };
        handle(&mut world, run_list, party());
        assert_eq!(asks(&rx), 1, "the join");
        handle(&mut world, run_list, party());
        assert_eq!(asks(&rx), 0, "a resent list");
    }

    /// `0x6cc274`: the kick vote's reason ask raises `VOTE_KICK_REASON_NEEDED` naming the member,
    /// with no line.
    #[test]
    fn the_kick_votes_reason_ask_raises_its_event_with_no_line() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = handler_world();
        crate::frames::action::take_lines_in_turn();
        world
            .run_system_once_with(
                on_command_result,
                SessionEvent::PartyCommandResult {
                    operation: party_operation::INVITE,
                    member: "Brisca".into(),
                    result: party_result::VOTE_KICK_REASON_NEEDED,
                    value: 0,
                },
            )
            .unwrap();
        assert_eq!(
            world.resource::<UiEvents>().names(),
            ["VOTE_KICK_REASON_NEEDED"]
        );
        assert!(crate::frames::action::take_lines_in_turn().is_empty());
    }

    /// A list with its header's role byte, restricted bit and difficulties set.
    fn list_with(mut ev: SessionEvent, roles: u8, restricted: bool, dungeon: u8) -> SessionEvent {
        if let SessionEvent::GroupList {
            own_roles,
            lfg_restricted,
            difficulties,
            ..
        } = &mut ev
        {
            *own_roles = roles;
            *lfg_restricted = restricted;
            *difficulties = Some(benilla_protocol::messages::GroupDifficulties {
                dungeon,
                raid: 0,
                dynamic: 0,
            });
        }
        ev
    }

    /// `0x6d8c64`-`0x6d8e87` before `0x6d8f83`-`0x6d8fc3` and `0x574f10`: a listener at the list's
    /// early raises reads the slots seated, the role byte the clear-all zeroed, and the loot, the
    /// difficulties and the raid roster the list found; at the rebuild's signal, the list's own.
    #[test]
    fn the_lists_early_raises_read_the_old_loot_difficulties_and_roster() {
        let (mut world, _rx) = list_world();
        for (guid, name) in [(0x22, "Aldwyn"), (0x23, "Brisca"), (ME, "Me")] {
            world
                .resource_mut::<NameCache>()
                .insert_player(guid, name.into(), None);
        }
        let party = group_list(0, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
        handle(&mut world, run_list, list_with(party, 2, false, 0));
        let rows = vec![member(0x22, "Aldwyn"), member(0x23, "Brisca")];
        let raid = list_with(group_list(1, rows, 0x22, loot(0, 0, 3)), 4, true, 1);
        run_list(In(raid), &mut world);

        assert!(UiEvents::walk_to_for_test(
            &mut world,
            "PARTY_LFG_RESTRICTED"
        ));
        let g = world.resource::<GroupState>();
        assert_eq!(g.party_slots().count(), 2, "the member loop seated both");
        assert_eq!(g.own_roles, 0, "the clear-all's zero (`0x52d852`)");
        assert_eq!(g.loot.map(|l| (l.method, l.threshold)), Some((3, 2)));
        assert_eq!(g.difficulties.dungeon, 0);
        assert!(!g.in_raid(), "no roster before the rebuild");

        assert!(UiEvents::walk_to_for_test(&mut world, "RAID_ROSTER_UPDATE"));
        let g = world.resource::<GroupState>();
        assert_eq!(g.own_roles, 4);
        assert_eq!(g.loot.map(|l| (l.method, l.threshold)), Some((0, 3)));
        assert_eq!(g.difficulties.dungeon, 1);
        assert!(g.in_raid());
    }

    /// `0x52beae` before `0x6d8fc3`: the threshold line shows inside the loot setter, so a list
    /// forced onto no held group still reads the old difficulties at it, and the list's after.
    #[test]
    fn the_threshold_line_reads_the_difficulties_before_the_list_writes_them() {
        let (mut world, _rx) = list_world();
        world
            .resource_mut::<NameCache>()
            .insert_player(0x22, "Aldwyn".into(), None);
        let party = group_list(0, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
        run_list(In(list_with(party, 0, false, 1)), &mut world);
        crate::frames::action::take_lines_in_turn();
        let mut at_line = None;
        assert!(UiEvents::walk_until_for_test(&mut world, |w| {
            let threshold = crate::frames::action::take_lines_in_turn()
                .iter()
                .any(|l| l.key == "ERR_SET_LOOT_THRESHOLD_S");
            if threshold {
                at_line = Some(w.resource::<GroupState>().difficulties.dungeon);
            }
            threshold
        }));
        assert_eq!(at_line, Some(0), "the old dungeon difficulty at the line");
        UiEvents::walk_for_test(&mut world);
        assert_eq!(world.resource::<GroupState>().difficulties.dungeon, 1);
    }

    /// In a party our assignment is gone from the leave's acknowledgement on (`0x6cbf16`), before the
    /// empty list.
    #[test]
    fn our_assignment_between_the_leave_ack_and_list() {
        check_assignment(0);
    }

    /// In a raid the acknowledgement clears the party byte alone: our row's rank and assignment stand
    /// until the list (`0x52ca17`).
    #[test]
    fn our_assignment_clears_but_our_raid_rank_stands() {
        check_assignment(GROUPTYPE_RAID);
    }

    /// Our assistant rank and main-assist mark, as Lua reads them, across a leave in a group of `kind`.
    fn check_assignment(kind: u8) {
        use crate::ui_host::script::live::with_live_world;
        use benilla_protocol::messages::{GROUP_MEMBER_ASSISTANT, GROUP_MEMBER_MAIN_ASSIST};
        use bevy::ecs::system::RunSystemOnce;

        let (mut world, _rx) = list_world();
        // The resolver needs our object (`0x5201b9`).
        let me = world
            .spawn((
                benilla_session::net::Guid(ME),
                benilla_session::net::SelfPlayer,
                GlobalTransform::default(),
                ObjectStore(
                    benilla_protocol::messages::ObjectFields::from_pairs(&[(
                        benilla_protocol::field::FIELD_OBJECT_TYPE,
                        0x19,
                    )])
                    .into_created(benilla_protocol::messages::ObjectType::Player),
                ),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(ME, me);
        world.insert_non_send_resource(benilla_ui::script::UiScript::new().unwrap());
        let mut list = group_list(kind, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
        if let SessionEvent::GroupList {
            own_flags,
            own_assignments,
            ..
        } = &mut list
        {
            *own_assignments = 0x85;
            *own_flags = GROUP_MEMBER_MAIN_ASSIST | GROUP_MEMBER_ASSISTANT;
        }
        handle(&mut world, run_list, list);
        assert_eq!(world.resource::<GroupState>().own_assignments, 0x85);

        let read = |world: &mut World| {
            with_live_world(world, |s| {
                s.eval::<(bool, bool)>(
                    "return IsRaidOfficer() == 1, GetPartyAssignment('MAINASSIST', 'player') == 1",
                )
                .unwrap()
            })
            .unwrap()
        };
        let raid = kind == GROUPTYPE_RAID;
        assert_eq!(read(&mut world), (raid, true));

        let ack = command_result(party_operation::LEAVE, party_result::OK);
        world.run_system_once_with(on_command_result, ack).unwrap();
        UiEvents::walk_for_test(&mut world);
        assert_eq!(read(&mut world), (raid, raid));
        assert_eq!(world.resource::<GroupState>().own_assignments, 0);

        handle(&mut world, run_list, leave_list());
        assert_eq!(read(&mut world), (false, false));
    }

    /// `0x52d852`, `0x6d8a82`, `0x6d91e7`: the clear-all zeroes our role byte, so after a disband a
    /// list naming the same roles fires `PLAYER_ROLES_ASSIGNED`, and the byte reads 0 between.
    #[test]
    fn the_clear_all_zeroes_our_roles_and_the_next_list_assigns_them() {
        let (mut world, _rx) = list_world();
        let with_roles = || {
            list_with(
                group_list(0, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2)),
                2,
                false,
                0,
            )
        };
        handle(&mut world, run_list, with_roles());
        let resync = handle(&mut world, run_list, with_roles());
        assert!(
            !resync.fired.contains(&"PLAYER_ROLES_ASSIGNED"),
            "the same roles: {:?}",
            resync.fired
        );
        fn destroyed(In(ev): In<SessionEvent>, world: &mut World) {
            use bevy::ecs::system::RunSystemOnce;
            world.run_system_once_with(on_destroyed, ev).unwrap();
        }
        let h = handle(&mut world, destroyed, SessionEvent::GroupDestroyed);
        assert!(
            h.unique.contains(&"PLAYER_ROLES_ASSIGNED"),
            "{:?}",
            h.unique
        );
        assert_eq!(world.resource::<GroupState>().own_roles, 0);
        let h = handle(&mut world, run_list, with_roles());
        assert!(h.fired.contains(&"PLAYER_ROLES_ASSIGNED"), "{:?}", h.fired);
        assert_eq!(world.resource::<GroupState>().own_roles, 2);
    }

    /// `0x6d8fd6` -> `0x52d8a0` -> `0x52cb40`: a list with no rows resets the loot and clears the
    /// opt-out with its send.
    #[test]
    fn the_loot_reset_clears_the_opt_out_with_its_send() {
        let (mut world, rx) = list_world();
        let party = group_list(0, vec![member(0x22, "Aldwyn")], 0x22, loot(0, 0, 3));
        handle(&mut world, run_list, party);
        world.resource_mut::<GroupState>().opt_out_of_loot = true;
        let _ = rx.try_iter().count();
        handle(&mut world, run_list, leave_list());
        let g = world.resource::<GroupState>();
        assert!(!g.opt_out_of_loot);
        assert_eq!(g.loot, None, "group loot at uncommon");
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::OptOutOfLoot { on: false })));
    }

    /// `0x52d7da`/`0x6d8f0c`/`0x5754dd` and `0x52d7a7`/`0x6d8ef1`/`0x5754c3`: a departed member's
    /// targeted clear names their guid when no object is held, else their unheld charm or summon.
    #[test]
    fn a_departed_member_clears_their_unheld_self_or_their_unheld_pet() {
        let mut world = handler_world();
        let (gone, bare, owner, out_pet, kept_owner, held_pet) = (
            0x21u64,
            0x22u64,
            0x23u64,
            0xF140_0000_0000_0031u64,
            0x24u64,
            0xF140_0000_0000_0032u64,
        );
        let summoning = |pet: u64| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_SUMMON, pet as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                    (pet >> 32) as u32,
                ),
            ]))
        };
        let e_bare = world
            .spawn(ObjectStore(benilla_protocol::ObjectFields::default()))
            .id();
        let e_owner = world.spawn(summoning(out_pet)).id();
        let e_kept = world.spawn(summoning(held_pet)).id();
        let e_pet = world.spawn_empty().id();
        let index = &mut world.resource_mut::<GuidIndex>().0;
        index.insert(bare, e_bare);
        index.insert(owner, e_owner);
        index.insert(kept_owner, e_kept);
        index.insert(held_pet, e_pet);
        assert_eq!(departed_target(&world, gone), Some(gone));
        assert_eq!(departed_target(&world, bare), None);
        assert_eq!(departed_target(&world, owner), Some(out_pet));
        assert_eq!(departed_target(&world, kept_owner), None);
    }

    /// `0x67a322`: a denied name query tells its callbacks failure, and the two roster-line
    /// callbacks return on it (`0x572d99`, `0x572496`): no arrival or departure line, while the
    /// row's count-down still signals (`0x572d79`).
    #[test]
    fn a_denied_name_shows_no_roster_line() {
        let (mut world, _rx) = list_world();
        let (a, x) = (player_guid(7), player_guid(8));
        for (guid, name) in [(a, "Aldwyn"), (ME, "Me")] {
            world
                .resource_mut::<NameCache>()
                .insert_player(guid, name.into(), None);
        }
        send_rows(&mut world, 1, vec![member(a, "Aldwyn")], a);
        send_rows(
            &mut world,
            1,
            vec![member(a, "Aldwyn"), member(x, "Xan")],
            a,
        );
        let gone = player_guid(9);
        push_wait(
            &mut world,
            (gone, NameWait::Line("ERR_RAID_MEMBER_REMOVED_S")),
        );
        world.init_resource::<crate::frames::chat::ChatLog>();
        let script = benilla_ui::script::UiScript::new().unwrap();
        script
            .run(
                r#"ERR_RAID_MEMBER_ADDED_S = "%s has joined the raid group."
                ERR_RAID_MEMBER_REMOVED_S = "%s has left the raid group." Rosters = 0
                local f = CreateFrame("Frame") f:RegisterEvent("RAID_ROSTER_UPDATE")
                f:SetScript("OnEvent", function() Rosters = Rosters + 1 end)"#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        // The deny path caches an empty name, then tells the callbacks.
        for guid in [x, gone] {
            world
                .resource_mut::<NameCache>()
                .insert_player(guid, String::new(), None);
            name_landed(&mut world, guid, false);
        }
        assert!(
            world
                .resource::<crate::frames::chat::ChatLog>()
                .pending_lines()
                .is_empty(),
            "{:?}",
            world
                .resource::<crate::frames::chat::ChatLog>()
                .pending_lines()
        );
        let rosters: i64 = world
            .non_send_resource::<benilla_ui::script::UiScript>()
            .lua()
            .globals()
            .get("Rosters")
            .unwrap();
        assert_eq!(rosters, 1, "the row's callback ignores the flag");
        assert!(name_waits(&world).is_empty());
    }

    /// `0x575113`-`0x57511e`, `0x5751df`: the rebuild walks the old rows for departures only when
    /// the roster was last rebuilt off a list of the same battleground bit, which game init sets to
    /// none (`0x57575d`): a battleground's raid list onto a real raid shows no departure line, nor
    /// does the real list after it; a second real list does.
    #[test]
    fn departures_show_only_off_a_roster_of_the_same_battleground_bit() {
        let (mut world, _rx) = list_world();
        let (a, b, c) = (player_guid(7), player_guid(8), player_guid(9));
        for (guid, name) in [(a, "Aldwyn"), (b, "Bryn"), (c, "Cael"), (ME, "Me")] {
            world
                .resource_mut::<NameCache>()
                .insert_player(guid, name.into(), None);
        }
        assert_eq!(world.resource::<GroupState>().roster_battleground, None);
        send_rows(
            &mut world,
            1,
            vec![member(a, "Aldwyn"), member(b, "Bryn")],
            a,
        );
        assert_eq!(
            world.resource::<GroupState>().roster_battleground,
            Some(false)
        );
        let removed = |h: &Handled| {
            h.lines
                .iter()
                .filter(|l| l.key == "ERR_RAID_MEMBER_REMOVED_S")
                .count()
        };
        let mut bg = group_list(1, vec![member(c, "Cael")], c, loot(3, 0, 2));
        if let SessionEvent::GroupList {
            battleground,
            group_guid,
            ..
        } = &mut bg
        {
            *battleground = true;
            *group_guid = 0x1F5;
        }
        let h = handle(&mut world, run_list, bg);
        assert_eq!(removed(&h), 0, "{:?}", h.lines);
        assert!(
            h.lines.iter().any(|l| l.key == "ERR_RAID_MEMBER_ADDED_S"),
            "arrivals are not gated: {:?}",
            h.lines
        );
        assert_eq!(
            world.resource::<GroupState>().roster_battleground,
            Some(true)
        );
        let h = send_rows(&mut world, 1, vec![member(a, "Aldwyn")], a);
        assert_eq!(removed(&h), 0, "{:?}", h.lines);
        let h = send_rows(&mut world, 1, vec![member(b, "Bryn")], b);
        assert_eq!(removed(&h), 1, "{:?}", h.lines);
    }

    /// `0x52bbf2`, `0x574d32`: the master-looter and ready-check callbacks act only on a record,
    /// which a denial leaves none of (`0x67a322`): no `ERR_NEW_LOOT_MASTER_S` and no
    /// `READY_CHECK`; the same callbacks on a landed name show the line and fire the event.
    #[test]
    fn a_denied_name_shows_no_master_line_and_starts_no_ready_check() {
        let (mut world, _rx) = list_world();
        world.init_resource::<crate::frames::chat::ChatLog>();
        let script = benilla_ui::script::UiScript::new().unwrap();
        script
            .run(
                r#"ERR_NEW_LOOT_MASTER_S = "%s is now the loot master." Checks = {}
                local f = CreateFrame("Frame") f:RegisterEvent("READY_CHECK")
                f:SetScript("OnEvent", function(_, _, who) Checks[#Checks + 1] = who end)"#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        let checks = |world: &World| -> Vec<String> {
            let lua = world
                .non_send_resource::<benilla_ui::script::UiScript>()
                .lua()
                .clone();
            let t: mlua::Table = lua.globals().get("Checks").unwrap();
            t.sequence_values::<String>().map(Result::unwrap).collect()
        };
        let (denied, named) = (player_guid(7), player_guid(8));
        for (guid, name, ok) in [(denied, "", false), (named, "Aldwyn", true)] {
            push_wait(&mut world, (guid, NameWait::Master));
            push_wait(&mut world, (guid, NameWait::ReadyCheck));
            world
                .resource_mut::<NameCache>()
                .insert_player(guid, name.into(), None);
            name_landed(&mut world, guid, ok);
            if !ok {
                assert!(
                    world
                        .resource::<crate::frames::chat::ChatLog>()
                        .pending_lines()
                        .is_empty(),
                    "{:?}",
                    world
                        .resource::<crate::frames::chat::ChatLog>()
                        .pending_lines()
                );
                assert!(checks(&world).is_empty(), "{:?}", checks(&world));
            }
        }
        assert_eq!(
            world
                .resource::<crate::frames::chat::ChatLog>()
                .pending_lines()
                .len(),
            1
        );
        assert_eq!(checks(&world), vec!["Aldwyn".to_string()]);
        assert!(name_waits(&world).is_empty());
    }

    /// `0x575062` -> `0x572d90`, `0x6d8e7b`: a roster arrival whose name is not cached shows no
    /// line at the rebuild and its line when the name lands; a party leave needs a cached name.
    #[test]
    fn a_roster_line_waits_for_its_name_and_a_leave_needs_one() {
        let (mut world, _rx) = list_world();
        let (a, x) = (player_guid(7), player_guid(8));
        for (guid, name) in [(a, "Aldwyn"), (ME, "Me")] {
            world
                .resource_mut::<NameCache>()
                .insert_player(guid, name.into(), None);
        }
        send_rows(&mut world, 1, vec![member(a, "Aldwyn")], a);
        let h = send_rows(
            &mut world,
            1,
            vec![member(a, "Aldwyn"), member(x, "Xan")],
            a,
        );
        assert!(
            !h.lines.iter().any(|l| l.key == "ERR_RAID_MEMBER_ADDED_S"),
            "{:?}",
            h.lines
        );
        // The seat's callback, then the line's before the row's (`0x52d667`, `0x575062` before
        // `0x5753b5`).
        assert_eq!(
            name_waits(&world),
            [
                (x, NameWait::Party),
                (x, NameWait::Line("ERR_RAID_MEMBER_ADDED_S")),
                (x, NameWait::Raid)
            ]
        );
        // At the landing the line shows before `RAID_ROSTER_UPDATE` (`0x572ddd` before `0x572d79`):
        // a listener of the event finds the line already added.
        world.init_resource::<crate::frames::chat::ChatLog>();
        let script = benilla_ui::script::UiScript::new().unwrap();
        let pending = script
            .lua()
            .create_function(|_, ()| {
                Ok(crate::ui_host::script::safe_world::with_world(|w| {
                    w.resource::<crate::frames::chat::ChatLog>()
                        .pending_lines()
                        .len()
                }))
            })
            .unwrap();
        script.lua().globals().set("PendingLines", pending).unwrap();
        script
            .run(
                r#"ERR_RAID_MEMBER_ADDED_S = "%s has joined the raid group."
                local f = CreateFrame("Frame") f:RegisterEvent("RAID_ROSTER_UPDATE")
                f:SetScript("OnEvent", function() SeenLines = PendingLines() end)"#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        world
            .resource_mut::<NameCache>()
            .insert_player(x, "Xan".into(), None);
        name_landed(&mut world, x, true);
        let seen: Option<i64> = world
            .non_send_resource::<benilla_ui::script::UiScript>()
            .lua()
            .globals()
            .get("SeenLines")
            .unwrap();
        assert_eq!(seen, Some(1), "the line ahead of the event");
        assert_eq!(
            world
                .resource::<crate::frames::chat::ChatLog>()
                .pending_lines(),
            ["Xan has joined the raid group."]
        );
        assert!(name_waits(&world).is_empty());

        // A party whose departed slot's name is not cached shows no leave line.
        let (mut world, _rx) = list_world();
        let y = player_guid(9);
        send_rows(
            &mut world,
            0,
            vec![member(a, "Aldwyn"), member(y, "Yra")],
            a,
        );
        world
            .resource_mut::<NameCache>()
            .insert_player(a, "Aldwyn".into(), None);
        let h = send_rows(&mut world, 0, vec![member(a, "Aldwyn")], a);
        assert!(
            !h.lines.iter().any(|l| l.key == "ERR_LEFT_GROUP_S"),
            "{:?}",
            h.lines
        );
    }
}

#[cfg(test)]
mod stat_signal_tests {
    use benilla_protocol::messages::PartyMemberStatsInfo;

    /// The dispatch's arms in `0x6cf740`'s order: a moved status word signals health and the power
    /// type's event and drops their own arms (`0x6cf743`), level before health (`0x6cf76e`), the
    /// faction on status bits `0x12` (`0x6cf7ea`), `UNIT_PET` on a new pet guid (`0x6cf876`), then
    /// the named pet's own arms.
    #[test]
    fn the_stats_dispatch_signals_in_its_order() {
        let old = PartyMemberStatsInfo {
            status: Some(0x1),
            cur_hp: Some(100),
            level: Some(10),
            ..Default::default()
        };
        let new = PartyMemberStatsInfo {
            status: Some(0x3),
            cur_hp: Some(50),
            cur_power: Some(7),
            level: Some(11),
            pet_guid: Some(0x99),
            pet_cur_hp: Some(5),
            pet_name: Some("Rex".into()),
            ..Default::default()
        };
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        super::member_stat_signals(&mut ui, 0x77, &old, &new, false);
        assert_eq!(
            ui.lines(),
            [
                "UNIT_HEALTH@0x77",
                "UNIT_MANA@0x77",
                "UNIT_LEVEL@0x77",
                "UNIT_FACTION@0x77",
                "UNIT_PET@0x77",
                "UNIT_NAME_UPDATE@0x99",
                "UNIT_HEALTH@0x99",
            ]
        );
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        super::member_stat_signals(&mut ui, 0x77, &new, &new, false);
        assert!(ui.lines().is_empty(), "nothing moved");
        // A delta whose mask high bit sets or clears status bit `0x20` (`0x6cfad2`) fires
        // nothing: the dispatch tests the mask for status (`0x6cf743`), not bit `0x20`.
        for (before, after) in [(0x1, 0x21), (0x21, 0x1)] {
            let old = PartyMemberStatsInfo {
                status: Some(before),
                cur_hp: Some(100),
                level: Some(10),
                ..Default::default()
            };
            let new = PartyMemberStatsInfo {
                status: Some(after),
                ..old.clone()
            };
            let mut ui = crate::ui_host::script::live::UiEvents::default();
            super::member_stat_signals(&mut ui, 0x77, &old, &new, false);
            assert!(
                ui.lines().is_empty(),
                "a bit-0x20-only status move fires nothing: {:?}",
                ui.lines()
            );
        }
        // `#1616` (`0x6cfda4`): forced refresh dispatches every arm once even when unchanged.
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        super::member_stat_signals(&mut ui, 0x77, &new, &new, true);
        let lines = ui.lines();
        assert!(lines.contains(&"UNIT_HEALTH@0x77".to_string()));
        assert!(lines.contains(&"UNIT_LEVEL@0x77".to_string()));
        assert!(lines.contains(&"UNIT_MAXHEALTH@0x77".to_string()));
        assert!(lines.contains(&"UNIT_PET@0x77".to_string()));
        assert!(lines.contains(&"UNIT_NAME_UPDATE@0x99".to_string()));
        assert!(
            !lines.contains(&"UNIT_FACTION@0x77".to_string()),
            "UNIT_FACTION checks status bits 0x12 directly (`0x6cf7e4`)"
        );
    }
}
