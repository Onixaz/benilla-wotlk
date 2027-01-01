//! The dungeon finder: 12340's engine (`0x552850`-`0x55d440`) held app-side, as 12340 keeps it
//! engine-side, so a `/reload` keeps it. Each `SMSG_LFG_*` runs its transition at its handler's
//! step and plays its events, lines and sounds in 12340's order; the group list, the leaves and
//! the world entry run their steps where 12340 runs them; the verbs read and write the engine
//! through the lent view ([`LfgLive`]), and send inside their call. The facts the engine reads
//! (the class, the group, the map and difficulties, the expansion, the names, reward icons and area
//! names) are read live at each borrow.

use std::collections::HashMap;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_protocol::messages::{
    LfgCompletionReward, LfgMemberLocks, LfgPacket, LfgRewardItem, LfgUpdate,
};
use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::{
    EncounterView, LfgBootView, LfgCatalogView, LfgCompletionRewardView, LfgDungeonRewardView,
    LfgDungeonView, LfgExpansionView, LfgGroupView, LfgLine, LfgMemberLocksView, LfgModel, LfgName,
    LfgPartyView, LfgProposalMemberView, LfgProposalView, LfgQueueStatusView, LfgRequest,
    LfgRewardItemView, LfgRoleCheckMemberView, LfgRoleCheckView, LfgStep, LfgSteps, LfgUpdateView,
    LfrGroupView, LfrListView, LfrPlayerView, LfrStatsView, MapDifficultyView, ScriptValue,
    UiScript,
};

use crate::host::chr_classes::ChrClassTable;
use crate::net::NetHandlerApp;
use crate::units::entities::ItemDisplays;
use crate::units::names::NameCache;
use crate::windows::party::GroupState;
use benilla_session::char_select::ClientState;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore, SelfGuid, SelfPlayer};
use benilla_ui::frames::action::errors::{FillArg, UiError};

/// The dungeon finder's engine.
#[derive(Resource, Default)]
pub(crate) struct LfgEngine(pub(crate) LfgModel);

/// `[0xbd0894]`, `SMSG_INSTANCE_DIFFICULTY`'s instance difficulty, which `GetInstanceInfo`,
/// `GetInstanceDifficulty` and `IsInLFGDungeon` read.
#[derive(Resource, Default)]
pub(crate) struct InstanceDifficulty(pub(crate) u32);

pub(crate) struct UiLfgPlugin;

impl Plugin for UiLfgPlugin {
    fn build(&self, app: &mut App) {
        use SessionEventKind as K;
        app.init_resource::<LfgEngine>()
            .init_resource::<InstanceDifficulty>()
            .add_systems(Startup, load_lfg_catalog.after(AssetSet::Open))
            .add_systems(OnExit(ClientState::InWorld), shutdown_game)
            .net_handler(K::Lfg, on_lfg)
            .net_handler(K::InstanceDifficulty, on_instance_difficulty);
    }
}

fn load_lfg_catalog(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = read_catalog(&mut assets.chain.lock_recover());
    match loaded {
        Ok(cat) => {
            info!(
                "ui_lfg: {} dungeon(s), {} group(s), {} difficulty row(s), {} encounter(s)",
                cat.dungeons.len(),
                cat.groups.len(),
                cat.map_difficulties.len(),
                cat.encounters.len()
            );
            let catalog = benilla_ui::script::LfgTables::new(cat);
            commands.insert_resource(LfgEngine(LfgModel::with_catalog(catalog)));
        }
        Err(e) => {
            warn!("ui_lfg: the dungeon finder tables failed to load, the window stays empty: {e:#}")
        }
    }
}

/// The client's game initialization (`0x52b85a` -> `0x55d440`), at each world entry ahead of the
/// UI init and never on a `/reload`: every list and state reset, the choice lists rebuilt for the
/// account's expansion, which the authentication carried.
pub(crate) fn initialize_game(world: &mut World) {
    let expansion = world
        .get_resource::<benilla_session::net::AccountExpansion>()
        .map_or(0, |e| e.0);
    if let Some(mut engine) = world.get_resource_mut::<LfgEngine>() {
        engine.0.initialize_game(expansion);
    }
    // `[0xbd0894]`, zeroed by the game init (`0x52b906`).
    if let Some(mut difficulty) = world.get_resource_mut::<InstanceDifficulty>() {
        difficulty.0 = 0;
    }
}

/// The game's shutdown at logout (`0x406510` -> `0x55af20`), with no event.
fn shutdown_game(mut engine: ResMut<LfgEngine>) {
    engine.0.shutdown_game();
}

/// The load's LFG slot check (`0x403c08` -> `0x52cc30`): with no party member and a held slot whose dungeon is on another map than the UI's (`0x52ccae`), the slot zeroes and `LFG_UPDATE` fires (`0x52ccbd`, `0x52ccc7`).
pub(crate) fn check_clear_lfg_slot(world: &mut World) {
    let Some(group) = world.get_resource::<GroupState>() else {
        return;
    };
    if group.lfg_slot == 0 || group.party_slots().any(|m| m.guid != 0) {
        return;
    }
    // No `LFGDungeons.dbc` row keeps the slot (`0x52cca9`).
    let Some(dungeon_map) = world
        .get_resource::<LfgEngine>()
        .and_then(|e| e.0.catalog.dungeon_map((group.lfg_slot & 0xff_ffff) as i32))
    else {
        return;
    };
    let here = world
        .get_resource::<crate::windows::instance::InstanceState>()
        .and_then(crate::windows::instance::InstanceState::ui_map);
    if here.map(|m| m as i32) == Some(dungeon_map) {
        return;
    }
    world.resource_mut::<GroupState>().lfg_slot = 0;
    crate::ui_host::script::safe_world::raise(world, "LFG_UPDATE", Vec::new());
}

/// The live facts the engine reads at each borrow.
#[derive(SystemParam)]
pub(crate) struct LfgSources<'w, 's> {
    group: Option<Res<'w, GroupState>>,
    /// The game UI's map (`[0xbd088c]`, `0x555696`).
    instance: Option<Res<'w, crate::windows::instance::InstanceState>>,
    difficulty: Option<Res<'w, InstanceDifficulty>>,
    expansion: Option<Res<'w, benilla_session::net::AccountExpansion>>,
    me: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    names: Option<Res<'w, NameCache>>,
    classes: Option<Res<'w, ChrClassTable>>,
    displays: Option<Res<'w, ItemDisplays>>,
    areas: Option<Res<'w, crate::game_world::area::AreaTableRes>>,
}

impl LfgSources<'_, '_> {
    /// Write the facts into `engine`: the class off our descriptor, the group's slot, status byte
    /// and counts, the map and the two difficulties, the account expansion, and the names, reward
    /// icons and area names the engine's rows name.
    pub(crate) fn refresh(&self, engine: &mut LfgModel) {
        if let Some(class) = self.me.single().ok().and_then(|s| s.0.unit_class()) {
            engine.class_id = u32::from(class);
        }
        if let Some(group) = self.group.as_deref() {
            engine.party = party_view(group);
        }
        let map = self
            .instance
            .as_deref()
            .and_then(crate::windows::instance::InstanceState::ui_map)
            .map_or(-1, |m| m as i32);
        let difficulty = self.difficulty.as_deref().map_or(0, |d| d.0);
        let dynamic = self
            .group
            .as_deref()
            .map_or(0, |g| u32::from(g.difficulties.dynamic));
        engine.world = (map, difficulty, dynamic);
        if let Some(expansion) = self.expansion.as_deref() {
            engine.account_expansion = i32::from(expansion.0);
        }
        if let Some(names) = self.names.as_deref() {
            let table = self.classes.as_deref().map(|c| &c.0);
            engine.names = engine
                .wanted_names()
                .into_iter()
                .filter_map(|guid| Some((guid, lfg_name(names, table, guid)?)))
                .collect();
        }
        if let Some(displays) = self.displays.as_deref() {
            engine.display_icons = engine
                .wanted_displays()
                .into_iter()
                .map(|d| (d, displays.icon(d)))
                .collect();
        }
        if let Some(areas) = self.areas.as_deref() {
            let wanted: Vec<u32> = engine.search.areas().collect();
            for area in wanted {
                if let Some(name) = areas.0.name(area) {
                    engine
                        .search
                        .area_names
                        .entry(area)
                        .or_insert_with(|| name.to_string());
                }
            }
        }
    }
}

/// The group facts the engine reads, off the group state: the party slot, the raid count, the
/// party and real counts (`[0xbd1998]`), and the list's slot and status byte.
fn party_view(group: &GroupState) -> LfgPartyView {
    let raid = group.in_raid();
    LfgPartyView {
        in_party: group.in_party(),
        raid_members: if raid {
            group.members.len() as u32 + 1
        } else {
            0
        },
        party_members: group.party_slots().count() as u32,
        real_members: group.real_party_members,
        lfg_slot: group.lfg_slot,
        lfg_flags: group.lfg_flags,
    }
}

/// A player's name, class name and class file off the name record, peeked with no ask.
fn lfg_name(
    names: &NameCache,
    classes: Option<&benilla_formats::ChrClasses>,
    guid: u64,
) -> Option<LfgName> {
    let name = names.peek(guid)?.to_string();
    let class = names
        .player_traits(guid)
        .map(|(_, class, _)| u32::from(class));
    let class_name = class
        .and_then(|c| classes?.name(c))
        .unwrap_or_default()
        .to_string();
    let class_file = class
        .and_then(|c| classes?.file(c))
        .unwrap_or_default()
        .to_string();
    Some(LfgName {
        name,
        class_name,
        realm: String::new(),
        class_file,
    })
}

/// What the verbs read and write: the engine, its facts refreshed at the borrow.
#[derive(SystemParam)]
pub(crate) struct LfgLive<'w, 's> {
    engine: Option<ResMut<'w, LfgEngine>>,
    sources: LfgSources<'w, 's>,
}

impl LfgLive<'_, '_> {
    /// The engine with its facts read now.
    pub(crate) fn engine(&mut self) -> Option<&mut LfgModel> {
        let engine = &mut self.engine.as_deref_mut()?.0;
        self.sources.refresh(engine);
        Some(engine)
    }

    /// The engine as held, for a borrow to put it back.
    pub(crate) fn slot(&mut self) -> Option<&mut LfgModel> {
        Some(&mut self.engine.as_deref_mut()?.0)
    }
}

/// Run `f` on the engine with its facts refreshed; `None` with no engine.
fn with_engine<R>(world: &mut World, f: impl FnOnce(&mut LfgModel) -> R) -> Option<R> {
    let mut engine = world.remove_resource::<LfgEngine>()?;
    let out = world
        .run_system_cached_with(
            |In(mut engine): In<LfgModel>, sources: LfgSources| {
                sources.refresh(&mut engine);
                engine
            },
            std::mem::take(&mut engine.0),
        )
        .map(|refreshed| {
            engine.0 = refreshed;
            f(&mut engine.0)
        })
        .ok();
    world.insert_resource(engine);
    out
}

/// Play a transition's steps in order at the caller's step: each event raised with the `World`
/// lent, each line and sound at the display (`0x5216f0`) before the next step.
fn play(world: &mut World, steps: LfgSteps) {
    for step in steps {
        match step {
            LfgStep::Event(event, args) => {
                crate::ui_host::script::safe_world::raise(world, event, args);
            }
            LfgStep::Line(line) => {
                show(world, vec![line]);
                // The line's chat add and its event run before the next step (`0x52183c`).
                crate::ui_host::script::live::fire_handler_events(world);
            }
        }
    }
}

/// One dungeon finder send, inside its verb's call.
pub(crate) fn send(world: &mut World, request: LfgRequest) {
    debug!("ui_lfg: send {request:?}");
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::Lfg(request));
    }
}

/// `SMSG_LFG_*`, `SMSG_UPDATE_LFG_LIST`, `SMSG_LFG_UPDATE_SEARCH` and
/// `SMSG_OPEN_LFG_DUNGEON_FINDER` (`0x55bdc0`, `0x55b770`, `0x5528d0`): the transition at the
/// handler's step, the group test read at the packet.
fn on_lfg(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::Lfg(packet) = ev else {
        return;
    };
    debug!("ui_lfg: {}", packet.name());
    let me = world
        .get_resource::<SelfGuid>()
        .and_then(|s| s.0)
        .unwrap_or(0);
    let now = world
        .get_non_send_resource::<UiScript>()
        .map_or(0.0, |s| s.now());
    // The list's players asked for their names, each answer the list's callback (`0x5528a0`).
    if let LfgPacket::UpdateList(list) = &packet {
        let missed: Vec<u64> = world
            .get_resource::<NameCache>()
            .zip(world.get_resource::<NetCommands>())
            .map(|(names, net)| {
                list.players
                    .iter()
                    .map(|p| p.guid)
                    .filter(|&guid| names.resolve(guid, net).is_none())
                    .collect()
            })
            .unwrap_or_default();
        if let Some(mut waits) = world.get_resource_mut::<crate::units::names::NameWaits>() {
            for guid in missed {
                // The list's callback joins the record's list once; it counts every seat the list waits on for the guid.
                waits.wait_once(
                    crate::units::names::NameKey::Player(guid),
                    crate::units::names::NameWait::Lfg,
                );
            }
        }
    }
    let name_of = |world: &World, guid: u64| {
        world
            .get_resource::<NameCache>()
            .and_then(|n| n.peek(guid).map(str::to_string))
    };
    let names: HashMap<u64, Option<String>> = match &packet {
        LfgPacket::RoleCheck(rc) => rc
            .members
            .iter()
            .map(|m| (m.guid, name_of(world, m.guid)))
            .collect(),
        LfgPacket::RoleChosen { guid, .. } => [(*guid, name_of(world, *guid))].into(),
        LfgPacket::Boot(b) => [(b.target, name_of(world, b.target))].into(),
        _ => HashMap::new(),
    };
    let steps = with_engine(world, |engine| {
        let grouped = engine.party.grouped();
        transition(engine, packet, grouped, me, now, &names)
    });
    if let Some(steps) = steps {
        play(world, steps);
    }
}

/// `SMSG_INSTANCE_DIFFICULTY` (`0x526bac`): the dynamic difficulty (`0x526bcd`), then the
/// instance difficulty (`0x526bd2`); no event.
fn on_instance_difficulty(
    In(ev): In<SessionEvent>,
    mut group: ResMut<GroupState>,
    mut cell: ResMut<InstanceDifficulty>,
) {
    if let SessionEvent::InstanceDifficulty {
        difficulty,
        dynamic,
    } = ev
    {
        debug!("ui_lfg: instance difficulty {difficulty}, dynamic {dynamic}");
        group.difficulties.dynamic = dynamic as u8;
        cell.0 = difficulty;
    }
}

/// `SMSG_GROUP_LIST`'s join edge (`0x6d91bc` -> `0x559310`), as its step: the server infos
/// reset, `CMSG_DF_GET_JOIN_STATUS` sent, then `LFG_UPDATE(true)` (`0x559335`).
pub(crate) fn joining_party(world: &mut World) {
    if with_engine(world, |e| e.joining_party()).is_none() {
        return;
    }
    send(world, LfgRequest::GetStatus);
    crate::ui_host::script::safe_world::raise(world, "LFG_UPDATE", vec![ScriptValue::Bool(true)]);
}

/// The party info clear (`0x55b120`) as its step in a leave: the party locks dropped, a running
/// role check hidden and a held proposal failed.
pub(crate) fn clear_party_info(world: &mut World) {
    if let Some(steps) = with_engine(world, |e| e.clear_party_info()) {
        play(world, steps);
    }
}

/// The world entry's dungeon finder part (`0x528267` -> `0x557240`), after the battlefield's: the
/// proposal latch zeroed, then the join status and the lock info asked.
pub(crate) fn enter_world(world: &mut World) {
    if let Some(mut engine) = world.get_resource_mut::<LfgEngine>() {
        engine.0.last_proposal_id = 0;
    }
    send(world, LfgRequest::GetStatus);
    send(world, LfgRequest::PlayerLockInfo);
}

/// A player's name answer, named or denied: each callback the raid browser's list registered for
/// them counts its wait down, firing `UPDATE_LFG_LIST` at zero (`0x5528a0`). The name itself is read
/// at the verbs' next borrow.
pub(crate) fn name_landed(world: &mut World, guid: u64) {
    let fires = world
        .get_resource_mut::<LfgEngine>()
        .map_or(0, |mut e| e.0.search.name_answered(guid));
    for _ in 0..fires {
        crate::ui_host::script::safe_world::raise(world, "UPDATE_LFG_LIST", Vec::new());
    }
}

/// One server message's transition; its steps come back in 12340's order.
fn transition(
    engine: &mut LfgModel,
    packet: LfgPacket,
    grouped: bool,
    me: u64,
    now: f64,
    names: &HashMap<u64, Option<String>>,
) -> LfgSteps {
    let name_of = |guid: u64| names.get(&guid).cloned().flatten();
    let lines = |lines: Vec<LfgLine>| lines.into_iter().map(LfgStep::Line).collect();
    let update_list = || vec![LfgStep::Event("UPDATE_LFG_LIST", Vec::new())];
    match packet {
        LfgPacket::UpdatePlayer(u) => engine.update_player(update(u), grouped),
        LfgPacket::UpdateParty(u) => engine.update_party(update(u), grouped),
        LfgPacket::UpdateSearch { joined } => {
            if engine.search.update_search(joined) {
                update_list()
            } else {
                Vec::new()
            }
        }
        LfgPacket::UpdateList(list) => {
            let names = std::mem::take(&mut engine.names);
            let fire = engine.search.apply(lfr_list(*list), &names);
            engine.names = names;
            if fire {
                update_list()
            } else {
                Vec::new()
            }
        }
        LfgPacket::QueueStatus(s) => engine.queue_status(
            LfgQueueStatusView {
                dungeon: s.dungeon,
                my_wait: s.my_wait,
                average_wait: s.average_wait,
                tank_wait: s.tank_wait,
                healer_wait: s.healer_wait,
                damage_wait: s.damage_wait,
                tanks_needed: s.tanks_needed,
                healers_needed: s.healers_needed,
                damage_needed: s.damage_needed,
                queued_secs: s.queued_secs,
            },
            now,
        ),
        LfgPacket::Disabled => engine.disabled(),
        LfgPacket::Proposal(p) => engine.proposal_update(LfgProposalView {
            slot: p.slot,
            state: p.state,
            id: p.id,
            completed_mask: p.completed_mask,
            silent: p.silent,
            members: p
                .members
                .iter()
                .map(|m| LfgProposalMemberView {
                    roles: m.roles,
                    is_local: m.is_local,
                    in_dungeon: m.in_dungeon,
                    same_group: m.same_group,
                    answered: m.answered,
                    accepted: m.accepted,
                })
                .collect(),
        }),
        LfgPacket::RoleCheck(rc) => engine.role_check_update(
            LfgRoleCheckView {
                state: rc.state,
                beginning: rc.beginning,
                slots: rc.slots,
                members: rc
                    .members
                    .iter()
                    .map(|m| LfgRoleCheckMemberView {
                        guid: m.guid,
                        confirmed: m.confirmed,
                        roles: m.roles,
                        level: m.level,
                    })
                    .collect(),
            },
            me,
            &name_of,
        ),
        LfgPacket::RoleChosen {
            guid,
            accepted,
            roles,
        } => LfgModel::role_chosen(name_of(guid), accepted, roles),
        LfgPacket::JoinResult {
            result,
            reason,
            party_locks,
        } => {
            debug!("ui_lfg: join result {result}, reason {reason}");
            engine.join_result(result, reason, party_locks.map(locks))
        }
        LfgPacket::Boot(b) => {
            let target = name_of(b.target);
            engine.boot_update(
                LfgBootView {
                    in_progress: b.in_progress,
                    did_vote: b.did_vote,
                    my_vote: b.my_vote,
                    target: b.target,
                    total_votes: b.total_votes,
                    boot_votes: b.boot_votes,
                    time_left: b.time_left,
                    votes_needed: b.votes_needed,
                    reason: b.reason,
                },
                target,
            )
        }
        LfgPacket::PlayerInfo { rewards, locks } => engine.player_info_packet(
            rewards
                .into_iter()
                .map(|r| LfgDungeonRewardView {
                    slot: r.slot,
                    done: r.done,
                    base_money: r.base_money,
                    base_xp: r.base_xp,
                    variable_money: r.variable_money,
                    variable_xp: r.variable_xp,
                    items: items(&r.items),
                })
                .collect(),
            locks,
        ),
        LfgPacket::PartyInfo(members) => engine.party_info_packet(locks(members)),
        LfgPacket::Reward(r) => engine.completion_reward(reward(r)),
        LfgPacket::TeleportDenied(reason) => {
            debug!("ui_lfg: teleport denied, reason {reason}");
            lines(benilla_ui::script::lfg_teleport_denied_lines(reason))
        }
        LfgPacket::OfferContinue(slot) => engine.offer_continue(slot),
        LfgPacket::OpenFromGossip(slot) => benilla_ui::script::open_from_gossip(slot),
    }
}

/// The five tables off the patch chain, as the engine takes them.
pub(crate) fn read_catalog(chain: &mut benilla_formats::Chain) -> anyhow::Result<LfgCatalogView> {
    let lfg = benilla_formats::load_lfg_catalog(chain)?;
    let difficulties = benilla_formats::load_map_difficulties(chain)?;
    let encounters = benilla_formats::load_dungeon_encounters(chain)?;
    Ok(catalog_of(lfg, difficulties, encounters))
}

/// The formats crate's rows as the script engine's.
fn catalog_of(
    lfg: benilla_formats::LfgCatalog,
    difficulties: Vec<benilla_formats::MapDifficulty>,
    encounters: Vec<benilla_formats::DungeonEncounter>,
) -> LfgCatalogView {
    LfgCatalogView {
        dungeons: lfg
            .dungeons
            .into_iter()
            .map(|d| LfgDungeonView {
                id: d.id,
                name: d.name,
                min_level: d.min_level,
                max_level: d.max_level,
                target_level: d.target_level,
                target_level_min: d.target_level_min,
                target_level_max: d.target_level_max,
                map_id: d.map_id,
                difficulty: d.difficulty,
                flags: d.flags,
                type_id: d.type_id,
                faction: d.faction,
                texture: d.texture,
                expansion_level: d.expansion_level,
                order_index: d.order_index,
                group_id: d.group_id,
                description: d.description,
            })
            .collect(),
        groups: lfg
            .groups
            .into_iter()
            .map(|g| LfgGroupView {
                id: g.id,
                name: g.name,
                order_index: g.order_index,
                parent_group_id: g.parent_group_id,
                type_id: g.type_id,
            })
            .collect(),
        expansions: lfg
            .expansions
            .into_iter()
            .map(|e| LfgExpansionView {
                lfg_id: e.lfg_id,
                expansion_level: e.expansion_level,
                hard_level_min: e.hard_level_min,
                hard_level_max: e.hard_level_max,
                target_level_min: e.target_level_min,
                target_level_max: e.target_level_max,
            })
            .collect(),
        map_difficulties: difficulties
            .into_iter()
            .map(|d| MapDifficultyView {
                map_id: d.map_id,
                difficulty: d.difficulty,
                max_players: d.max_players,
                difficulty_string: d.difficulty_string,
            })
            .collect(),
        encounters: encounters
            .into_iter()
            .map(|e| EncounterView {
                map_id: e.map_id,
                difficulty: e.difficulty,
                bit: e.bit,
                name: e.name,
                icon: e.icon,
            })
            .collect(),
    }
}

/// `SMSG_UPDATE_LFG_LIST` as the engine takes it.
fn lfr_list(l: benilla_protocol::messages::LfrList) -> LfrListView {
    let stats = |s: benilla_protocol::messages::LfrStats| LfrStatsView {
        level: s.level,
        class: s.class,
        race: s.race,
        talents: s.talents,
        armor: s.armor,
        spell_damage: s.spell_damage,
        spell_heal: s.spell_heal,
        crit_melee: s.crit_melee,
        crit_ranged: s.crit_ranged,
        crit_spell: s.crit_spell,
        mp5: s.mp5,
        mp5_combat: s.mp5_combat,
        attack_power: s.attack_power,
        agility: s.agility,
        max_health: s.max_health,
        max_mana: s.max_mana,
        unknown: s.unknown,
        avg_item_level: s.avg_item_level,
        defense: s.defense,
        dodge: s.dodge,
        block: s.block,
        parry: s.parry,
        haste: s.haste,
        expertise: s.expertise,
    };
    LfrListView {
        lfg_type: l.lfg_type,
        dungeon: l.dungeon,
        removed: l.removed,
        total_groups: l.total_groups,
        groups: l
            .groups
            .into_iter()
            .map(|g| LfrGroupView {
                guid: g.guid,
                comment: g.comment,
                roles: g.roles,
                encounter_mask: g.instance.map(|(_, mask)| mask),
            })
            .collect(),
        total_players: l.total_players,
        players: l
            .players
            .into_iter()
            .map(|p| LfrPlayerView {
                guid: p.guid,
                stats: p.stats.map(stats),
                comment: p.comment,
                leader: p.leader,
                party: p.party,
                roles: p.roles,
                area: p.area,
                status: p.status,
                encounter_mask: p.instance.map(|(_, mask)| mask),
            })
            .collect(),
    }
}

fn update(u: LfgUpdate) -> LfgUpdateView {
    LfgUpdateView {
        update_type: u.update_type,
        joined: u.joined,
        lfg_joined: u.lfg_joined,
        queued: u.queued,
        no_partial_clear: u.no_partial_clear,
        achievements: u.achievements,
        needs: u.needs,
        slots: u.slots,
        comment: u.comment,
    }
}

fn items(items: &[LfgRewardItem]) -> Vec<LfgRewardItemView> {
    items
        .iter()
        .map(|i| LfgRewardItemView {
            item: i.item,
            display: i.display,
            count: i.count,
        })
        .collect()
}

fn locks(members: Vec<LfgMemberLocks>) -> Vec<LfgMemberLocksView> {
    members
        .into_iter()
        .map(|m| LfgMemberLocksView {
            guid: m.guid,
            locks: m.locks,
        })
        .collect()
}

fn reward(r: LfgCompletionReward) -> LfgCompletionRewardView {
    LfgCompletionRewardView {
        random_slot: r.random_slot,
        actual_slot: r.actual_slot,
        first: r.first,
        strangers: r.strangers,
        base_money: r.base_money,
        base_xp: r.base_xp,
        variable_money: r.variable_money,
        variable_xp: r.variable_xp,
        items: items(&r.items),
    }
}

/// A reward line's coin text: into the handler's 1024 bytes, ", "-joined (`0x55c017`-`0x55c029`,
/// `0x55c046`-`0x55c058`), each template through the engine's string lookup; the engine gives
/// only an amount above 0 (`0x55c015`, `0x55c044`).
fn reward_coin_text(script: &UiScript, copper: i64) -> String {
    script.coin_text(copper as i32, ", ", 0x400)
}

/// The engine's lines through the error display's queue, its kits through the UI sound path.
fn show(world: &mut World, lines: Vec<LfgLine>) {
    for line in lines {
        let line = match line {
            LfgLine::Key(key) => UiError::key(key),
            LfgLine::Str(key, s) => UiError::s(key, s),
            LfgLine::Int(key, n) => UiError::args(key, vec![FillArg::D(n)]),
            LfgLine::Money(key, copper) => {
                let text = world
                    .get_non_send_resource::<UiScript>()
                    .map(|script| reward_coin_text(script, copper))
                    .unwrap_or_default();
                UiError::s(key, text)
            }
            LfgLine::Sound(kit) => {
                let kit = benilla_ui::script::SoundRequest::KitId(kit as i32);
                crate::sound::ui::play_request(world, kit);
                continue;
            }
        };
        // Each line at the display (`0x5216f0`) in the item's turn, in order with its sounds.
        crate::windows::action::show_line_in_world(world, "ui_lfg", line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// `SMSG_INSTANCE_DIFFICULTY` (`0x526bac`): the dynamic difficulty into the group's cell
    /// (`[0xbd1980]`), the instance difficulty into its own (`[0xbd0894]`).
    #[test]
    fn the_instance_difficulty_writes_both_cells() {
        let mut world = World::new();
        world.init_resource::<GroupState>();
        world.init_resource::<InstanceDifficulty>();
        world
            .run_system_once_with(
                on_instance_difficulty,
                SessionEvent::InstanceDifficulty {
                    difficulty: 3,
                    dynamic: 1,
                },
            )
            .unwrap();
        assert_eq!(world.resource::<GroupState>().difficulties.dynamic, 1);
        assert_eq!(world.resource::<InstanceDifficulty>().0, 3);
    }

    /// The game init zeroes the instance difficulty (`0x52b906`).
    #[test]
    fn the_game_init_zeroes_the_instance_difficulty() {
        let mut world = World::new();
        world.insert_resource(InstanceDifficulty(3));
        initialize_game(&mut world);
        assert_eq!(world.resource::<InstanceDifficulty>().0, 0);
    }

    /// The load's slot check (`0x52cc30`): a held slot whose dungeon is on another map than the UI's zeroes with `LFG_UPDATE` (`0x52ccbd`, `0x52ccc7`); one on the UI's map, or with no row (`0x52cca9`), is kept silently.
    #[test]
    fn the_load_clears_an_lfg_slot_for_another_map() {
        let check = |slot: u32, here: u32| {
            let mut world = World::new();
            let catalog = benilla_ui::script::LfgTables::new(LfgCatalogView {
                dungeons: vec![LfgDungeonView {
                    id: 18,
                    map_id: 36,
                    ..Default::default()
                }],
                ..Default::default()
            });
            world.insert_resource(LfgEngine(LfgModel::with_catalog(catalog)));
            world.init_resource::<GroupState>();
            world.resource_mut::<GroupState>().lfg_slot = slot;
            world.init_resource::<crate::windows::instance::InstanceState>();
            crate::windows::instance::load_map(&mut world, here);
            let script = benilla_ui::script::UiScript::new().unwrap();
            script
                .run("N = 0 local f = CreateFrame('Frame') f:RegisterEvent('LFG_UPDATE') f:SetScript('OnEvent', function() N = N + 1 end)")
                .unwrap();
            world.insert_non_send_resource(script);
            check_clear_lfg_slot(&mut world);
            let fired = world
                .non_send_resource::<benilla_ui::script::UiScript>()
                .eval::<i64>("return N")
                .unwrap();
            (world.resource::<GroupState>().lfg_slot, fired)
        };
        assert_eq!(check(0x0300_0012, 0), (0, 1), "another map");
        assert_eq!(
            check(0x0300_0012, 36),
            (0x0300_0012, 0),
            "the dungeon's own map"
        );
        assert_eq!(check(0x0300_0099, 0), (0x0300_0099, 0), "no row");
    }

    /// `IsInLFGDungeon` compares the group's dungeon with the game UI's map (`0x555696`), not the object manager's; `-1` before the UI's first load.
    #[test]
    fn is_in_lfg_dungeon_reads_the_ui_map() {
        let read = |ui_map: Option<u32>| {
            let mut world = World::new();
            world.init_resource::<LfgEngine>();
            world.init_resource::<crate::windows::instance::InstanceState>();
            if let Some(map) = ui_map {
                crate::windows::instance::load_map(&mut world, map);
            }
            world.insert_resource(crate::net::LoadedMap(Some(571)));
            with_engine(&mut world, |engine| engine.world.0)
        };
        assert_eq!(read(Some(36)), Some(36), "the UI's map");
        assert_eq!(read(None), Some(-1), "no UI map before its first load");
    }

    /// `0x55c029` -> `0x7e7d80`: a reward's coin text reads each template through the engine's
    /// string lookup, the plural twin first where the locale has one (enUS `_P1`).
    #[test]
    fn a_rewards_coin_text_reads_the_string_lookup() {
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"GOLD_AMOUNT = "%d Gold"; SILVER_AMOUNT = "%d Silver"; COPPER_AMOUNT = "%d Copper"
                   COPPER_AMOUNT_P1 = "%d Coppers""#,
            )
            .unwrap();
        assert_eq!(
            reward_coin_text(&script, 20_304),
            "2 Gold, 3 Silver, 4 Coppers"
        );
    }

    /// The game init initializes the engine (`0x55d440`) for the authentication's expansion.
    #[test]
    fn the_game_init_initializes_the_engine() {
        let mut world = World::new();
        world.init_resource::<LfgEngine>();
        world.insert_resource(benilla_session::net::AccountExpansion(2));
        world.resource_mut::<LfgEngine>().0.last_proposal_id = 7;
        initialize_game(&mut world);
        let engine = &world.resource::<LfgEngine>().0;
        assert_eq!((engine.last_proposal_id, engine.account_expansion), (0, 2));
    }
}
