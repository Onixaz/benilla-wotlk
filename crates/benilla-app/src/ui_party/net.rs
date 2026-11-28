//! The group packet handlers. [`GroupState`] names the messages each packet implies and these queue
//! them by key, as the reference's error display takes a message id: the catalog row gives the
//! text, the surface and the sound. [`member_deactivated`] and [`roster_deactivated`] are the
//! object layer's hooks on a roster member's stream-out.

use benilla_protocol::messages::{GroupLootInfo, GroupMemberEntry, PartyMemberStatsInfo};
use bevy::prelude::*;

use benilla_protocol::{SessionEvent, SessionEventKind};

use super::difficulty::RaidMap;
use super::{GroupState, RosterStep, GROUPTYPE_RAID};
use crate::names::NameCache;
use crate::net::{ClientCommand, GuidIndex, NetCommands, NetHandlerApp, ObjectStore, SelfGuid};
use crate::sound::MessageSounds;
use crate::ui_action::signals::SignalSink;
use crate::ui_action::UiError;
use crate::ui_quest::QuestStatuses;
use crate::ui_script::live::{UiEvents, UniqueSignals};

/// The frame's unique signals (`0x615020`), absent in a bare app.
type Signals<'w> = Option<NonSendMut<'w, UniqueSignals>>;

/// Queue `event` with the frame's unique signals (`0x615020`).
fn unique(signals: &mut Signals, event: &'static str) {
    if let Some(signals) = signals.as_mut() {
        signals.unique_signal(event);
    }
}
use crate::unit_auras::UnitAuras;
use benilla_protocol::messages::{party_operation, party_result};

/// The join chime, played by name.
const INVITE_ACCEPT_SOUND: &str = "igPlayerInviteAccept";

/// One handler per group kind, plus the session-end listener.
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
        .net_handler(K::RaidDifficulty, on_difficulty)
        .net_handler(K::Disconnected, on_session_end);
}

/// The current map's raid wording, off `Map.dbc`.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct CurrentRaidMap<'w> {
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
    here: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
}

impl CurrentRaidMap<'_> {
    pub(super) fn kind(&self) -> RaidMap {
        RaidMap::of(self.here.as_ref().map(|m| m.0), self.maps.as_deref())
    }
}

/// `MSG_SET_DUNGEON_DIFFICULTY` and `MSG_SET_RAID_DIFFICULTY` (both arms of `0x526530`).
fn on_difficulty(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    map: CurrentRaidMap,
) {
    let lines = match ev {
        SessionEvent::DungeonDifficulty(set) => group.apply_dungeon_difficulty(set),
        SessionEvent::RaidDifficulty(set) => group.apply_raid_difficulty(set, map.kind()),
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
fn on_uninvited(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    mut signals: Signals,
    map: CurrentRaidMap,
) {
    if let SessionEvent::GroupUninvited = ev {
        let (before, kind) = (removal_start(&group), map.kind());
        let lines = group.apply_uninvited();
        let difficulty = removal_end(&mut group, &mut signals, before, kind);
        push_group_lines(&mut *ui, difficulty);
        push_group_lines(&mut *ui, lines);
        crate::ui_summon::cancel(&mut ui);
    }
}

/// The current difficulties before the party clear-all empties the party (`0x52d6e8`).
fn removal_start(group: &GroupState) -> (u32, u32) {
    (
        group.current_dungeon_difficulty(),
        group.current_raid_difficulty(),
    )
}

/// The party clear-all's tail when it ends a group (`0x52d6e0` with 1): the LFG bit cleared
/// without a signal (`0x52d85e`), the lines for a difficulty the emptied party changed
/// (`0x52d87b`), then `PARTY_MEMBERS_CHANGED` and `PLAYER_ROLES_ASSIGNED` queued with the frame's
/// unique signals (`0x52d885`, `0x52d88f`).
#[must_use]
fn removal_end(
    group: &mut GroupState,
    signals: &mut Signals,
    (dungeon, raid): (u32, u32),
    map: RaidMap,
) -> Vec<UiError> {
    group.lfg_restricted = false;
    unique(signals, "PARTY_MEMBERS_CHANGED");
    unique(signals, "PLAYER_ROLES_ASSIGNED");
    group.difficulty_lines(dungeon, raid, map)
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
/// clear-all's writes run as the step after the line (`0x6cbe4b` before `0x6cbe55`).
fn on_destroyed(In(ev): In<SessionEvent>, group: Res<GroupState>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::GroupDestroyed = ev {
        if let Some(line) = group.destroyed_line() {
            ui.line(line);
        }
        ui.world(|world| {
            let _ = world.run_system_cached(destroyed_clear_all);
        });
    }
}

/// `SMSG_GROUP_DESTROYED`'s clear-all and its tail (`0x6cbe55`-`0x6cbe66`).
fn destroyed_clear_all(
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    mut signals: Signals,
    map: CurrentRaidMap,
) {
    let before = removal_start(&group);
    group.slots_emptied = true;
    let difficulty = removal_end(&mut group, &mut signals, before, map.kind());
    push_group_lines(&mut *ui, difficulty);
    crate::ui_summon::cancel(&mut ui);
}

/// `SMSG_GROUP_LIST` (`0x6d8870`). Every write lands first; the raises follow in 12340's order:
/// the member loop's join lines (`0x6d8c64`), the unique signals (`PARTY_CONVERTED_TO_RAID`
/// `0x6d8d5c`, `PARTY_LEADER_CHANGED` `0x52bce4`, `PARTY_MEMBERS_CHANGED` `0x6d8dbc`,
/// `PARTY_LOOT_METHOD_CHANGED` `0x52be73`) queued for the frame, `PARTY_LFG_RESTRICTED`
/// (`0x52c0f8`), the new-group and leave lines (`0x6d8e08`, `0x6d8e87`), the loot setter's lines
/// (`0x52bd90`), the roster's lines, signals, board ask and ready-check leg (`0x574f10`,
/// `0x572f90`), the board ask (`0x6d90d6`), the difficulty lines (`0x6d91c9`),
/// `PLAYER_ROLES_ASSIGNED` (`0x6d91e7`), then the bar's refresh (`0x6d91ef`) and the ready check's
/// party leg (`0x6d920f`) as later steps.
#[allow(clippy::too_many_arguments)] // a handler's full input set
fn on_list(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    mut signals: Signals,
    mut sounds: ResMut<MessageSounds>,
    mut quest: ResMut<QuestStatuses>,
    self_guid: Res<SelfGuid>,
    names: Res<NameCache>,
    index: Res<GuidIndex>,
    commands: Res<NetCommands>,
    // Real: the stale window is wall-clock seconds (`0x6d8945`).
    clock: Res<Time<Real>>,
    map: CurrentRaidMap,
) {
    let SessionEvent::GroupList {
        group_type,
        own_flags,
        own_roles,
        members,
        leader,
        loot,
        difficulties,
        lfg_restricted,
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
    // The handler's before-state (`0x6d8a75`-`0x6d8b3a`): the difficulties, the leader, our roles
    // and the slots held.
    let difficulty_before = removal_start(&group);
    let old_leader = group.party_leader();
    let old_roles = group.own_roles;
    let old_slots = if group.slots_emptied {
        0
    } else {
        group.party_slots().count() as u32
    };
    // The roster as the rebuild finds it (`0x574f36`): its rows and its leader's (`0x575249`).
    let roster_before = group.in_raid();
    let old_raid_leader = if roster_before { old_leader } else { 0 };
    let held = old_slots != 0 || roster_before;
    let old_loot = group.loot;
    let was_converted = group.real_party_members != 0 && group.real_raid_members == 0;
    let raid = group_type == GROUPTYPE_RAID;
    // The rebuild's removed rows (`0x5751cc`): the old roster's members the list no longer has.
    let removed_rows = if raid && roster_before {
        group
            .members
            .iter()
            .filter(|old| !members.iter().any(|m| m.guid == old.guid))
            .count() as u32
    } else {
        0
    };
    group.own_roles = own_roles;
    group.apply_list_tail(difficulties, lfg_restricted);
    let rows = members.len();
    let shown = list(
        &mut group,
        &mut sounds,
        group_type,
        own_flags,
        members,
        leader,
        loot,
        &self_guid,
        &names,
        &index,
        &commands,
    );
    if !battleground {
        group.set_real_counts(raid, rows, leader);
    }
    let converted = !battleground && raid && was_converted && group.real_raid_members != 0;
    // A list with rows runs the loot setter, forced onto no held group (`0x6d8faf`); one without
    // runs the reset, which signals nothing (`0x6d8fd6`).
    let loot_set = match loot.filter(|_| rows != 0) {
        Some(new) => loot_setter(&mut group, old_loot, new, !held, &names, &commands),
        None => LootSet::default(),
    };
    let slots_now = group.party_slots().count() as u32;
    let difficulty_lines =
        group.difficulty_lines(difficulty_before.0, difficulty_before.1, map.kind());
    // A party list onto no held group asks for the board (`0x6d9091`-`0x6d90d6`); the rebuild asks
    // onto no held roster (`0x57561e`-`0x57565e`).
    let ask_marks = !raid && rows != 0 && !held;
    let rebuild_asks = raid && !roster_before;
    // The quest givers' statuses are re-asked when the raid roster comes or goes, with our object
    // held (`0x6d90fb`-`0x6d9165`).
    let roster_flipped = roster_before != group.in_raid();
    if roster_flipped && self_guid.0.is_some_and(|me| index.0.contains_key(&me)) {
        quest.bump_reask();
    }

    // The unique signals, queued for the frame's flush (`0x614760`) and so after every raise below.
    if converted {
        unique(&mut signals, "PARTY_CONVERTED_TO_RAID");
    }
    // The clear-all zeroed the leader (`0x52d834`), so every list naming one signals (`0x52bc86`).
    if leader != 0 {
        unique(&mut signals, "PARTY_LEADER_CHANGED");
    }
    unique(&mut signals, "PARTY_MEMBERS_CHANGED");
    if loot_set.signals {
        unique(&mut signals, "PARTY_LOOT_METHOD_CHANGED");
    }

    push_group_lines(&mut *ui, shown.joined);
    // The clear-all zeroed the bit too, so a list that sets it signals (`0x52c0d0`).
    if lfg_restricted {
        ui.fire("PARTY_LFG_RESTRICTED", Vec::new());
    }
    push_group_lines(&mut *ui, shown.lines);
    push_group_lines(&mut *ui, loot_set.lines);
    push_group_lines(&mut *ui, shown.raid_lines);
    match shown.roster {
        RosterStep::Rebuilt { signals } => {
            if signals {
                ui.fire("RAID_ROSTER_UPDATE", Vec::new());
            }
            ui.fire("PLAYER_ROLES_ASSIGNED", Vec::new());
            if rebuild_asks {
                ui.world(ask_raid_targets);
            }
            // The rebuild's own leg (`0x57568f`): the rows it removed and the old roster's leader.
            ui.write(move |s| s.ready_check_roster_update(removed_rows, old_raid_leader));
        }
        RosterStep::Cleared { dropped } => {
            if dropped {
                ui.fire("RAID_ROSTER_UPDATE", Vec::new());
            }
            // The board clears after the roster's signal (`0x573007`), then its own fires.
            ui.world(|world| {
                if let Some(mut group) = world.get_resource_mut::<GroupState>() {
                    group.raid_targets = [0; 8];
                }
                if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
                    ui.fire("RAID_TARGET_UPDATE", Vec::new());
                    ui.fire("PLAYER_ROLES_ASSIGNED", Vec::new());
                }
            });
        }
        RosterStep::None => {}
    }
    if ask_marks {
        ui.world(ask_raid_targets);
    }
    push_group_lines(&mut *ui, difficulty_lines);
    if old_roles != own_roles {
        ui.fire("PLAYER_ROLES_ASSIGNED", Vec::new());
    }
    // The list ends in the bar's refresh (`0x6d91ef`), then the ready check's party leg
    // (`0x6d920f`): the slots it lost and the leader it found.
    ui.world(crate::ui_action::usable_cache::step(
        crate::ui_action::usable_cache::Pass::Bar,
    ));
    let lost = old_slots.saturating_sub(slots_now);
    ui.write(move |s| s.ready_check_roster_update(lost, old_leader));
}

/// `MSG_RAID_TARGET_UPDATE` with mode `0xff`, the board ask (`0x6d90b9`-`0x6d90d6`), at its step.
fn ask_raid_targets(world: &mut World) {
    if let Some(commands) = world.get_resource::<NetCommands>() {
        let _ = commands.0.send(ClientCommand::RequestRaidTargets);
    }
}

/// What the loot setter (`0x52bd90`) shows and whether it signals.
#[derive(Debug, Default, PartialEq)]
struct LootSet {
    lines: Vec<UiError>,
    signals: bool,
}

/// The loot setter (`0x52bd90`), against the stored method, master and threshold (the reset's
/// group, nobody and uncommon while none is stored, `0x52d8a0`): a changed or forced method shows
/// its line (`0x52bddf`); a changed or forced master looter, under master loot, shows
/// `ERR_NEW_LOOT_MASTER_S` with its cached name or registers the name's callback (`0x52be2f`); a
/// changed or forced threshold shows its line (`0x52beae`). Any change signals (`0x52be73`,
/// `0x52bebb`).
fn loot_setter(
    group: &mut GroupState,
    old: Option<GroupLootInfo>,
    new: GroupLootInfo,
    force: bool,
    names: &NameCache,
    commands: &NetCommands,
) -> LootSet {
    let (method, master, threshold) = old.map_or((3, 0, 2), |o| (o.method, o.master, o.threshold));
    let mut out = LootSet::default();
    if force || method != new.method {
        let key = match new.method {
            0 => Some("ERR_SET_LOOT_FREEFORALL"),
            1 => Some("ERR_SET_LOOT_ROUNDROBIN"),
            2 => Some("ERR_SET_LOOT_MASTER"),
            3 => Some("ERR_SET_LOOT_GROUP"),
            4 => Some("ERR_SET_LOOT_NBG"),
            _ => None,
        };
        out.lines.extend(key.map(UiError::key));
        out.signals = true;
    }
    if force || master != new.master {
        if new.master != 0 && new.method == 2 {
            match names.resolve(new.master, commands) {
                Some(name) => out.lines.push(UiError::s("ERR_NEW_LOOT_MASTER_S", name)),
                None => group.loot_master_name_waits.push(new.master),
            }
        }
        out.signals = true;
    }
    if force || threshold != new.threshold {
        out.lines.push(UiError::args(
            "ERR_SET_LOOT_THRESHOLD_S",
            vec![crate::ui_action::FillArg::Global(format!(
                "ITEM_QUALITY{}_DESC",
                new.threshold
            ))],
        ));
        out.signals = true;
    }
    out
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
fn on_command_result(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    mut signals: Signals,
    map: CurrentRaidMap,
) {
    if let SessionEvent::PartyCommandResult {
        operation,
        member,
        result,
        value,
    } = ev
    {
        let (before, kind) = (removal_start(&group), map.kind());
        let line = group.apply_command_result(operation, &member, result, value);
        let left = operation == party_operation::LEAVE && result == party_result::OK;
        let difficulty = if left {
            removal_end(&mut group, &mut signals, before, kind)
        } else {
            Vec::new()
        };
        push_group_lines(&mut *ui, difficulty);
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
        if left {
            crate::ui_summon::cancel(&mut ui);
        }
    }
}

/// `SMSG_PARTY_MEMBER_STATS` and `_FULL` (`0x6cf9b0`): the record patched, then `UNIT_AURA` queued
/// for the member when its aura block moved (`0x6cf808`) and, with a pet named, for the pet when
/// the pet's block moved (`0x6cf941`), each fired at the frame's flush.
fn on_member_stats(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    signals: Option<NonSendMut<crate::ui_script::live::UniqueSignals>>,
) {
    if let SessionEvent::PartyMemberStats { guid, full, info } = ev {
        // Only a full packet or one carrying a block can move one.
        let moves = full || info.auras.is_some() || info.pet_auras.is_some();
        let before = moves.then(|| group.aura_blocks(guid));
        group.apply_stats(guid, full, *info);
        let (Some(before), Some(mut signals)) = (before, signals) else {
            return;
        };
        let after = group.aura_blocks(guid);
        if before.0 != after.0 {
            signals.unique_unit_signal(guid, "UNIT_AURA");
        }
        if after.2 != 0 && before.1 != after.1 {
            signals.unique_unit_signal(after.2, "UNIT_AURA");
        }
    }
}

/// `MSG_RAID_TARGET_UPDATE` (`0x5743b0`): the board's writes, then `RAID_TARGET_UPDATE` once per
/// packet (`0x57449b`), then, after a one-mark update naming its setter, the last pair's target, when
/// nonzero, gets the `CHAT_MSG_TARGETICONS` line (`0x5744cf` -> `0x50b0f0`): only for a target we
/// hold, with the setter's name cached, never queried.
fn on_raid_target(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    names: Res<NameCache>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
    commands: Res<NetCommands>,
) {
    let notice = match ev {
        SessionEvent::RaidTargetSet { setter, marks } => {
            group.apply_raid_targets(&marks);
            marks.last().copied().and_then(|(icon, target)| {
                if setter == 0 || target == 0 {
                    return None;
                }
                let store = index.0.get(&target).and_then(|e| stores.get(*e).ok())?;
                let setter = names.peek(setter)?.to_string();
                let target = names
                    .resolve_unit(target, Some(store), &commands)
                    .map(str::to_string);
                Some((setter, icon, target))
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
/// and the target's name, `UNKNOWNOBJECT` while it resolves, added through the chat add.
fn target_icon_line(world: &mut World, setter: &str, icon: u8, target: Option<String>) {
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
    let target = target.or_else(|| get("UNKNOWNOBJECT")).unwrap_or_default();
    let text = benilla_ui::strings::fill(
        &template,
        &[
            benilla_ui::strings::Arg::S(setter),
            benilla_ui::strings::Arg::S(setter),
            benilla_ui::strings::Arg::D(i64::from(icon) + 1),
            benilla_ui::strings::Arg::S(&target),
        ],
    );
    crate::ui_chat::add_now(
        world,
        crate::ui_chat::ChatLine::from(crate::ui_chat::ChatEvent::text_only(
            crate::ui_chat::ChatEventKind::TargetIcons,
            text,
        )),
    );
}

/// The three ready-check packets, each its handler's port in the engine with the `World` lent: the
/// start (`0x574d50`), whose `READY_CHECK` (`0x5747d0`) waits on the initiator's name, the confirm
/// (`0x5744f0`), whose `READY_CHECK_CONFIRM` names the tokens naming the member (`0x60bb70`), and
/// the finish (`0x572560`).
fn on_ready_check(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    names: Res<NameCache>,
    commands: Res<NetCommands>,
) {
    // The name asked with its callback (`0x574edb` -> `0x574d00`); a cached one fires at once. A
    // registration outlives a finish and a second start, each answering on its own.
    let name = match &ev {
        SessionEvent::ReadyCheckStarted { initiator } => {
            let name = names.resolve(*initiator, &commands).map(str::to_string);
            if name.is_none() {
                group.ready_check_name_waits.push(*initiator);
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

/// The group state dies with the socket, after the bridge's own teardown.
fn on_session_end(In(_): In<SessionEvent>, mut group: ResMut<GroupState>) {
    group.clear_session();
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

/// `SMSG_GROUP_LIST`'s writes: apply the roster and seat new members' records. Every member is name-queried
/// once: the answer's race, class and gender are the only source of them for a member we never see
/// streamed. A raid's rebuild counts the rows whose name is still to come, ours among them once
/// others are listed, and signals `RAID_ROSTER_UPDATE` only with none.
fn list(
    group: &mut GroupState,
    sounds: &mut MessageSounds,
    group_type: u8,
    own_flags: u8,
    members: Vec<GroupMemberEntry>,
    leader: u64,
    loot: Option<GroupLootInfo>,
    self_guid: &SelfGuid,
    names: &NameCache,
    index: &GuidIndex,
    net_commands: &NetCommands,
) -> super::ListOutcome {
    // Each row's name asked with its callback: a party slot's (`0x52d410` -> `0x52c3c0`) and, in a
    // raid, each roster row's, ours among them (`0x574f10` -> `0x572d60`).
    let own_subgroup = own_flags & super::GROUP_MEMBER_SUBGROUP;
    let raid = group_type == GROUPTYPE_RAID;
    group.party_name_waits.clear();
    group.raid_name_waits.clear();
    for m in &members {
        if names.resolve(m.guid, net_commands).is_none() {
            if m.flags & super::GROUP_MEMBER_SUBGROUP == own_subgroup {
                group.party_name_waits.push(m.guid);
            }
            if raid {
                group.raid_name_waits.push(m.guid);
            }
        }
    }
    if raid && !members.is_empty() {
        if let Some(own) = self_guid.0 {
            if names.resolve(own, net_commands).is_none() {
                group.raid_name_waits.push(own);
            }
        }
    }
    let names_pending = !group.raid_name_waits.is_empty();
    // Taken before `apply_list` consumes the list; `seat_new_records` then treats a member with
    // no record as new, the reference's `srcRec == 0`.
    let seats: Vec<(u64, bool)> = members
        .iter()
        .map(|m| (m.guid, m.listed_online()))
        .collect();
    let shown = group.apply_list_awaiting(
        group_type,
        own_flags,
        members,
        leader,
        loot,
        self_guid.0,
        names_pending,
    );
    if shown.invite_accept {
        sounds.push_cue(INVITE_ACCEPT_SOUND);
    }
    seat_new_records(group, &seats, index, net_commands);
    shown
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
    guid != 0 && !group.slots_emptied && group.party_slots().any(|m| m.guid == guid)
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

/// A player name landed: the callbacks the group registered on it run (`0x52c3c0`, `0x572d60`,
/// `0x52bbc0`, `0x574d00`), each in the answer's turn.
pub(crate) fn name_landed(world: &mut World, guid: u64) {
    let Some(mut group) = world.get_resource_mut::<GroupState>() else {
        return;
    };
    let party = group.party_name_waits.contains(&guid);
    group.party_name_waits.retain(|&g| g != guid);
    // Each registration counts the pending queries down; the last fires (`0x572d60`-`0x572d79`).
    let raid_before = group.raid_name_waits.len();
    group.raid_name_waits.retain(|&g| g != guid);
    let raid = raid_before != group.raid_name_waits.len() && group.raid_name_waits.is_empty();
    // The master looter's line, one per registration (`0x52bbf7`).
    let masters = group
        .loot_master_name_waits
        .iter()
        .filter(|&&g| g == guid)
        .count();
    group.loot_master_name_waits.retain(|&g| g != guid);
    // Each ready check's registration raises `READY_CHECK` (`0x574d37`).
    let initiators = group
        .ready_check_name_waits
        .iter()
        .filter(|&&g| g == guid)
        .count();
    group.ready_check_name_waits.retain(|&g| g != guid);
    if party || raid {
        crate::ui_script::live::queue_unit_signal(world, 0, "PARTY_MEMBERS_CHANGED");
    }
    if raid {
        crate::ui_script::safe_world::raise(world, "RAID_ROSTER_UPDATE", Vec::new());
    }
    if masters + initiators == 0 {
        return;
    }
    let name = world
        .get_resource::<NameCache>()
        .and_then(|n| n.peek(guid))
        .unwrap_or_default()
        .to_string();
    for _ in 0..masters {
        crate::ui_action::show_line_in_world(
            world,
            "ui_party",
            UiError::s("ERR_NEW_LOOT_MASTER_S", &name),
        );
    }
    for _ in 0..initiators {
        crate::ui_script::safe_world::lend(world, |s| s.ready_check_initiated(&name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::ClientCommand;
    use crate::ui_script::live::UniqueSignals;
    use benilla_protocol::guid;
    use benilla_protocol::messages::member_status;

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
        world.init_resource::<crate::ui_script::live::UiEvents>();
        world.init_resource::<NameCache>();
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
        let fired = world.resource::<crate::ui_script::live::UiEvents>().names();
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
        crate::ui_action::take_lines_in_turn();
        world
            .run_system_once_with(on_command_result, leave)
            .unwrap();
        let keys: Vec<&str> = crate::ui_action::take_lines_in_turn()
            .iter()
            .map(|e| e.key)
            .collect();
        assert_eq!(
            keys,
            ["ERR_DUNGEON_DIFFICULTY_CHANGED_S", "ERR_LEFT_GROUP_YOU"]
        );
        // Each line at the display in the handler's turn (`0x6cbf1d`), then `CANCEL_SUMMON` (`0x6cbf2e`).
        assert_eq!(
            world.resource::<crate::ui_script::live::UiEvents>().names(),
            ["<world>", "<world>", "CANCEL_SUMMON"]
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

    /// `0x6cbe80`, `0x5725a0`, `0x5725c0`: one line each; `0x57264c`: the echo names a cached
    /// member and shows nothing for an uncached one.
    #[test]
    fn the_notices_show_their_lines_and_the_echo_needs_a_cached_name() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = handler_world();
        crate::ui_action::take_lines_in_turn();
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
            crate::ui_action::take_lines_in_turn(),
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

    /// [`list`] over a bare roster, with no streamed member.
    fn send_rows(
        group: &mut GroupState,
        sounds: &mut MessageSounds,
        group_type: u8,
        members: Vec<GroupMemberEntry>,
        leader: u64,
        me: Option<u64>,
        names: &NameCache,
        index: &GuidIndex,
        net: &NetCommands,
    ) -> super::super::ListOutcome {
        list(
            group,
            sounds,
            group_type,
            0,
            members,
            leader,
            None,
            &SelfGuid(me),
            names,
            index,
            net,
        )
    }

    #[test]
    fn the_roster_warms_every_member_into_the_name_cache_once() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut group = GroupState::default();
        let mut names = NameCache::default();
        let (leader, far) = (player_guid(7), player_guid(8));
        let rows = || vec![member(leader, "Aldwyn"), member(far, "Brisca")];
        let mut sounds = MessageSounds::default();
        let index = GuidIndex::default();
        send_rows(
            &mut group,
            &mut sounds,
            0,
            rows(),
            leader,
            None,
            &names,
            &index,
            &net,
        );
        let asked: Vec<u64> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::NameQuery { guid } => Some(guid),
                _ => None,
            })
            .collect();
        assert_eq!(asked, vec![leader, far], "both asked, in roster order");
        assert_eq!(
            group.party_name_waits,
            vec![leader, far],
            "each slot's callback registered (`0x52d410` -> `0x52c3c0`)"
        );

        // The answer lands for one of them; the re-sent roster asks for neither.
        names.insert_player(leader, "Aldwyn".into(), Some((1, 4, 1)));
        send_rows(
            &mut group,
            &mut sounds,
            0,
            rows(),
            leader,
            None,
            &names,
            &index,
            &net,
        );
        assert!(
            rx.try_iter()
                .all(|c| !matches!(c, ClientCommand::NameQuery { .. })),
            "a re-sent roster re-asks nothing"
        );
        assert_eq!(names.player_traits(leader), Some((1, 4, 1)));
    }

    /// The rebuild counts the rows whose name has not landed, ours among them once others are
    /// listed, and holds its `RAID_ROSTER_UPDATE` back while any is pending (`0x5755fa`).
    #[test]
    fn a_raid_list_signals_the_roster_only_once_every_name_is_held() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut group = GroupState::default();
        let mut names = NameCache::default();
        let (me, a, b) = (player_guid(1), player_guid(7), player_guid(8));
        let mut sounds = MessageSounds::default();
        let index = GuidIndex::default();
        let mut raid = |group: &mut GroupState, names: &NameCache, group_type: u8| {
            let rows = vec![member(a, "Aldwyn"), member(b, "Brisca")];
            send_rows(
                group,
                &mut sounds,
                group_type,
                rows,
                a,
                Some(me),
                names,
                &index,
                &net,
            )
            .roster
        };
        let held = RosterStep::Rebuilt { signals: true };
        let pending = RosterStep::Rebuilt { signals: false };
        assert_eq!(raid(&mut group, &names, 1), pending, "no name held");
        names.insert_player(a, "Aldwyn".into(), Some((1, 4, 1)));
        assert_eq!(raid(&mut group, &names, 1), pending, "one member's to come");
        names.insert_player(b, "Brisca".into(), Some((1, 5, 0)));
        assert_eq!(
            raid(&mut group, &names, 1),
            pending,
            "our own row's to come"
        );
        names.insert_player(me, "Me".into(), None);
        assert_eq!(raid(&mut group, &names, 1), held, "every name held");
        assert_eq!(raid(&mut group, &names, 1), held, "and the same list again");
        // A party's list runs the clear, which signals only for the raid it drops.
        let none = NameCache::default();
        assert_eq!(
            raid(&mut group, &none, 0),
            RosterStep::Cleared { dropped: true }
        );
    }

    #[test]
    fn a_join_queues_the_invite_accept_chime_and_a_resync_does_not() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut group = GroupState::default();
        let mut sounds = MessageSounds::default();
        let (names, index) = (NameCache::default(), GuidIndex::default());
        let mut send = |sounds: &mut MessageSounds, members: Vec<GroupMemberEntry>| {
            send_rows(
                &mut group,
                sounds,
                0,
                members,
                7,
                Some(9),
                &names,
                &index,
                &net,
            );
        };
        send(&mut sounds, vec![member(7, "Aldwyn")]);
        assert_eq!(
            sounds.queued_cues(),
            ["igPlayerInviteAccept"],
            "our first party"
        );
        send(&mut sounds, vec![member(7, "Aldwyn")]);
        assert_eq!(sounds.queued_cues().len(), 1, "a resync is silent");
        send(&mut sounds, vec![member(7, "Aldwyn"), member(8, "Brisca")]);
        assert_eq!(sounds.queued_cues().len(), 2, "a member joining our party");
        assert_eq!(
            benilla_ui::messages::by_key("ERR_JOINED_GROUP_S").and_then(|r| r.sound),
            None,
            "the join line's own row carries no sound, so the chime is the only one"
        );
    }

    #[test]
    fn a_roster_new_member_is_seated_at_one_one_and_asked_for_only_when_unseen() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut group = GroupState::default();
        let names = NameCache::default();
        let (near, far) = (0x11u64, 0x22u64);
        let mut index = GuidIndex::default();
        let mut world = bevy::ecs::world::World::new();
        index.0.insert(near, world.spawn_empty().id());
        let roster = vec![member(near, "Aldwyn"), member(far, "Brisca")];
        let mut sounds = MessageSounds::default();
        send_rows(
            &mut group,
            &mut sounds,
            0,
            roster.clone(),
            near,
            None,
            &names,
            &index,
            &net,
        );
        assert_eq!(asked(&rx), vec![far], "only the member we do not hold");
        for guid in [near, far] {
            let rec = group.stats.get(&guid).expect("every member owns a record");
            assert_eq!(
                (rec.cur_hp, rec.max_hp, rec.cur_power, rec.max_power),
                (Some(1), Some(1), Some(1), Some(1)),
                "a full bar, not an empty one, until the stats land"
            );
        }
        group.apply_stats(
            far,
            true,
            PartyMemberStatsInfo {
                cur_hp: Some(900),
                max_hp: Some(1100),
                ..PartyMemberStatsInfo::default()
            },
        );
        send_rows(
            &mut group,
            &mut sounds,
            0,
            roster,
            near,
            None,
            &names,
            &index,
            &net,
        );
        assert!(
            asked(&rx).is_empty(),
            "a resync of a known roster asks nothing"
        );
        assert_eq!(
            group.stats.get(&far).map(|r| (r.cur_hp, r.max_hp)),
            Some((Some(900), Some(1100))),
            "and the record it already had survives the resync"
        );
    }

    /// A re-sent list that moves only a member's status rewrites the online bit of the record the
    /// member already owns, asks nothing, and leaves the rest of the record.
    #[test]
    fn a_resent_list_moves_a_known_members_online_bit_and_keeps_its_record() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut group = GroupState::default();
        let (names, index) = (NameCache::default(), GuidIndex::default());
        let far = 0x22u64;
        let mut sounds = MessageSounds::default();
        let mut send = |group: &mut GroupState, status: u8| {
            let row = GroupMemberEntry {
                status,
                ..member(far, "Brisca")
            };
            send_rows(
                group,
                &mut sounds,
                0,
                vec![row],
                far,
                None,
                &names,
                &index,
                &net,
            );
        };
        send(&mut group, member_status::ONLINE);
        group.apply_stats(
            far,
            false,
            PartyMemberStatsInfo {
                cur_hp: Some(900),
                pet_guid: Some(0xF140_0000_0000_0077),
                ..PartyMemberStatsInfo::default()
            },
        );
        assert!(group.stats[&far].is_online(), "seated from the row");
        let _ = asked(&rx);
        send(&mut group, member_status::OFFLINE);
        let rec = &group.stats[&far];
        assert!(!rec.is_online(), "the row's byte moved the record's bit");
        assert_eq!(
            (rec.cur_hp, rec.pet_guid),
            (Some(900), Some(0xF140_0000_0000_0077)),
            "and nothing else"
        );
        assert!(asked(&rx).is_empty(), "no stats request for a known member");
        send(&mut group, member_status::ONLINE);
        assert!(group.stats[&far].is_online());
    }

    // ── The list's handler ───────────────────────────────────────────────────────────────

    const ME: u64 = 0x10;

    /// [`handler_world`] with the list handler's own inputs and the frame's unique signals.
    fn list_world() -> (World, crossbeam_channel::Receiver<ClientCommand>) {
        let mut world = handler_world();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<MessageSounds>();
        world.init_resource::<QuestStatuses>();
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

    /// One handler run, then its steps: what it queued in order (a line or step `<world>`), what
    /// the queue holds once its `World` steps ran (each replaced by what it queued), the frame's
    /// unique signals it queued, and the lines it showed.
    struct Handled {
        queued: Vec<&'static str>,
        fired: Vec<&'static str>,
        unique: Vec<&'static str>,
        lines: Vec<UiError>,
    }

    fn handle(
        world: &mut World,
        handler: fn(In<SessionEvent>, &mut World),
        ev: SessionEvent,
    ) -> Handled {
        crate::ui_action::take_lines_in_turn();
        handler(In(ev), world);
        let queued = world.resource::<UiEvents>().names();
        UiEvents::run_steps(world);
        let fired = std::mem::take(&mut *world.resource_mut::<UiEvents>()).names();
        let mut signals = world.non_send_resource_mut::<UniqueSignals>();
        let unique = signals.names();
        signals.clear();
        Handled {
            queued,
            fired,
            unique,
            lines: crate::ui_action::take_lines_in_turn(),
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

    /// `0x52bd90`: only the loot setter signals the method, on a forced or moved field; the reset
    /// of a list with no rows (`0x52d8a0`) signals nothing.
    #[test]
    fn only_the_loot_setter_signals_the_loot_method() {
        let (mut world, _rx) = list_world();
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
            world.resource::<GroupState>().loot_master_name_waits,
            [master]
        );
        world
            .resource_mut::<NameCache>()
            .insert_player(master, "Brisca".into(), None);
        crate::ui_action::take_lines_in_turn();
        name_landed(&mut world, master);
        assert!(world
            .resource::<GroupState>()
            .loot_master_name_waits
            .is_empty());
    }

    /// `0x6d8c64` before `0x6d8dad`: a slot new to a held party shows its join line in the member
    /// loop, ahead of `PARTY_LFG_RESTRICTED`; the leave lines follow it (`0x6d8e87`).
    #[test]
    fn a_join_line_shows_before_the_restricted_signal_and_a_leave_line_after() {
        let (mut world, _rx) = list_world();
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
        assert_eq!(&h.queued[..2], ["<world>", "PARTY_LFG_RESTRICTED"]);
        let h = handle(
            &mut world,
            run_list,
            lfg(vec![member(0x22, "Aldwyn")], true),
        );
        assert_eq!(h.lines[0], UiError::s("ERR_LEFT_GROUP_S", "Brisca"));
        assert_eq!(&h.queued[..2], ["PARTY_LFG_RESTRICTED", "<world>"]);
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
        let (mut world, _rx) = list_world();
        let me = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(ME, me);
        let party = |t| group_list(t, vec![member(0x22, "Aldwyn")], 0x22, loot(3, 0, 2));
        let mut epochs = Vec::new();
        for ev in [party(0), party(0), party(1), party(1), party(0)] {
            handle(&mut world, run_list, ev);
            epochs.push(world.resource::<QuestStatuses>().reask_epoch());
        }
        assert_eq!(epochs, [0, 0, 1, 1, 2]);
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
            world.resource::<GroupState>().ready_check_name_waits,
            [initiator, initiator]
        );
        world
            .resource_mut::<NameCache>()
            .insert_player(initiator, "Aldwyn".into(), None);
        name_landed(&mut world, initiator);
        assert!(world
            .resource::<GroupState>()
            .ready_check_name_waits
            .is_empty());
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
        group.slots_emptied = true;
        assert!(
            !member_enabled(&group, 0x22),
            "the clear-all emptied the slots"
        );
    }
}
