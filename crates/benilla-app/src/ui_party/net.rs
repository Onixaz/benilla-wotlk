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
/// inviter's name (`0x6df2a7` -> `0x512540`) ahead of its line.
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
/// (`0x6cbd2a` -> `0x512560`).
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

/// `RemoveAll(1)`'s tail: the LFG bit cleared without a signal (`0x52d85e`), the lines for a
/// difficulty the emptied party changed (`0x52d87b`), then `PARTY_MEMBERS_CHANGED` and
/// `PLAYER_ROLES_ASSIGNED` queued with the frame's unique signals (`0x52d887`, `0x52d891`).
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
        // The line only while a party slot is held (`0x6cbe40`).
        if group.in_party() {
            ui.line(UiError::key("ERR_GROUP_DISBANDED"));
        }
        ui.world(|world| {
            let _ = world.run_system_cached(destroyed_clear_all);
        });
    }
}

/// `SMSG_GROUP_DESTROYED`'s clear-all and its tail (`0x6cbe55`-`0x6cbe6a`).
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
/// the unique signals (`PARTY_CONVERTED_TO_RAID` `0x6d8d5c`, `PARTY_LEADER_CHANGED` `0x52bce4`,
/// `PARTY_MEMBERS_CHANGED` `0x6d8dbc`, `PARTY_LOOT_METHOD_CHANGED` `0x52be73`) queued for the frame,
/// `PARTY_LFG_RESTRICTED` (`0x52c0f8`), the party lines, the loot lines (`0x52bd90`), the roster's
/// lines and signals (`0x574f10`, `0x572f90`), the difficulty lines (`0x6d91c9`),
/// `PLAYER_ROLES_ASSIGNED` (`0x6d91e7`), then the bar's refresh (`0x6d91ef`) and the ready check's
/// (`0x6d920f`) as later steps.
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
    // The handler's before-state (`0x6d89a5`-`0x6d8a3c`).
    let difficulty_before = removal_start(&group);
    let old_leader = group.party_leader();
    let old_roles = group.own_roles;
    let old_slots = if group.slots_emptied {
        0
    } else {
        group.party_slots().count() as u32
    };
    let held = old_slots != 0 || group.in_raid();
    let old_loot = group.loot;
    let was_converted = group.real_party_members != 0 && group.real_raid_members == 0;
    let raid = group_type == GROUPTYPE_RAID;
    group.own_roles = own_roles;
    group.apply_list_tail(difficulties, lfg_restricted);
    let rows = members.len();
    let shown = list(
        &mut group,
        &mut sounds,
        &mut quest,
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
    let loot_lines = loot_lines(old_loot, group.loot, !held, &names);
    let slots_now = group.party_slots().count() as u32;
    let difficulty_lines =
        group.difficulty_lines(difficulty_before.0, difficulty_before.1, map.kind());
    // A party list onto no held group asks for the board (`0x6d9091`-`0x6d90d6`).
    let ask_marks = !raid && rows != 0 && !held;

    if converted {
        unique(&mut signals, "PARTY_CONVERTED_TO_RAID");
    }
    if group.party_leader() != old_leader {
        unique(&mut signals, "PARTY_LEADER_CHANGED");
    }
    unique(&mut signals, "PARTY_MEMBERS_CHANGED");
    if !loot_lines.is_empty() || old_loot != group.loot {
        unique(&mut signals, "PARTY_LOOT_METHOD_CHANGED");
    }
    // The clear-all zeroed the bit, so a list that sets it signals (`0x52c0d0`).
    if lfg_restricted {
        ui.fire("PARTY_LFG_RESTRICTED", Vec::new());
    }
    push_group_lines(&mut *ui, shown.lines);
    push_group_lines(&mut *ui, loot_lines);
    push_group_lines(&mut *ui, shown.raid_lines);
    match shown.roster {
        RosterStep::Rebuilt { signals } => {
            if signals {
                ui.fire("RAID_ROSTER_UPDATE", Vec::new());
            }
            ui.fire("PLAYER_ROLES_ASSIGNED", Vec::new());
        }
        RosterStep::Cleared { dropped } => {
            if dropped {
                ui.fire("RAID_ROSTER_UPDATE", Vec::new());
            }
            // The board clears after the roster's signal (`0x572fd5`), then its own fires.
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
        ui.world(|world| {
            if let Some(commands) = world.get_resource::<NetCommands>() {
                let _ = commands.0.send(ClientCommand::RequestRaidTargets);
            }
        });
    }
    push_group_lines(&mut *ui, difficulty_lines);
    if old_roles != own_roles {
        ui.fire("PLAYER_ROLES_ASSIGNED", Vec::new());
    }
    // The list ends in the bar's refresh (`0x6d91ef`), then the ready check's (`0x6d920f`).
    ui.world(crate::ui_action::usable_cache::step(
        crate::ui_action::usable_cache::Pass::Bar,
    ));
    let lost = old_slots.saturating_sub(slots_now);
    let leader_kept = old_leader == leader;
    ui.write(move |s| {
        // The rebuild runs its own leg first (`0x574f10` -> `0x574880`).
        if raid {
            s.ready_check_roster_update(0, true);
        }
        s.ready_check_roster_update(lost, leader_kept);
    });
}

/// The loot setter's lines (`0x52bd90`): a changed method's line, the new master looter's while it
/// is master loot with the name cached, and the threshold's; a list onto no held group forces all.
fn loot_lines(
    old: Option<GroupLootInfo>,
    new: Option<GroupLootInfo>,
    force: bool,
    names: &NameCache,
) -> Vec<UiError> {
    let Some(new) = new else {
        // The reset (`0x52d8a0`) shows nothing.
        return Vec::new();
    };
    let mut lines = Vec::new();
    if force || old.map(|o| o.method) != Some(new.method) {
        let key = match new.method {
            0 => Some("ERR_SET_LOOT_FREEFORALL"),
            1 => Some("ERR_SET_LOOT_ROUNDROBIN"),
            2 => Some("ERR_SET_LOOT_MASTER"),
            3 => Some("ERR_SET_LOOT_GROUP"),
            4 => Some("ERR_SET_LOOT_NBG"),
            _ => None,
        };
        lines.extend(key.map(UiError::key));
    }
    if force || old.map(|o| o.master) != Some(new.master) {
        if new.master != 0 && new.method == 2 {
            if let Some(name) = names.peek(new.master) {
                lines.push(UiError::s("ERR_NEW_LOOT_MASTER_S", name));
            }
        }
    }
    if force || old.map(|o| o.threshold) != Some(new.threshold) {
        lines.push(UiError::args(
            "ERR_SET_LOOT_THRESHOLD_S",
            vec![crate::ui_action::FillArg::Global(format!(
                "ITEM_QUALITY{}_DESC",
                new.threshold
            ))],
        ));
    }
    lines
}

/// `SMSG_REAL_GROUP_UPDATE` (`0x6cc300`): the real counts, then `PARTY_MEMBERS_CHANGED` queued
/// with the frame's unique signals (`0x6cc387`).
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
/// start (`0x574d50`), whose `READY_CHECK` waits on the initiator's name (`0x5747d0`), the confirm
/// (`0x5744f0`), whose `READY_CHECK_CONFIRM` names the tokens naming the member (`0x60bb70`), and
/// the finish (`0x572560`).
fn on_ready_check(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut ui: ResMut<UiEvents>,
    names: Res<NameCache>,
    commands: Res<NetCommands>,
) {
    // The name asked with its callback (`0x574e3d`); a cached one fires at once.
    let name = match &ev {
        SessionEvent::ReadyCheckStarted { initiator } => {
            let name = names.resolve(*initiator, &commands).map(str::to_string);
            group.ready_check_name_wait = name.is_none().then_some(*initiator);
            name
        }
        SessionEvent::ReadyCheckFinished => {
            group.ready_check_name_wait = None;
            None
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

/// `SMSG_RAID_INSTANCE_INFO` (`0x501030`): the list, then `UPDATE_INSTANCE_INFO` (`0x50109a`).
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

/// `SMSG_GROUP_LIST`'s writes: apply the roster, seat new members' records and re-ask the
/// questgiver sweep (shared-quest availability follows the roster). Every member is name-queried
/// once: the answer's race, class and gender are the only source of them for a member we never see
/// streamed. A raid's rebuild counts the rows whose name is still to come, ours among them once
/// others are listed, and signals `RAID_ROSTER_UPDATE` only with none.
fn list(
    group: &mut GroupState,
    sounds: &mut MessageSounds,
    quest: &mut QuestStatuses,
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
    quest.bump_reask();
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
/// the roster or without an object, since the hook is a virtual on the object.
pub(crate) fn member_deactivated(
    guid: u64,
    group: &mut GroupState,
    held: Option<(&ObjectStore, Option<&UnitAuras>)>,
    net_commands: &NetCommands,
) {
    let Some((store, auras)) = held else {
        return;
    };
    if !group.members.iter().any(|m| m.guid == guid) {
        return;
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
}

/// [`member_deactivated`] for every streamed roster member: a cross-map transfer's teardown, where
/// the reference destroys each object and runs the hook on each.
pub(crate) fn roster_deactivated(
    group: &mut GroupState,
    index: &GuidIndex,
    stores: &Query<&mut ObjectStore>,
    auras: &Query<&UnitAuras>,
    net_commands: &NetCommands,
) {
    let streamed: Vec<u64> = group
        .members
        .iter()
        .map(|m| m.guid)
        .filter(|g| index.0.contains_key(g))
        .collect();
    for guid in streamed {
        member_deactivated(
            guid,
            group,
            held_member(index, stores, auras, guid),
            net_commands,
        );
    }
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
/// `0x5747d0`), each in the answer's turn.
pub(crate) fn name_landed(world: &mut World, guid: u64) {
    let Some(mut group) = world.get_resource_mut::<GroupState>() else {
        return;
    };
    let party = group.party_name_waits.contains(&guid);
    group.party_name_waits.retain(|&g| g != guid);
    // Each registration counts the pending queries down; the last fires (`0x572d63`-`0x572d7a`).
    let raid_before = group.raid_name_waits.len();
    group.raid_name_waits.retain(|&g| g != guid);
    let raid = raid_before != group.raid_name_waits.len() && group.raid_name_waits.is_empty();
    let initiator = group.ready_check_name_wait == Some(guid);
    if initiator {
        group.ready_check_name_wait = None;
    }
    if party || raid {
        crate::ui_script::live::queue_unit_signal(world, 0, "PARTY_MEMBERS_CHANGED");
    }
    if raid {
        crate::ui_script::safe_world::raise(world, "RAID_ROSTER_UPDATE", Vec::new());
    }
    if initiator {
        let name = world
            .get_resource::<NameCache>()
            .and_then(|n| n.peek(guid))
            .unwrap_or_default()
            .to_string();
        crate::ui_script::safe_world::lend(world, |s| s.ready_check_initiated(&name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::ClientCommand;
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
        member_deactivated(guid, &mut group, Some((&store, None)), &net);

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
        member_deactivated(guid, &mut group, Some((&store, Some(&auras))), &net);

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
        member_deactivated(guid, &mut group, Some((&bare, None)), &net);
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
        member_deactivated(0xdead, &mut group, Some((&store, None)), &net);
        assert!(asked(&rx).is_empty());
        assert!(!group.stats.contains_key(&0xdead));

        // The object gate alone: a roster member we hold no object for asks nothing.
        member_deactivated(0x1234, &mut group, None, &net);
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
}
