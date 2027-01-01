//! A unit's state as the `Unit*` getters read it at the call: the reference resolves a token to a
//! guid (`0x60c1c0`) and reads that guid's object (`0x60c1f0`), so a unit it holds answers a getter
//! however the token spelled it, `party1target` and `focus` alike.

#[cfg(test)]
use benilla_ui::script::UiScript;

use bevy::prelude::*;

use benilla_formats::ChrClasses;
use benilla_ui::script::UnitState;

use super::{enrich_unit, faction_group, faction_group_localized, snapshot, unit_reaction};
use crate::target::Factions;
use crate::units::creature_type::CreatureTypeSources;
use crate::units::names::NameCache;
use benilla_protocol::messages::ObjectType;
use benilla_session::net::{NetCommands, ObjectStore, Reputations};

/// What a held unit's snapshot reads beside its descriptor.
pub(super) struct HeldUnits<'a> {
    pub(super) names: &'a NameCache,
    pub(super) commands: &'a NetCommands,
    pub(super) factions: Option<&'a Factions>,
    pub(super) reputations: &'a Reputations,
    pub(super) group: &'a crate::windows::party::GroupState,
    /// Our own guid (`0x4d3790`), for the party-or-raid dead-look exception (`0x512a30`).
    pub(super) self_guid: Option<u64>,
    /// Our own descriptor, which reaction, attackability and the faction line read.
    pub(super) self_store: Option<&'a ObjectStore>,
    /// The selection colour's viewer (`0x521ded`-`0x521e23`): the possessed unit, else us, or the
    /// vehicle a flagged seat names.
    pub(super) viewer: Option<&'a ObjectStore>,
    pub(super) classes: Option<&'a ChrClasses>,
    pub(super) types: CreatureTypeSources<'a>,
    /// `AreaTable.dbc`, an unheld member's zone name.
    pub(super) areas: Option<&'a benilla_formats::AreaTableCatalog>,
    /// The corpses' looters, the dead unit's tooltip lines.
    pub(super) loot_lists: Option<&'a crate::windows::loot::LootLists>,
    /// The active battlefield is an arena, which drops the selection colour's PvP flag.
    pub(super) arena: bool,
    /// Whether a name or item-template miss asks: a getter reads with no side effect, as
    /// `UnitHealth` (`0x60eb60`) only resolves, looks up and reads.
    pub(super) ask: bool,
}

impl HeldUnits<'_> {
    /// A held unit's cached name, asked for on a miss only where [`Self::ask`] says so.
    fn name_of(&self, store: &ObjectStore, guid: u64) -> Option<String> {
        let name = if self.ask {
            self.names.resolve_unit(guid, Some(store), self.commands)
        } else {
            self.names.peek_unit(guid, Some(store))
        };
        name.map(str::to_string)
    }

    /// The `"target"` snapshot of the selection `(entity, guid)`: the held unit's, with its guild;
    /// a group member or pet selected by guid alone reads its roster record.
    pub(super) fn target(
        &self,
        index: Option<&benilla_session::net::GuidIndex>,
        stores: &Query<&ObjectStore>,
        guild: &crate::windows::guild::GuildCache,
        entity: Option<Entity>,
        guid: Option<u64>,
    ) -> Option<UnitState> {
        match (entity, guid) {
            (Some(e), Some(guid)) => stores.get(e).ok().map(|store| {
                let in_group = is_party_or_raid_member_or_pet(
                    guid,
                    self.self_guid,
                    self.self_store,
                    self.group,
                    index,
                    stores,
                );
                let mut s = self.state(store, guid, in_group);
                s.guild = crate::windows::guild::unit_guild(&store.0, guild, self.commands);
                s
            }),
            (None, Some(guid)) => crate::windows::party::unheld_group_state(
                self.group,
                guid,
                self.self_store
                    .and_then(|store| faction_group(store, self.factions)),
                self.classes,
                self.types,
                self.areas,
            ),
            _ => None,
        }
    }

    /// Our own unit's state: the name buffer's name, our own selection colour and group roles,
    /// the assist check passing on ourselves, and the side `UnitFactionGroup` reads off our race
    /// (`0x60d0f4`), so GM mode's template keeps it.
    pub(super) fn player(&self, store: &ObjectStore, guid: u64) -> UnitState {
        let name = self.name_of(store, guid);
        let mut s = snapshot(store, guid, name, 0, true, self.classes, self.types);
        s.is_player = true;
        s.can_assist = true;
        s.selection_color = crate::target::selection_color(
            store,
            self.factions,
            self.reputations,
            self.group,
            self.viewer,
            self.arena,
        );
        s.group_roles = self.group.own_roles;
        let side = super::race_group_mask(store, self.factions);
        s.faction_group = side.and_then(|(c, m)| c.faction_group_internal_name(m).map(Into::into));
        s.faction_group_localized = side.and_then(|(c, m)| c.faction_group_name(m).map(Into::into));
        s
    }

    /// The state of the held unit `guid`, whose descriptor is `store`, as a token naming a unit
    /// other than the player reads it; the guild is its caller's leg.
    pub(super) fn state(&self, store: &ObjectStore, guid: u64, in_group: bool) -> UnitState {
        let name = self.name_of(store, guid);
        let reaction = unit_reaction(
            self.factions,
            self.reputations,
            self.group,
            store,
            self.self_store,
        );
        let mut s = snapshot(
            store,
            guid,
            name,
            reaction,
            in_group,
            self.classes,
            self.types,
        );
        // `UnitReaction("player", unit)`, `0x7251c0` with the player as `this`, plus one.
        s.reaction_from_player = crate::target::reaction_from_player(
            self.factions,
            self.reputations,
            self.group,
            Some(store),
            self.self_store,
        ) + 1;
        // `UnitSelectionColor`, the target frame's name background (`TargetFrame.lua:268`).
        s.selection_color = crate::target::selection_color(
            store,
            self.factions,
            self.reputations,
            self.group,
            self.viewer,
            self.arena,
        );
        s.faction_group = faction_group(store, self.factions);
        s.faction_group_localized = faction_group_localized(store, self.factions);
        // The attack check; `UnitCanAttack` gates the target frame's level colour.
        s.can_attack = crate::target::can_attack(
            Some(store),
            self.factions,
            self.reputations,
            self.group,
            self.self_store,
        );
        // The assist check (`0x7293d0`), `UnitCanAssist`'s and the secure click's `help`.
        s.can_assist = crate::target::can_assist(
            Some(store),
            self.factions,
            self.reputations,
            self.group,
            self.self_store,
            Some(self.names),
        );
        enrich_unit(
            &mut s,
            guid,
            self.names,
            store,
            self.factions,
            self.self_store,
        );
        crate::windows::loot::apply_looters(&mut s, guid, self.loot_lists, self.names);
        s
    }
}

/// The party-or-raid member or pet exception to the dead-look flag (`0x512a30` -> `0x52d310`,
/// `0x573200`): our player, our pet (charm else summon), a party or raid member, a held member's
/// pet, or an online unheld member's pet from its remote stats block.
pub(super) fn is_party_or_raid_member_or_pet(
    guid: u64,
    self_guid: Option<u64>,
    self_store: Option<&ObjectStore>,
    group: &crate::windows::party::GroupState,
    index: Option<&benilla_session::net::GuidIndex>,
    stores: &Query<&ObjectStore>,
) -> bool {
    if guid == 0 {
        return false;
    }
    if self_guid == Some(guid) {
        return true;
    }
    if self_store.and_then(|s| s.0.unit_pet_guid()) == Some(guid) {
        return true;
    }
    let held_player = |member_guid: u64| {
        let entity = *index?.0.get(&member_guid)?;
        stores
            .get(entity)
            .ok()
            .filter(|s| matches!(s.0.object_type(), Some(ObjectType::Player)))
    };
    group.members.iter().any(|m| {
        if m.guid == guid {
            return true;
        }
        if let Some(ms) = held_player(m.guid) {
            ms.0.unit_pet_guid() == Some(guid)
        } else {
            group.stats.get(&m.guid).is_some_and(|st| {
                st.status.is_some_and(|s| s & 1 != 0) && st.pet_guid == Some(guid)
            })
        }
    })
}

/// What a unit's state reads at the call beside its descriptor: the getters resolve the token to a
/// guid (`0x60c1c0`) and read that guid's object then (`0x60c1f0`), else the group record.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct UnitLive<'w, 's> {
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    names: Option<Res<'w, NameCache>>,
    commands: Option<Res<'w, NetCommands>>,
    factions: Option<Res<'w, Factions>>,
    reputations: Option<Res<'w, Reputations>>,
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    tables: super::SnapshotTables<'w>,
    guild: Option<Res<'w, crate::windows::guild::GuildCache>>,
    arena: (
        crate::windows::arena::ArenaInstance<'w>,
        Option<Res<'w, crate::windows::arena::ArenaOpponents>>,
    ),
    go_templates: Option<Res<'w, crate::game_world::go_templates::GameObjectTemplates>>,
    items: Option<Res<'w, crate::items::Items>>,
    /// The active player's guid (`0x4d3790`).
    active: Option<Res<'w, benilla_session::net::SelfGuid>>,
    transforms: Query<'w, 's, &'static Transform>,
    /// The active mover `[0xca1238]`, a ridden vehicle while seated.
    movers: Query<'w, 's, &'static Transform, With<benilla_session::net::ActiveMover>>,
    /// The selection colour's viewer.
    viewer: crate::player::far_sight::Viewer<'w, 's>,
    /// The display rows a unit's model alpha is read off (`[unit+0x968]`).
    displays: (
        Query<'w, 's, &'static benilla_session::net::NetEntity>,
        Option<Res<'w, crate::units::entities::Creatures>>,
    ),
}

impl UnitLive<'_, '_> {
    /// A held unit as a model pane's copy reads it (`0x5975e0`): `None` for a guid that is no held
    /// unit, or a unit whose world model isn't there to copy (`0x5975f8`): a display with no model
    /// row behind it, or none known. Its alpha is its display row's `CreatureModelAlpha / 255`
    /// (`0x715b50`); `native_model` whether its native display has a model row, which the
    /// `DressUpModel` getter builds (`0x597e10`).
    pub(crate) fn pane_model(&self, guid: u64) -> Option<benilla_ui::script::UnitModel> {
        let entity = *self.index.as_deref()?.0.get(&guid)?;
        let store = self.stores.get(entity).ok()?;
        if store.0.type_mask() & 0x8 == 0 {
            return None;
        }
        let (nets, creatures) = &self.displays;
        let display = nets.get(entity).ok().and_then(|n| n.display_id)?;
        let creatures = creatures.as_deref()?;
        if !creatures.resolves_model(display) {
            return None;
        }
        let native_model = store
            .0
            .unit_native_displayid()
            .and_then(|d| u32::try_from(d).ok())
            .is_some_and(|d| creatures.resolves_model(d));
        Some(benilla_ui::script::UnitModel {
            alpha: creatures.display_base_alpha(display).unwrap_or(1.0),
            native_model,
        })
    }

    /// The object lookup (`0x4d4db0`): `guid`'s held descriptor, whatever its type.
    fn store(&self, guid: u64) -> Option<&ObjectStore> {
        let entity = *self.index.as_deref()?.0.get(&guid)?;
        self.stores.get(entity).ok()
    }

    /// A held unit's name (`0x60a360`): the name cache's, a GameObject's or item's template name.
    pub(crate) fn name(&self, guid: u64) -> Option<Option<String>> {
        self.index.as_ref()?;
        let (names, commands) = (self.names.as_deref()?, self.commands.as_deref()?);
        let Some(store) = (guid != 0).then(|| self.store(guid)).flatten() else {
            if self
                .arena
                .1
                .as_deref()
                .is_some_and(|a| a.has_opponent(guid))
            {
                // `0x60e920`: the cache read asks on a miss (the ask flag pushed at `0x60e923`).
                return Some(names.resolve(guid, commands).map(str::to_string));
            }
            return Some(None);
        };
        if store.0.is_unit() {
            return Some(
                names
                    .resolve_unit(guid, Some(store), commands)
                    .map(str::to_string),
            );
        }
        Some(self.state(guid).flatten().and_then(|s| s.name))
    }

    /// The range verbs' measure of the held unit `guid` (`0x51b240`, `0x612f10`): its squared
    /// distance from our player and from the active mover, and the inspect gate's legs besides
    /// distance, a player we cannot attack (`0x520410`).
    pub(crate) fn reach(&self, guid: u64) -> Option<Option<benilla_ui::script::UnitReach>> {
        self.index.as_ref()?;
        let active = self.active.as_deref().and_then(|a| a.0);
        let me = active.and_then(|g| Some((g, self.store(g)?)));
        let pos = |g: u64| -> Option<Vec3> {
            let entity = *self.index.as_deref()?.0.get(&g)?;
            self.transforms.get(entity).ok().map(|t| t.translation)
        };
        // The unit lookup with the unit mask (`0x60c1f0`), then our player object: the active guid
        // (`0x51b2c5`) looked up with the player mask (`0x51b2d8`).
        let Some(((me_guid, me_store), store)) = me.zip(self.store(guid).filter(|s| s.0.is_unit()))
        else {
            return Some(None);
        };
        let (Some(at), Some(from)) = (pos(guid), pos(me_guid)) else {
            return Some(None);
        };
        let no_reps = Reputations::default();
        let no_group = crate::windows::party::GroupState::default();
        let inspectable = benilla_protocol::guid::is_player(guid)
            && !crate::target::can_attack(
                Some(store),
                self.factions.as_deref(),
                self.reputations.as_deref().unwrap_or(&no_reps),
                crate::target::party_of(Some(self.group.as_deref().unwrap_or(&no_group))),
                Some(me_store),
            );
        let mover = self.movers.iter().next().map_or(from, |t| t.translation);
        Some(Some(benilla_ui::script::UnitReach {
            dist_sq: super::dist_sq(at, from),
            mover_dist_sq: super::dist_sq(at, mover),
            inspectable,
        }))
    }

    /// `UnitCanAttack` or, with `assist`, `UnitCanAssist` of the units two guids name, false when
    /// either is no held unit (`0x60c1f0`); `None` where the app holds no object manager.
    pub(crate) fn pair_can(&self, actor: u64, target: u64, assist: bool) -> Option<bool> {
        self.index.as_ref()?;
        let unit = |g: u64| self.store(g).filter(|s| g != 0 && s.0.is_unit());
        let (Some(actor), Some(target)) = (unit(actor), unit(target)) else {
            return Some(false);
        };
        let no_reps = Reputations::default();
        let no_group = crate::windows::party::GroupState::default();
        Some(crate::target::pair_can(
            assist,
            actor,
            target,
            self.factions.as_deref(),
            self.reputations.as_deref().unwrap_or(&no_reps),
            self.group.as_deref().unwrap_or(&no_group),
            self.active.as_deref().and_then(|a| a.0),
            self.names.as_deref(),
        ))
    }

    /// The state of the unit `guid` names, read at the call; `None` where the app holds no object
    /// manager (a UI-only harness), whose fixtures push their units instead.
    pub(crate) fn state(&self, guid: u64) -> Option<Option<UnitState>> {
        self.index.as_ref()?;
        let (names, commands) = (self.names.as_deref()?, self.commands.as_deref()?);
        let no_reps = Reputations::default();
        let no_group = crate::windows::party::GroupState::default();
        let group = self.group.as_deref().unwrap_or(&no_group);
        let active = self.active.as_deref().and_then(|a| a.0);
        // Our own object, looked up with the player mask (`0x4d4db0`, mask `0x10`).
        let self_store = active
            .and_then(|g| self.store(g))
            .filter(|s| matches!(s.0.object_type(), Some(ObjectType::Player)));
        let held = HeldUnits {
            names,
            commands,
            factions: self.factions.as_deref(),
            reputations: self.reputations.as_deref().unwrap_or(&no_reps),
            group,
            self_guid: active,
            self_store,
            viewer: self.viewer.colour_store(),
            classes: self.tables.classes(),
            types: self.tables.types(names),
            areas: self.tables.areas(),
            loot_lists: self.tables.loot_lists(),
            arena: self.arena.0.active(),
            ask: false,
        };
        let own_group = self_store.and_then(|s| faction_group(s, held.factions));
        let Some(store) = (guid != 0).then(|| self.store(guid)).flatten() else {
            // No object: the group record, else arena opponent/pet remote stats (`0x5497c0`,
            // `0x549810`, `0x549860`), else nothing (`0x60c2a0`).
            if group.members.iter().any(|m| m.guid == guid) {
                return Some(crate::windows::party::unheld_group_state(
                    group,
                    guid,
                    own_group,
                    held.classes,
                    held.types,
                    held.areas,
                ));
            }
            if let Some(arena_slots) = self.arena.1.as_deref() {
                if let Some(stats) = arena_slots.opponent_stats(guid) {
                    return Some(Some(crate::windows::party::unheld_arena_opponent_state(
                        stats, names, guid,
                    )));
                }
                if let Some((_, stats)) = arena_slots.pet_record(guid) {
                    return Some(Some(crate::windows::party::unheld_arena_pet_state(
                        stats, guid,
                    )));
                }
            }
            return Some(crate::windows::party::unheld_pet_state(
                group,
                guid,
                |owner| self.store(owner).is_some(),
            ));
        };
        // The guild a getter reads is the cache's alone; `GetGuildInfo` asks (`0x5eab7a`).
        let guild = |s: &mut UnitState| {
            if let Some(cache) = self.guild.as_deref() {
                s.guild = crate::windows::guild::unit_guild_cached(&store.0, cache);
            }
        };
        if Some(guid) == active {
            let mut s = held.player(store, guid);
            guild(&mut s);
            return Some(Some(s));
        }
        let in_group = is_party_or_raid_member_or_pet(
            guid,
            active,
            self_store,
            group,
            self.index.as_deref(),
            &self.stores,
        );
        if !store.0.is_unit() {
            return Some(Some(super::npc_state(
                &held,
                store,
                guid,
                in_group,
                self.go_templates.as_deref(),
                self.items.as_deref(),
            )));
        }
        // A held member reads its object as any unit does (`0x60c1f0`, the assist check
        // `0x7293d0` included), the roster's roles laid over it; its status bits are the object's.
        let mut s = held.state(store, guid, in_group);
        if let Some(m) = group.members.iter().find(|m| m.guid == guid) {
            if s.name.is_none() {
                s.name = Some(m.name.clone());
            }
            crate::windows::party::overlay_roles(&mut s, m);
        }
        guild(&mut s);
        Some(Some(s))
    }

    /// The guild `GetGuildInfo` reads of the held player `guid` (`0x5eaaf0`): the cache's record,
    /// asked for on a miss with its callback (`0x5eab7a`).
    pub(crate) fn guild(&self, guid: u64) -> Option<Option<benilla_ui::script::UnitGuild>> {
        self.index.as_ref()?;
        let (cache, commands) = (self.guild.as_deref()?, self.commands.as_deref()?);
        let Some(store) = (guid != 0).then(|| self.store(guid)).flatten() else {
            return Some(None);
        };
        // The type mask's player bit (`0x5eab46`).
        if !matches!(store.0.object_type(), Some(ObjectType::Player)) {
            return Some(None);
        }
        Some(crate::windows::guild::unit_guild(&store.0, cache, commands))
    }

    /// `UnitIsInMyGuild` (`0x60c550`): closest-object match (`0x520190`, typemask `0x10`, mode 3,
    /// exact) compares guild ids when both our player and the matched player are held; otherwise
    /// returns the token's held or cached name for the roster walk (`0x60c606`-`0x60c670`).
    pub(crate) fn unit_in_my_guild(
        &self,
        arg: &str,
        resolved_token: Result<Option<u64>, ()>,
    ) -> Option<benilla_ui::script::GuildCheckLive> {
        use benilla_ui::script::GuildCheckLive;
        let index = self.index.as_deref()?;
        let names = self.names.as_deref()?;
        let no_reps = Reputations::default();
        let no_group = crate::windows::party::GroupState::default();
        let reps = self.reputations.as_deref().unwrap_or(&no_reps);
        let group = self.group.as_deref().unwrap_or(&no_group);
        let active = self.active.as_deref().and_then(|a| a.0);
        let me_store = active
            .and_then(|g| self.store(g))
            .filter(|s| matches!(s.0.object_type(), Some(ObjectType::Player)));
        // The resolver's record unit (`0x5201c8`-`0x5201d3`): the possessed unit, else us; no
        // vehicle-seat swap, which only the selection colour makes.
        let actor = self.viewer.actor();
        let viewer_store = actor
            .and_then(|(e, _)| self.stores.get(e).ok())
            .or(me_store);
        let mode3 = |store: &ObjectStore| -> bool {
            // Mode 3 (`0x518e40`): assist check passes and `UNIT_FIELD_HEALTH > 0`.
            (store.0.unit_health().unwrap_or(0) as i32) > 0
                && crate::target::can_assist(
                    Some(store),
                    self.factions.as_deref(),
                    reps,
                    group,
                    viewer_store,
                    Some(names),
                )
        };
        let matched = if let Some(me) = me_store {
            let candidate = match resolved_token {
                // Token half (`0x5201e5`): a token that fails typemask or mode 3 returns no match
                // and does not fall through to the name scan (`0x52022d`, `0x52024e`).
                Ok(Some(guid)) if guid != 0 => self
                    .store(guid)
                    .filter(|s| matches!(s.0.object_type(), Some(ObjectType::Player)) && mode3(s)),
                Ok(_) => None,
                // Name scan (`0x52027e`, `0x520293`): exact UTF-8 case-insensitive match over held
                // players passing mode 3, ranked by squared 3D distance (`0x520050`, `0x4f61d0`).
                Err(()) => {
                    use crate::target::{
                        match_distance, unheld_group_match, NameMatch, GROUP_DIST,
                    };
                    let record = actor.map(|(_, guid)| guid).or(active);
                    let origin = record
                        .and_then(|g| index.0.get(&g))
                        .and_then(|&e| self.transforms.get(e).ok())
                        .map(|t| t.translation);
                    // Unheld party and raid names precede the object walk (`0x5202e1`-`0x5203ee`).
                    let roster = crate::spell::group_relation::GroupRoster::of(group, active);
                    let mut best_dist = unheld_group_match(
                        names,
                        &roster,
                        |g| index.0.contains_key(&g),
                        arg,
                        NameMatch::ExactOnly,
                    )
                    .map_or(f32::MAX, |_| GROUP_DIST);
                    let mut best = None;
                    let realm_form = arg.contains('-');
                    for (&guid, &entity) in &index.0 {
                        let Ok(store) = self.stores.get(entity) else {
                            continue;
                        };
                        if !matches!(store.0.object_type(), Some(ObjectType::Player)) {
                            continue;
                        }
                        if !mode3(store) {
                            continue;
                        }
                        // The record guid skips the dead penalty (`0x520058`-`0x520070`).
                        let dist = if Some(guid) == record {
                            GROUP_DIST
                        } else {
                            let raw = match (origin, self.transforms.get(entity)) {
                                (Some(a), Ok(t)) => a.distance_squared(t.translation),
                                _ => 0.0,
                            };
                            match_distance(raw, Some(store))
                        };
                        if dist < best_dist {
                            // A dash requests the cached realm (`0x5202a5`, `0x52012d`).
                            let full;
                            let name = if realm_form {
                                full = names.peek_full_name(guid);
                                full.as_deref()
                            } else {
                                names.peek_unit(guid, Some(store))
                            };
                            if name.is_some_and(|n| benilla_ui::script::cmp_utf8i(n, arg).is_eq()) {
                                best_dist = dist;
                                best = Some(store);
                            }
                        }
                    }
                    best
                }
            };
            candidate.map(|target| {
                let theirs = target.0.player_guild_id();
                let ours = me.0.player_guild_id();
                theirs != 0 && theirs == ours
            })
        } else {
            None
        };
        if let Some(same) = matched {
            return Some(GuildCheckLive::Matched(same));
        }
        // Roster fallback (`0x60c606`-`0x60c670`): resolve token to held unit's name, else cached
        // player name, else keep the raw argument.
        let resolved = resolved_token
            .ok()
            .flatten()
            .filter(|&g| g != 0)
            .and_then(|guid| {
                let held = self.store(guid).filter(|s| s.0.is_unit());
                names.peek_unit(guid, held).map(str::to_string)
            });
        Some(GuildCheckLive::RosterName(resolved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::Selection;
    use crate::units::names::CreatureRecord;
    use crate::windows::party::{GroupState, GROUPTYPE_RAID};
    use benilla_protocol::messages::{member_status, GroupMemberEntry};
    use benilla_protocol::ObjectFields;
    use benilla_session::net::{Guid, GuidIndex, SelfPlayer};

    const ME: u64 = 0x10;
    /// party1 and raid1, party2 and raid2, party3 and raid3.
    const A: u64 = 0x1001;
    const B: u64 = 0x1002;
    const C: u64 = 0x1003;
    /// Our target, which targets party1.
    const MOB: u64 = 0xF130_0000_4500_0001;
    /// What party1 targets.
    const BOSS: u64 = 0xF130_0000_4600_0001;
    /// What raid2 targets, and a unit that targets nobody.
    const ADD: u64 = 0xF130_0000_4700_0001;
    const MY_PET: u64 = 0xF140_0000_0000_0010;
    /// What our pet targets.
    const FOE: u64 = 0xF130_0000_4800_0001;
    /// What `BOSS` targets, and nobody holds.
    const GONE: u64 = 0xF130_0000_4900_0001;
    /// Held from the start, and named by no token until it is selected.
    const LONER: u64 = 0xF130_0000_4A00_0001;
    /// What `LONER` targets.
    const EXTRA: u64 = 0xF130_0000_4B00_0001;

    /// `OBJECT_FIELD_TYPE`, `UNIT_FIELD_TARGET`, `_HEALTH`, `_MAXHEALTH` and `_LEVEL`.
    const OBJECT_TYPE: u16 = benilla_protocol::field::FIELD_OBJECT_TYPE;
    const TARGET: u16 = benilla_protocol::field::FIELD_UNIT_TARGET;
    const HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
    const MAXHEALTH: u16 = benilla_protocol::field::FIELD_UNIT_MAXHEALTH;
    const LEVEL: u16 = benilla_protocol::field::FIELD_UNIT_LEVEL;

    fn unit(kind: u32, target: u64, health: u32) -> ObjectStore {
        ObjectStore(ObjectFields::from_pairs(&[
            (OBJECT_TYPE, kind),
            (TARGET, target as u32),
            (TARGET + 1, (target >> 32) as u32),
            (HEALTH, health),
            (MAXHEALTH, 5000),
            (LEVEL, 60),
        ]))
    }

    fn player(target: u64, health: u32) -> ObjectStore {
        unit(0x19, target, health)
    }

    fn creature(target: u64, health: u32) -> ObjectStore {
        unit(0x09, target, health)
    }

    fn spawn(app: &mut App, guid: u64, store: ObjectStore) -> Entity {
        let e = app.world_mut().spawn((Guid(guid), store)).id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(guid, e);
        e
    }

    fn group_entry(guid: u64) -> GroupMemberEntry {
        GroupMemberEntry {
            name: format!("M{guid:x}"),
            guid,
            status: member_status::ONLINE,
            flags: 0,
            roles: 0,
        }
    }

    /// The world: we target `MOB`, which targets party1 (`A`), who targets `BOSS`, which targets
    /// `GONE`; raid2 (`B`) targets `ADD`, our pet `FOE`, and `C` nobody. `LONER` is held and
    /// targets `EXTRA`. The group is a raid of us, `A`, `B` and `C`, all in our subgroup, so the
    /// three are also party slots 1 to 3.
    fn app() -> App {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(benilla_session::char_select::ClientState::InWorld)
            .init_resource::<Selection>()
            .init_resource::<GuidIndex>()
            .init_resource::<Reputations>()
            .init_resource::<NameCache>()
            .init_resource::<GroupState>()
            .insert_resource(NetCommands(tx))
            .insert_resource(benilla_session::net::SelfGuid(Some(ME)))
            .add_plugins(crate::windows::aura::UiAuraPlugin);
        app.insert_non_send_resource(UiScript::new().unwrap());
        {
            let mut names = app.world_mut().resource_mut::<NameCache>();
            for (guid, name) in [(ME, "Meg"), (A, "Alia"), (B, "Bram"), (C, "Cole")] {
                names.insert_player(guid, name.to_string(), None);
            }
            for (guid, name) in [
                (MOB, "Mob"),
                (BOSS, "Boss"),
                (ADD, "Add"),
                (FOE, "Foe"),
                (LONER, "Loner"),
                (EXTRA, "Extra"),
            ] {
                names.insert_creature(
                    benilla_protocol::guid::entry(guid).unwrap(),
                    Some(CreatureRecord {
                        cursor_name: None,
                        name: name.to_string(),
                        subname: None,
                        creature_type: 0,
                        pet_family: 0,
                        rank: 0,
                        type_flags: 0,
                        civilian: false,
                        racial_leader: false,
                        display_id: 0,
                        ..Default::default()
                    }),
                );
            }
        }
        // Our pet is our `SUMMON`, as the `pet` base reads it (`0x60acc3`-`0x60acd3`).
        let summon = benilla_protocol::field::FIELD_UNIT_SUMMON;
        let ours = ObjectStore(ObjectFields::from_pairs(&[
            (OBJECT_TYPE, 0x19),
            (TARGET, MOB as u32),
            (TARGET + 1, (MOB >> 32) as u32),
            (HEALTH, 900),
            (MAXHEALTH, 5000),
            (LEVEL, 60),
            (summon, MY_PET as u32),
            (summon + 1, (MY_PET >> 32) as u32),
        ]));
        let me = spawn(&mut app, ME, ours);
        app.world_mut().entity_mut(me).insert(SelfPlayer);
        spawn(&mut app, A, player(BOSS, 800));
        spawn(&mut app, B, player(ADD, 700));
        spawn(&mut app, C, player(0, 600));
        let mob = spawn(&mut app, MOB, creature(A, 5000));
        spawn(&mut app, BOSS, creature(GONE, 4000));
        spawn(&mut app, ADD, creature(0, 250));
        spawn(&mut app, MY_PET, creature(FOE, 300));
        spawn(&mut app, FOE, creature(0, 120));
        spawn(&mut app, LONER, creature(EXTRA, 90));
        spawn(&mut app, EXTRA, creature(0, 45));
        app.world_mut().resource_mut::<GroupState>().apply_list(
            GROUPTYPE_RAID,
            0,
            vec![group_entry(A), group_entry(B), group_entry(C)],
            ME,
            None,
            Some(ME),
        );
        app.insert_resource(Selection {
            target: Some(mob),
            guid: Some(MOB),
            ..Default::default()
        });
        let mut bar = crate::windows::pet::PetBar::default();
        bar.spells.pet_guid = MY_PET;
        app.insert_resource(bar);
        app
    }

    /// `src` evaluated with the world lent, as every call into Lua runs: the tokens resolve
    /// against it at the call.
    fn eval<T: mlua::FromLua>(app: &mut App, src: &str) -> T {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.eval(src).unwrap())
            .expect("a VM")
    }

    fn name(app: &mut App, token: &str) -> Option<String> {
        eval(app, &format!("return UnitName({token:?})"))
    }

    fn number(app: &mut App, call: &str, token: &str) -> i64 {
        eval(app, &format!("return {call}({token:?})"))
    }

    fn health(app: &mut App, token: &str) -> i64 {
        number(app, "UnitHealth", token)
    }

    /// Whether the Lua expression holds.
    fn holds(app: &mut App, expr: &str) -> bool {
        eval(app, &format!("return {expr}"))
    }

    /// The getters answer for a chain: the token resolves to a guid at the call (`0x60c1c0`) and
    /// the getter reads that guid's object then (`0x60c1f0`), so `party1target`, `raid2target` and
    /// `pettarget` read the unit at the end of the chain and any break in the chain reads nobody.
    /// No token names `ADD` or `FOE` but a chain.
    #[test]
    fn the_getters_answer_for_the_unit_a_chain_ends_on() {
        let mut app = app();
        app.update();
        for (token, want, hp) in [
            ("party1target", "Boss", 4000),
            ("raid1target", "Boss", 4000),
            ("PARTY1TARGET", "Boss", 4000),
            ("raid2target", "Add", 250),
            ("pettarget", "Foe", 120),
            ("playertarget", "Mob", 5000),
            ("targettarget", "Alia", 800),
            ("targettargettarget", "Boss", 4000),
        ] {
            assert_eq!(
                name(&mut app, token).as_deref(),
                Some(want),
                "UnitName({token})"
            );
            assert_eq!(health(&mut app, token), hp, "UnitHealth({token})");
            assert_eq!(number(&mut app, "UnitHealthMax", token), 5000, "{token}");
            assert_eq!(number(&mut app, "UnitLevel", token), 60, "{token}");
            assert!(
                holds(&mut app, &format!("UnitExists({token:?}) == 1")),
                "UnitExists({token})"
            );
        }
        assert!(holds(
            &mut app,
            r#"UnitIsUnit("raid1target", "party1target") == 1"#
        ));
        assert!(holds(
            &mut app,
            r#"UnitIsUnit("raid1target", "raid2target") == nil"#
        ));
        // `BOSS` targets `GONE`, which nobody holds: 0 and nil, and a name the unbuilt name-cache
        // leg would give, so it is not asserted.
        assert_eq!(health(&mut app, "party1targettarget"), 0);
        assert!(holds(
            &mut app,
            r#"UnitExists("party1targettarget") == nil"#
        ));
        // `C` targets nobody; party4 is nobody.
        for token in ["raid3target", "party4target", "raid9target"] {
            assert_eq!(name(&mut app, token), None, "UnitName({token})");
            assert_eq!(health(&mut app, token), 0, "UnitHealth({token})");
            assert!(
                holds(&mut app, &format!("UnitExists({token:?}) == nil")),
                "UnitExists({token})"
            );
        }
        // A plain token reads the unit its guid names at the call, as 12340's getters look the
        // resolved guid's object up (`0x60c1f0`): a push under the token is never read.
        assert_eq!(name(&mut app, "raid1").as_deref(), Some("Alia"));
        assert_eq!(name(&mut app, "target").as_deref(), Some("Mob"));
        for guid in [0, MOB] {
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .set_unit(
                    "target",
                    Some(UnitState {
                        exists: true,
                        guid,
                        name: Some("Pushed".into()),
                        ..Default::default()
                    }),
                );
            assert_eq!(name(&mut app, "target").as_deref(), Some("Mob"));
        }
    }

    /// The getters follow the world at the call: a descriptor that moves, a chain that gains an end
    /// with no descriptor moving, and a unit that leaves the object manager.
    #[test]
    fn the_getters_follow_the_world() {
        let mut app = app();
        app.update();
        assert_eq!(health(&mut app, "party1target"), 4000);

        // A descriptor moves.
        let boss = app.world().resource::<GuidIndex>().0[&BOSS];
        app.world_mut()
            .entity_mut(boss)
            .insert(creature(GONE, 1000));
        app.update();
        assert_eq!(health(&mut app, "party1target"), 1000);

        // Selecting `LONER` gives `targettarget` a unit that no chain ended on, and moves no
        // descriptor and no name.
        assert_eq!(name(&mut app, "targettarget").as_deref(), Some("Alia"));
        let loner = app.world().resource::<GuidIndex>().0[&LONER];
        app.insert_resource(Selection {
            target: Some(loner),
            guid: Some(LONER),
            ..Default::default()
        });
        app.update();
        assert_eq!(name(&mut app, "targettarget").as_deref(), Some("Extra"));
        assert_eq!(health(&mut app, "targettarget"), 45);

        // `ADD` leaves the object manager, and `raid2target` with it. The chain is still
        // `raid2`'s target, so the resolver's guid holds; the object is what goes.
        assert_eq!(name(&mut app, "raid2target").as_deref(), Some("Add"));
        let add = app.world_mut().resource_mut::<GuidIndex>().0.remove(&ADD);
        app.world_mut().despawn(add.unwrap());
        app.update();
        // The name would be the name cache's, which a chain's end does not read yet.
        assert_eq!(health(&mut app, "raid2target"), 0);
    }

    /// A held group member reads its object through any token as any unit does (`0x60c1f0`): the
    /// assist check (`0x7293d0`) passes for `target`, `focus` and a chain end as for `raid1`, and
    /// the roster's roles lie over it.
    #[test]
    fn a_held_member_reads_its_object_through_every_token() {
        let mut app = app();
        if let Some(m) = app
            .world_mut()
            .resource_mut::<GroupState>()
            .members
            .iter_mut()
            .find(|m| m.guid == A)
        {
            m.roles = 2;
        }
        let a = app.world().resource::<GuidIndex>().0[&A];
        // Both of us Human, template 1, as the assist check's reaction leg reads it.
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        app.insert_resource(Factions::from_catalog(
            benilla_formats::load_faction_catalog(&mut chain).expect("dbc"),
        ));
        let human = |target: u64, health: u32| {
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x19),
                (TARGET, target as u32),
                (TARGET + 1, (target >> 32) as u32),
                (HEALTH, health),
                (MAXHEALTH, 5000),
                (LEVEL, 60),
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            ]))
        };
        let me = app.world().resource::<GuidIndex>().0[&ME];
        app.world_mut().entity_mut(me).insert(human(MOB, 900));
        app.world_mut().entity_mut(a).insert(human(BOSS, 800));
        app.update();
        // `targettarget` is `A` through `MOB`; then `A` as target and focus.
        let tokens = ["raid1", "party1", "targettarget"];
        for token in tokens {
            assert!(
                holds(
                    &mut app,
                    &format!(r#"UnitCanAssist("player", {token:?}) == 1"#)
                ),
                "UnitCanAssist({token})"
            );
        }
        app.insert_resource(Selection {
            target: Some(a),
            guid: Some(A),
            ..Default::default()
        });
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.set_focus_guid(A));
        app.update();
        for token in ["target", "focus"] {
            assert_eq!(name(&mut app, token).as_deref(), Some("Alia"), "{token}");
            assert!(
                holds(
                    &mut app,
                    &format!(r#"UnitCanAssist("player", {token:?}) == 1"#)
                ),
                "UnitCanAssist({token})"
            );
            assert!(
                holds(
                    &mut app,
                    &format!(r#"UnitCanAttack("player", {token:?}) == nil"#)
                ),
                "UnitCanAttack({token})"
            );
            assert_eq!(health(&mut app, token), 800, "{token}");
        }
    }

    /// A held member's status bits are its object's: the getters reach the roster only when the
    /// object lookup fails (`UnitIsPVP` `0x60ce96` / `0x60cecc`, `UnitIsPVPFreeForAll` `0x60d03c`
    /// / `0x60d047`, `UnitIsDead` `0x60f4f4` / `0x60f54b`), so a stale roster byte is not read.
    #[test]
    fn a_held_members_status_is_its_objects() {
        let mut app = app();
        if let Some(m) = app
            .world_mut()
            .resource_mut::<GroupState>()
            .members
            .iter_mut()
            .find(|m| m.guid == A)
        {
            m.status = member_status::ONLINE
                | member_status::PVP
                | member_status::DEAD
                | member_status::GHOST;
        }
        let a = app.world().resource::<GuidIndex>().0[&A];
        // Alive, not PvP-flagged, free-for-all flagged (`UNIT_FIELD_BYTES_2` byte 1 bit 2).
        app.world_mut()
            .entity_mut(a)
            .insert(ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x19),
                (HEALTH, 800),
                (MAXHEALTH, 5000),
                (LEVEL, 60),
                (benilla_protocol::field::FIELD_UNIT_BYTES_2, 0x4 << 8),
            ])));
        app.update();
        for token in ["party1", "raid1", "targettarget"] {
            for (verb, answer) in [
                ("UnitIsPVP", "nil"),
                ("UnitIsPVPFreeForAll", "1"),
                ("UnitIsDead", "nil"),
                ("UnitIsGhost", "nil"),
                ("UnitIsDeadOrGhost", "nil"),
            ] {
                assert!(
                    holds(&mut app, &format!("{verb}({token:?}) == {answer}")),
                    "{verb}({token}) is {answer}"
                );
            }
        }
    }

    /// An unheld member's status bits are its record's, the byte a stats packet moves
    /// (`UnitIsDead` `0x60f55b`, `UnitIsGhost` `0x60f641`, `UnitIsPVP` `0x60cedc`,
    /// `UnitIsPVPFreeForAll` `0x60d057`): a roster byte with every bit set is not read.
    #[test]
    fn an_unheld_members_status_is_its_records() {
        use benilla_protocol::messages::PartyMemberStatsInfo;
        let mut app = app();
        let c = app.world().resource::<GuidIndex>().0[&C];
        app.world_mut().despawn(c);
        app.world_mut().resource_mut::<GuidIndex>().0.remove(&C);
        let all = member_status::PVP
            | member_status::PVP_FFA
            | member_status::DEAD
            | member_status::GHOST;
        {
            let mut group = app.world_mut().resource_mut::<GroupState>();
            if let Some(m) = group.members.iter_mut().find(|m| m.guid == C) {
                m.status = member_status::ONLINE | all;
            }
            group.apply_stats(
                C,
                true,
                PartyMemberStatsInfo {
                    status: Some(member_status::ONLINE.into()),
                    cur_hp: Some(600),
                    max_hp: Some(5000),
                    ..Default::default()
                },
            );
        }
        app.update();
        let answers = |app: &mut App, answer: &str| {
            for token in ["party3", "raid3"] {
                for verb in [
                    "UnitIsPVP",
                    "UnitIsPVPFreeForAll",
                    "UnitIsDead",
                    "UnitIsGhost",
                ] {
                    assert!(
                        holds(app, &format!("{verb}({token:?}) == {answer}")),
                        "{verb}({token}) is {answer}"
                    );
                }
            }
        };
        answers(&mut app, "nil");
        // The record's own bits, as the stats packet sets them.
        app.world_mut().resource_mut::<GroupState>().apply_stats(
            C,
            false,
            PartyMemberStatsInfo {
                status: Some(u16::from(member_status::ONLINE | all)),
                ..Default::default()
            },
        );
        app.update();
        answers(&mut app, "1");
    }

    /// The unit tooltip's builder asks the name cache (`0x62138e` -> `0x72a000`) and, for a
    /// player, the guild cache with the tooltip's rebuild linked (`0x62145b`, `0x61ddd0`).
    #[test]
    fn set_unit_asks_the_name_and_guild_caches() {
        const STRANGER: u64 = 0x2001;
        let mut app = app();
        let (tx, rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetCommands(tx))
            .init_resource::<crate::windows::guild::GuildCache>()
            .init_resource::<crate::windows::guild::GuildWaits>();
        let store = ObjectStore(ObjectFields::from_pairs(&[
            (OBJECT_TYPE, 0x19),
            (HEALTH, 321),
            (MAXHEALTH, 5000),
            (LEVEL, 60),
            (benilla_protocol::field::FIELD_PLAYER_GUILDID, 77),
        ]));
        let stranger = spawn(&mut app, STRANGER, store);
        app.insert_resource(Selection {
            target: Some(stranger),
            guid: Some(STRANGER),
            ..Default::default()
        });
        app.update();
        while rx.try_recv().is_ok() {}
        let shown: Option<i64> = eval(
            &mut app,
            r#"local t = CreateFrame("GameTooltip", "TT")
               t:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")
               return t:SetUnit("target")"#,
        );
        assert_eq!(shown, Some(1));
        let wire: Vec<String> = rx
            .try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::NameQuery { guid } => {
                    Some(format!("name {guid:x}"))
                }
                benilla_session::net::ClientCommand::GuildQuery { guild_id } => {
                    Some(format!("guild {guild_id}"))
                }
                _ => None,
            })
            .collect();
        assert_eq!(wire, ["name 2001", "guild 77"]);
        assert_eq!(
            app.world()
                .resource::<crate::windows::guild::GuildWaits>()
                .waiting(77),
            1,
            "the tooltip's rebuild waits on the record"
        );
    }

    /// The unit tooltip carries the owner line the overhead name builds (`0x621610` ->
    /// `0x61e830`): our pet, created by us with no summon effect and of no beast type, reads
    /// title 3 with our name, under the name and before the level line (`0x621638`).
    #[test]
    fn set_unit_adds_the_owner_line() {
        use benilla_protocol::field::{FIELD_UNIT_CREATEDBY, FIELD_UNIT_CREATED_BY_SPELL};
        let mut app = app();
        let pet = app.world().resource::<GuidIndex>().0[&MY_PET];
        app.world_mut()
            .entity_mut(pet)
            .insert(ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x09),
                (HEALTH, 300),
                (MAXHEALTH, 5000),
                (LEVEL, 60),
                (FIELD_UNIT_CREATEDBY, ME as u32),
                (FIELD_UNIT_CREATEDBY + 1, (ME >> 32) as u32),
                (FIELD_UNIT_CREATED_BY_SPELL, 883),
            ])));
        app.update();
        let lines: String = eval(
            &mut app,
            r#"UNITNAME_SUMMON_TITLE1 = "[T1 %s]"
               UNITNAME_SUMMON_TITLE3 = "[T3 %s]"
               local t = CreateFrame("GameTooltip", "TT")
               t:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")
               t:SetUnit("pet")
               return TTTextLeft1:GetText() .. "|" .. TTTextLeft2:GetText() .. "|" .. tostring(TTTextLeft3 and TTTextLeft3:GetText())"#,
        );
        let lines: Vec<&str> = lines.split('|').collect();
        // Line 1 is the pet's own name, which its pet guid alone does not name.
        assert_eq!(lines[1], "[T3 Meg]");
        assert_ne!(lines[2], "[T3 Meg]");
        // A unit with no owner has no such line.
        let second: Option<String> = eval(
            &mut app,
            r#"TT:SetUnit("target") return TTTextLeft2 and TTTextLeft2:GetText()"#,
        );
        assert_ne!(second.as_deref().map(|s| s.starts_with("[T")), Some(true));
    }

    /// The title comes off the real tables: the created-by spell's first `SUMMON` effect (28)
    /// names a `SummonProperties` row by its misc value (`0x61e913`), whose `Title` (`+0xc`) picks
    /// `UNITNAME_SUMMON_TITLE<n>`; a title of 0 is no line (`0x61e9a2`).
    #[test]
    fn set_unit_reads_the_title_off_the_summon_row() {
        use benilla_protocol::field::{FIELD_UNIT_CREATEDBY, FIELD_UNIT_CREATED_BY_SPELL};
        const SPELL: u32 = 883;
        const ROW: u32 = 64;
        let mut app = app();
        let display = benilla_formats::SpellDisplay {
            effects: [0, 28, 28],
            effect_misc_value_b: [0, ROW as i32, 65],
            ..Default::default()
        };
        app.world_mut()
            .insert_resource(crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays([(SPELL, display)].into()),
                ..crate::windows::action::Spells::empty_for_tests()
            });
        let summons = |title| {
            crate::spell::SummonSlots(
                benilla_formats::SummonPropertiesCatalog::default()
                    .with_title(ROW, title)
                    .with_title(65, 5),
            )
        };
        app.world_mut().insert_resource(summons(7));
        let pet = app.world().resource::<GuidIndex>().0[&MY_PET];
        app.world_mut()
            .entity_mut(pet)
            .insert(ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x09),
                (HEALTH, 300),
                (MAXHEALTH, 5000),
                (LEVEL, 60),
                (FIELD_UNIT_CREATEDBY, ME as u32),
                (FIELD_UNIT_CREATEDBY + 1, (ME >> 32) as u32),
                (FIELD_UNIT_CREATED_BY_SPELL, SPELL),
            ])));
        app.update();
        let second = |app: &mut App| -> Option<String> {
            eval(
                app,
                r#"UNITNAME_SUMMON_TITLE5 = "[T5 %s]"
                   UNITNAME_SUMMON_TITLE7 = "[T7 %s]"
                   TT = TT or CreateFrame("GameTooltip", "TT")
                   TT:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")
                   TT:SetUnit("pet")
                   return TTTextLeft2 and TTTextLeft2:GetText()"#,
            )
        };
        assert_eq!(second(&mut app).as_deref(), Some("[T7 Meg]"));
        app.world_mut().insert_resource(summons(0));
        app.update();
        assert_ne!(
            second(&mut app).as_deref().map(|s| s.starts_with("[T")),
            Some(true),
            "title 0"
        );
    }

    /// A getter reads with no side effect: `UnitHealth` (`0x60eb60`) resolves, looks the object up
    /// and reads, so a player whose name and guild no cache holds puts nothing on the wire.
    /// `UnitName` asks the name cache (`0x60e824`) and `GetGuildInfo` the guild cache
    /// (`0x5eab7a`), each once.
    #[test]
    fn only_the_name_and_guild_verbs_ask() {
        const STRANGER: u64 = 0x2001;
        let mut app = app();
        let (tx, rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetCommands(tx))
            .init_resource::<crate::windows::guild::GuildCache>();
        let store = ObjectStore(ObjectFields::from_pairs(&[
            (OBJECT_TYPE, 0x19),
            (HEALTH, 321),
            (MAXHEALTH, 5000),
            (LEVEL, 60),
            (benilla_protocol::field::FIELD_PLAYER_GUILDID, 77),
        ]));
        let stranger = spawn(&mut app, STRANGER, store);
        app.insert_resource(Selection {
            target: Some(stranger),
            guid: Some(STRANGER),
            ..Default::default()
        });
        app.update();
        while rx.try_recv().is_ok() {}
        let wire = |rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>| {
            rx.try_iter()
                .filter_map(|c| match c {
                    benilla_session::net::ClientCommand::NameQuery { guid } => {
                        Some(format!("name {guid:x}"))
                    }
                    benilla_session::net::ClientCommand::GuildQuery { guild_id } => {
                        Some(format!("guild {guild_id}"))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(health(&mut app, "target"), 321);
        assert_eq!(number(&mut app, "UnitLevel", "target"), 60);
        assert!(holds(&mut app, r#"UnitExists("target") == 1"#));
        assert!(holds(&mut app, r#"UnitIsInMyGuild("target") == nil"#));
        assert_eq!(wire(&rx), Vec::<String>::new(), "the getters ask nothing");
        let _ = name(&mut app, "target");
        let _: mlua::Value = eval(&mut app, r#"return GetGuildInfo("target")"#);
        assert_eq!(wire(&rx), ["name 2001", "guild 77"]);
    }

    /// `UnitHealth` (`0x60eb60`) and `UnitPower` (`0x60ed40`) zero under `UNIT_DYNFLAG_DEAD`
    /// (`0x20`, Feign Death) only for units outside our player, our pet and our party/raid and
    /// their pets (`0x512a30`). Maxima stay ungated for everyone.
    /// Bare test world with the same resources as [`app`] and no pre-spawned units.
    fn bare_app() -> App {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(benilla_session::char_select::ClientState::InWorld)
            .init_resource::<Selection>()
            .init_resource::<GuidIndex>()
            .init_resource::<Reputations>()
            .init_resource::<NameCache>()
            .init_resource::<GroupState>()
            .insert_resource(NetCommands(tx))
            .add_plugins(crate::windows::aura::UiAuraPlugin);
        app.insert_non_send_resource(UiScript::new().unwrap());
        app
    }

    #[test]
    fn feign_death_keeps_health_and_power_for_self_group_and_pets_only() {
        const ME: u64 = 0x10;
        const MY_PET: u64 = 0x11;
        const MATE: u64 = 0x20;
        const MATE_PET: u64 = 0x21;
        const STRANGER: u64 = 0x30;
        const DYNFLAGS: u16 = benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;
        const POWER1: u16 = benilla_protocol::field::FIELD_UNIT_POWER1;
        const MAXPOWER1: u16 = benilla_protocol::field::FIELD_UNIT_MAXPOWER1;
        const SUMMON: u16 = benilla_protocol::field::FIELD_UNIT_SUMMON;

        let mut app = bare_app();
        let feign_unit = |extra: &[(u16, u32)]| {
            let mut pairs = vec![
                (OBJECT_TYPE, 0x19),
                (HEALTH, 700),
                (MAXHEALTH, 1000),
                (POWER1, 250),
                (MAXPOWER1, 500),
                (DYNFLAGS, 0x20),
            ];
            pairs.extend_from_slice(extra);
            ObjectStore(ObjectFields::from_pairs(&pairs))
        };
        let me = spawn(&mut app, ME, feign_unit(&[(SUMMON, MY_PET as u32)]));
        app.world_mut().entity_mut(me).insert(SelfPlayer);
        app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        spawn(&mut app, MY_PET, feign_unit(&[]));
        spawn(&mut app, MATE, feign_unit(&[(SUMMON, MATE_PET as u32)]));
        spawn(&mut app, MATE_PET, feign_unit(&[]));
        let stranger = spawn(&mut app, STRANGER, feign_unit(&[]));

        let mut group = GroupState::default();
        group.apply_list(0, 0, vec![group_entry(MATE)], ME, None, Some(ME));
        app.insert_resource(group);
        app.insert_resource(Selection {
            target: Some(stranger),
            guid: Some(STRANGER),
            ..Default::default()
        });
        app.update();

        let vitals = |app: &mut App, tok: &str| -> String {
            eval(
                app,
                &format!(
                    r#"return string.format("%d/%d,%d/%d", UnitHealth("{tok}"), UnitHealthMax("{tok}"), UnitPower("{tok}"), UnitPowerMax("{tok}"))"#
                ),
            )
        };
        assert_eq!(vitals(&mut app, "player"), "700/1000,250/500");
        assert_eq!(vitals(&mut app, "pet"), "700/1000,250/500");
        assert_eq!(vitals(&mut app, "party1"), "700/1000,250/500");
        assert_eq!(vitals(&mut app, "partypet1"), "700/1000,250/500");
        assert_eq!(vitals(&mut app, "target"), "0/1000,0/500");
    }

    /// `UnitStat` (`0x610300`), `UnitResistance` (`0x6101a0`), `UnitArmor` (`0x610ec0`) and the
    /// other `with_unit_stats` verbs resolve any token to its held unit (`0x60c1f0`), not just the
    /// literal strings `"player"` and `"pet"`.
    #[test]
    fn unit_stat_verbs_resolve_any_unit_token() {
        const ME: u64 = 0x10;
        const OTHER: u64 = 0x20;
        const STAT3: u16 = benilla_protocol::field::FIELD_UNIT_STAT0 + 3; // Intellect
        const RES0: u16 = benilla_protocol::field::FIELD_UNIT_RESISTANCES; // Armor
        const RES3: u16 = RES0 + 3; // Nature
        const RES3_POS: u16 = benilla_protocol::field::FIELD_UNIT_RESISTANCEBUFFMODSPOSITIVE + 3;
        const AP: u16 = benilla_protocol::field::FIELD_UNIT_ATTACK_POWER;
        const AP_MODS: u16 = benilla_protocol::field::FIELD_UNIT_ATTACK_POWER_MODS;
        const AP_MULT: u16 = benilla_protocol::field::FIELD_UNIT_ATTACK_POWER_MULTIPLIER;

        let mut app = bare_app();
        app.init_resource::<crate::items::Items>()
            .init_resource::<crate::items::pending_item_ops::PendingItemOps>();
        let me = spawn(
            &mut app,
            ME,
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x19),
                (LEVEL, 60),
                (STAT3, 91),
                (RES0, 479),
                (RES3, 60),
                (RES3_POS, 30),
                (AP, 1000),
                (AP_MODS, (u32::from((-20i16) as u16) << 16) | 50),
                (AP_MULT, 0.1f32.to_bits()),
            ])),
        );
        app.world_mut().entity_mut(me).insert(SelfPlayer);
        app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        let other = spawn(
            &mut app,
            OTHER,
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x9),
                (LEVEL, 60),
                (STAT3, 42),
                (RES0, 310),
                (RES3, 60),
                (RES3_POS, 30),
            ])),
        );
        // Target ourselves first: `"target"` must match `"player"`.
        app.insert_resource(Selection {
            target: Some(me),
            guid: Some(ME),
            ..Default::default()
        });
        app.update();
        let read = |app: &mut App, tok: &str| -> String {
            eval(
                app,
                &format!(
                    r#"local b = UnitStat("{tok}", 4)
                       local _, r = UnitResistance("{tok}", 0)
                       local _, eff = UnitArmor("{tok}")
                       return string.format("%d,%d,%d", b, r, eff)"#
                ),
            )
        };
        assert_eq!(read(&mut app, "player"), "91,479,479");
        assert_eq!(read(&mut app, "target"), "91,479,479");

        // Target another held unit: answers that unit's fields.
        app.insert_resource(Selection {
            target: Some(other),
            guid: Some(OTHER),
            ..Default::default()
        });
        app.update();
        assert_eq!(read(&mut app, "target"), "42,310,310");

        // `UnitResistance` (`0x6101a0`) splits the buffs out of the active player's only; any other
        // unit answers its clamped total twice and no buffs.
        let resist = |app: &mut App, tok: &str| -> String {
            eval(
                app,
                &format!(r#"return string.format("%d,%d,%d,%d", UnitResistance("{tok}", 3))"#),
            )
        };
        assert_eq!(resist(&mut app, "player"), "30,60,30,0");
        assert_eq!(resist(&mut app, "target"), "60,60,0,0");

        // `UnitAttackPower` (`0x610b60`) scales all three by `_MULTIPLIER + 1`.
        let ap: String = eval(
            &mut app,
            r#"return string.format("%d,%d,%d", UnitAttackPower("player"))"#,
        );
        assert_eq!(ap, "1100,55,-22");
        // An unresolved token answers zeros, the damage percent too (`0x610860`).
        let none: String = eval(
            &mut app,
            r#"return string.format("%g", select(7, UnitDamage("focus")))"#,
        );
        assert_eq!(none, "0");
    }

    fn guild_app() -> App {
        const GUILD_ID: u16 = benilla_protocol::field::FIELD_PLAYER_GUILDID;
        const FACTION: u16 = benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
        let human = crate::target::HUMAN_WARRIOR;
        let mut app = bare_app();
        let human_tpl = benilla_formats::FactionTemplate {
            faction: 1,
            group_mask: 3,
            friend_group_mask: 2,
            enemy_group_mask: 12,
            enemies: [0; 4],
            friends: [0; 4],
        };
        app.insert_resource(crate::target::Factions::from_catalog(
            benilla_formats::FactionCatalog::from_rows(
                std::collections::HashMap::from([(human, human_tpl)]),
                std::collections::HashMap::new(),
            ),
        ));
        let me = spawn(
            &mut app,
            ME,
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x19),
                (HEALTH, 100),
                (MAXHEALTH, 100),
                (FACTION, human),
                (GUILD_ID, 42),
            ])),
        );
        app.world_mut()
            .entity_mut(me)
            .insert((SelfPlayer, Transform::IDENTITY));
        app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        app
    }

    fn guild_namesakes(state: (u16, u32)) -> App {
        use benilla_protocol::field::{FIELD_PLAYER_GUILDID, FIELD_UNIT_FACTIONTEMPLATE};
        let mut app = guild_app();
        for (guid, guild, z) in [(A, 99, 1.0), (B, 42, 10.0)] {
            let mut fields = vec![
                (OBJECT_TYPE, 0x19),
                (HEALTH, 100),
                (MAXHEALTH, 100),
                (FIELD_UNIT_FACTIONTEMPLATE, crate::target::HUMAN_WARRIOR),
                (FIELD_PLAYER_GUILDID, guild),
            ];
            if guid == A {
                fields.push(state);
            }
            let e = spawn(
                &mut app,
                guid,
                ObjectStore(ObjectFields::from_pairs(&fields)),
            );
            app.world_mut()
                .entity_mut(e)
                .insert(Transform::from_xyz(0.0, 0.0, z));
            app.world_mut()
                .resource_mut::<NameCache>()
                .insert_player(guid, "Twin".into(), None);
        }
        app.update();
        app
    }

    /// The dead penalty, 10000, goes on the squared distance (`0x5200dd`, `0x4f61d0`), so a feigning
    /// player loses to a living one within 100 yd and not past it.
    #[test]
    fn guild_scan_penalizes_feign_death_in_squared_distance() {
        let mut app = guild_namesakes((benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS, 0x20));
        assert!(holds(&mut app, r#"UnitIsInMyGuild("Twin") == 1"#));
        let far = app.world().resource::<GuidIndex>().0[&B];
        app.world_mut()
            .entity_mut(far)
            .insert(Transform::from_xyz(0.0, 0.0, 101.0));
        app.update();
        assert!(holds(&mut app, r#"UnitIsInMyGuild("Twin") == nil"#));
    }

    /// No health, the dead stand state and the ghost flag each lose to a living namesake (`0x5200b2`-`0x5200db`).
    #[test]
    fn guild_scan_prefers_the_living_over_the_dead() {
        use benilla_protocol::field::{FIELD_PLAYER_FLAGS, FIELD_UNIT_BYTES_1};
        for state in [
            (HEALTH, 0),
            (FIELD_UNIT_BYTES_1, 7),
            (FIELD_PLAYER_FLAGS, 0x10),
            (HEALTH, u32::MAX),
        ] {
            let mut app = guild_namesakes(state);
            assert!(
                holds(&mut app, r#"UnitIsInMyGuild("Twin") == 1"#),
                "{state:?}"
            );
        }
    }

    /// The scan alone: as an argument our own name resolves before it (`0x60a6f9`-`0x60a736`).
    fn scan_twin(app: &mut App) -> benilla_ui::script::GuildCheckLive {
        let mut state = bevy::ecs::system::SystemState::<UnitLive>::new(app.world_mut());
        state
            .get(app.world())
            .unit_in_my_guild("Twin", Err(()))
            .unwrap()
    }

    /// We stand at 2.5e9 (`0x52006a`), so anyone else of our name wins.
    #[test]
    fn guild_scan_prefers_another_player_to_our_own_name() {
        let mut app = guild_namesakes((HEALTH, 100));
        app.world_mut()
            .resource_mut::<NameCache>()
            .insert_player(ME, "Twin".into(), None);
        app.update();
        assert!(holds(&mut app, r#"UnitIsInMyGuild("Twin") == 1"#));
        assert_eq!(
            scan_twin(&mut app),
            benilla_ui::script::GuildCheckLive::Matched(false)
        );
    }

    /// A party member out of view has our distance and comes first (`0x520331`), and only a smaller one
    /// replaces it (`0x520151`): no player is held for it, so the roster answers.
    #[test]
    fn guild_scan_keeps_an_unheld_party_match_tied_with_self() {
        let mut app = guild_app();
        for guid in [ME, A] {
            app.world_mut()
                .resource_mut::<NameCache>()
                .insert_player(guid, "Twin".into(), None);
        }
        assert_eq!(
            scan_twin(&mut app),
            benilla_ui::script::GuildCheckLive::Matched(true)
        );
        app.world_mut().resource_mut::<GroupState>().apply_list(
            0,
            0,
            vec![group_entry(A)],
            ME,
            None,
            Some(ME),
        );
        app.update();
        assert_eq!(
            scan_twin(&mut app),
            benilla_ui::script::GuildCheckLive::RosterName(None)
        );
    }

    /// A `-` in the argument compares `Name-Realm`, whole (`0x5202a5`, `0x52012d`).
    #[test]
    fn guild_scan_compares_the_realm_only_for_dashed_names() {
        let mut app = guild_namesakes((HEALTH, 100));
        app.world_mut()
            .resource_mut::<NameCache>()
            .set_player_realm(B, "Icecrown".into());
        app.update();
        assert!(holds(&mut app, r#"UnitIsInMyGuild("tWIN") == nil"#));
        assert!(holds(&mut app, r#"UnitIsInMyGuild("tWIN-ICECROWN") == 1"#));
        assert!(holds(&mut app, r#"UnitIsInMyGuild("Twin-Ice") == nil"#));
        app.world_mut()
            .resource_mut::<NameCache>()
            .insert_player(A, "Other".into(), None);
        app.update();
        assert!(holds(&mut app, r#"UnitIsInMyGuild("tWIN") == 1"#));
    }

    /// `UnitIsInMyGuild` (`0x60c550`):
    /// - living assistable guildmate in view by name (off roster) → 1;
    /// - dead guildmate by token (fails mode 3) → falls back to roster by unit's name;
    /// - out-of-range party member by token → falls back to roster by cached name;
    /// - creature token → fails player typemask, falls back to roster → nil;
    /// - living stranger (different guild) → guild-id compare returns nil with no roster fallback;
    /// - empty argument → the target (`0x60b029`), and nil with none.
    #[test]
    fn unit_is_in_my_guild_matches_12340_player_scan_and_roster_fallback() {
        const ME: u64 = 0x10;
        const MATE_ALIVE: u64 = 0x11;
        const MATE_DEAD: u64 = 0x12;
        const MATE_FAR: u64 = 0x13;
        const STRANGER: u64 = 0x14;
        const WOLF: u64 = 0xF130_0000_0100_0001;
        const GUILD_ID: u16 = benilla_protocol::field::FIELD_PLAYER_GUILDID;
        const FACTION: u16 = benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
        let human = crate::target::HUMAN_WARRIOR;

        let mut app = guild_app();
        let mate_e = spawn(
            &mut app,
            MATE_ALIVE,
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x19),
                (HEALTH, 100),
                (MAXHEALTH, 100),
                (FACTION, human),
                (GUILD_ID, 42),
            ])),
        );
        let dead_e = spawn(
            &mut app,
            MATE_DEAD,
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x19),
                (HEALTH, 0),
                (MAXHEALTH, 100),
                (FACTION, human),
                (GUILD_ID, 42),
            ])),
        );
        let stranger_e = spawn(
            &mut app,
            STRANGER,
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x19),
                (HEALTH, 100),
                (MAXHEALTH, 100),
                (FACTION, human),
                (GUILD_ID, 99),
            ])),
        );
        let wolf_e = spawn(
            &mut app,
            WOLF,
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x9),
                (HEALTH, 100),
                (MAXHEALTH, 100),
            ])),
        );

        {
            let mut names = app.world_mut().resource_mut::<NameCache>();
            names.insert_player(MATE_ALIVE, "VisibleMate".into(), None);
            names.insert_player(MATE_DEAD, "DeadMate".into(), None);
            names.insert_player(MATE_FAR, "FarMate".into(), None);
            names.insert_player(STRANGER, "Stranger".into(), None);
        }
        // Party slot 1 is out-of-range FarMate.
        let mut group = GroupState::default();
        group.apply_list(0, 0, vec![group_entry(MATE_FAR)], ME, None, Some(ME));
        app.insert_resource(group);

        // Roster holds DeadMate and FarMate (and even Stranger, to prove held living guild-id
        // mismatch does not fall back to roster), NOT VisibleMate.
        {
            let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
            script.set_guild(benilla_ui::script::GuildState {
                members: ["DeadMate", "FarMate", "Stranger"]
                    .into_iter()
                    .map(|n| benilla_ui::script::GuildMember {
                        name: n.into(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            });
        }
        app.update();

        // 1. Living guildmate in view by name, off the roster → 1.
        assert!(holds(&mut app, r#"UnitIsInMyGuild("VisibleMate") == 1"#));
        // No target: the empty argument names nobody and matches no roster row.
        assert!(holds(&mut app, r#"UnitIsInMyGuild("") == nil"#));
        app.insert_resource(Selection {
            target: Some(mate_e),
            guid: Some(MATE_ALIVE),
            ..Default::default()
        });
        app.update();
        assert!(holds(&mut app, r#"UnitIsInMyGuild("") == 1"#));
        // 2. Dead guildmate by token → mode 3 fails, falls back to roster by name → 1.
        app.insert_resource(Selection {
            target: Some(dead_e),
            guid: Some(MATE_DEAD),
            ..Default::default()
        });
        app.update();
        assert!(holds(&mut app, r#"UnitIsInMyGuild("target") == 1"#));
        assert!(holds(&mut app, r#"UnitIsInMyGuild("") == 1"#));
        // 3. Out-of-range party member by token → cached name on roster → 1.
        assert!(holds(&mut app, r#"UnitIsInMyGuild("party1") == 1"#));
        // 4. Creature token → nil.
        app.insert_resource(Selection {
            target: Some(wolf_e),
            guid: Some(WOLF),
            ..Default::default()
        });
        app.update();
        assert!(holds(&mut app, r#"UnitIsInMyGuild("target") == nil"#));
        assert!(holds(&mut app, r#"UnitIsInMyGuild("") == nil"#));
        // 5. Living stranger (different guild) → nil even if name appears on roster.
        app.insert_resource(Selection {
            target: Some(stranger_e),
            guid: Some(STRANGER),
            ..Default::default()
        });
        app.update();
        assert!(holds(&mut app, r#"UnitIsInMyGuild("target") == nil"#));
        assert!(holds(&mut app, r#"UnitIsInMyGuild("") == nil"#));
        assert!(holds(&mut app, r#"UnitIsInMyGuild("Stranger") == nil"#));
    }

    /// `IsReferAFriendLinked` (`0x6d7590`) reads the group remote stats record's bit `0x100` for
    /// an unheld member, and `CanSummonFriend` (`0x6d7630`) gates unheld members on online (`& 1`)
    /// and record level `< 61`.
    #[test]
    fn is_raf_and_can_summon_friend_read_unheld_group_record() {
        const ME: u64 = 0x10;
        const UNHELD_MATE: u64 = 0x20;
        let mut app = bare_app();
        let me = spawn(
            &mut app,
            ME,
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, 0x19),
                (LEVEL, 50),
            ])),
        );
        app.world_mut().entity_mut(me).insert(SelfPlayer);
        app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));

        let set_stats = |app: &mut App, status: u16, level: u16| {
            let mut group = GroupState::default();
            group.apply_list(0, 0, vec![group_entry(UNHELD_MATE)], ME, None, Some(ME));
            group.stats.insert(
                UNHELD_MATE,
                benilla_protocol::messages::PartyMemberStatsInfo {
                    status: Some(status),
                    level: Some(level),
                    ..Default::default()
                },
            );
            app.insert_resource(group);
            app.update();
        };

        // Unheld member online + RAF bit 0x100, level 55 → linked & summonable.
        set_stats(&mut app, 0x101, 55);
        assert!(holds(&mut app, r#"IsReferAFriendLinked("party1") == 1"#));
        assert!(holds(&mut app, r#"CanSummonFriend("party1") == 1"#));

        // Offline (bit 0 clear) with RAF bit 0x100 → still linked, cannot summon (code 13).
        set_stats(&mut app, 0x100, 55);
        assert!(holds(&mut app, r#"IsReferAFriendLinked("party1") == 1"#));
        assert!(holds(&mut app, r#"CanSummonFriend("party1") == nil"#));

        // Online + RAF bit 0x100, level 61 → linked, cannot summon (code 10).
        set_stats(&mut app, 0x101, 61);
        assert!(holds(&mut app, r#"IsReferAFriendLinked("party1") == 1"#));
        assert!(holds(&mut app, r#"CanSummonFriend("party1") == nil"#));

        // Online without RAF bit → not linked.
        set_stats(&mut app, 0x001, 55);
        assert!(holds(&mut app, r#"IsReferAFriendLinked("party1") == nil"#));
    }

    const GUID: u16 = benilla_protocol::field::FIELD_OBJECT_GUID;
    const TEMPLATE: u16 = benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
    const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
    const BYTES_2: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_2;
    const PVP: u32 = 0x1 << 8;
    const FFA: u32 = 0x4 << 8;
    const SANCTUARY: u32 = 0x8 << 8;
    const HUMAN: u32 = 1;
    const ORC: u32 = 2;
    const MONSTER: u32 = 14;
    /// Friendly toward players, who are only neutral toward it.
    const GREETER: u32 = 35;
    /// Hostile toward players, who are friendly toward it.
    const TURNCOAT: u32 = 36;

    /// Make the held unit `guid` a player (`UNIT_FIELD_FLAGS` bit 3) or a creature of `template`,
    /// with `byte2` in `UNIT_FIELD_BYTES_2`.
    fn side(app: &mut App, guid: u64, template: u32, byte2: u32) {
        let (kind, flags) = match template {
            HUMAN | ORC => (0x19, 0x8),
            _ => (0x09, 0),
        };
        let store = ObjectStore(ObjectFields::from_pairs(&[
            (GUID, guid as u32),
            (GUID + 1, (guid >> 32) as u32),
            (OBJECT_TYPE, kind),
            (TEMPLATE, template),
            (FLAGS, flags),
            (BYTES_2, byte2),
            (HEALTH, 100),
        ]));
        let e = app.world().resource::<GuidIndex>().0[&guid];
        app.world_mut().entity_mut(e).insert(store);
    }

    /// [`app`] with us a human, party1 (`A`) a human and the target (`B`) an orc.
    fn sides() -> App {
        use benilla_formats::{FactionCatalog, FactionTemplate};
        let template = |faction, group_mask, friend_group_mask, enemy_group_mask| FactionTemplate {
            faction,
            group_mask,
            friend_group_mask,
            enemy_group_mask,
            enemies: [0; 4],
            friends: [0; 4],
        };
        let mut app = app();
        app.insert_resource(Factions::from_catalog(FactionCatalog::from_rows(
            [
                (HUMAN, template(1, 3, 2, 12)),
                (ORC, template(2, 5, 4, 10)),
                (MONSTER, template(14, 8, 0, 1)),
                (GREETER, template(35, 0, 1, 0)),
                (TURNCOAT, template(36, 2, 0, 1)),
            ]
            .into(),
            Default::default(),
        )));
        let b = app.world().resource::<GuidIndex>().0[&B];
        app.insert_resource(Selection {
            target: Some(b),
            guid: Some(B),
            ..Default::default()
        });
        side(&mut app, ME, HUMAN, 0);
        side(&mut app, A, HUMAN, 0);
        side(&mut app, B, ORC, PVP);
        app.update();
        app
    }

    /// `verb(a, b)` then `verb(b, a)`.
    fn both_ways(app: &mut App, verb: &str, a: &str, b: &str) -> (bool, bool) {
        (
            holds(app, &format!("{verb}({a:?}, {b:?}) == 1")),
            holds(app, &format!("{verb}({b:?}, {a:?}) == 1")),
        )
    }

    /// `0x729740` asks the first unit about the second: the target's PvP bit (`0x7299b5`), the
    /// sanctuary bit of either side, both sides' free-for-all bit (`0x7299d9`).
    #[test]
    fn can_attack_asks_the_first_unit_about_the_second() {
        let mut app = sides();
        let mut check = |mine: u32, theirs: u32| {
            side(&mut app, ME, HUMAN, mine);
            side(&mut app, B, ORC, theirs);
            both_ways(&mut app, "UnitCanAttack", "player", "target")
        };
        assert_eq!(check(0, PVP), (true, false), "only they are flagged");
        assert_eq!(check(PVP, 0), (false, true), "only we are flagged");
        assert_eq!(check(PVP, PVP), (true, true));
        assert_eq!(check(0, 0), (false, false));
        assert_eq!(check(PVP, PVP | SANCTUARY), (false, false));
        assert_eq!(check(PVP | SANCTUARY, PVP), (false, false));
        assert_eq!(check(FFA, FFA), (true, true));
        assert_eq!(check(FFA, 0), (false, false));
    }

    /// A creature against us both ways, then pairs without us: each runs the check as that pair.
    #[test]
    fn can_attack_takes_any_two_held_units() {
        let mut app = sides();
        side(&mut app, B, TURNCOAT, 0);
        assert_eq!(
            both_ways(&mut app, "UnitCanAttack", "player", "target"),
            (false, true),
            "only it is hostile"
        );
        side(&mut app, B, MONSTER, 0);
        assert_eq!(
            both_ways(&mut app, "UnitCanAttack", "player", "target"),
            (true, true)
        );
        side(&mut app, B, ORC, PVP);
        assert_eq!(
            both_ways(&mut app, "UnitCanAttack", "party1", "target"),
            (true, false)
        );
        side(&mut app, A, MONSTER, 0);
        side(&mut app, B, MONSTER, 0);
        assert_eq!(
            both_ways(&mut app, "UnitCanAttack", "party1", "target"),
            (false, false),
            "two creatures of one faction, each of which we could attack"
        );
        // A token naming nobody answers nil (`0x60d77b`).
        assert!(holds(
            &mut app,
            r#"UnitCanAttack("player", "focus") == nil"#
        ));
        assert!(holds(
            &mut app,
            r#"UnitCanAttack("focus", "target") == nil"#
        ));
        assert!(holds(
            &mut app,
            r#"UnitCanAssist("focus", "player") == nil"#
        ));
    }

    /// `0x7293d0` takes its direction from the arguments too: an unflagged friendly creature may
    /// assist us, and we may not assist it.
    #[test]
    fn can_assist_asks_the_first_unit_about_the_second() {
        let mut app = sides();
        side(&mut app, B, GREETER, 0);
        side(&mut app, ME, HUMAN, 0);
        // We are only neutral toward it; it is friendly toward us, and an uncontrolled actor
        // passes.
        assert_eq!(
            both_ways(&mut app, "UnitCanAssist", "player", "target"),
            (false, true)
        );
        assert_eq!(
            both_ways(&mut app, "UnitCanAssist", "player", "party1"),
            (true, true)
        );
    }

    /// A reputation faction: we ask the at-war bit, it asks our standing (`0x7251c0`).
    #[test]
    fn a_reputation_faction_attacks_by_standing_and_we_by_war() {
        let dir = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::Chain::open(&dir).expect("open chain");
        let (factions, stormwind, reputations) =
            crate::target::stormwind_fixture(&mut chain, -6000);
        let mut app = sides();
        app.insert_resource(factions).insert_resource(reputations);
        side(&mut app, ME, HUMAN, 0);
        side(&mut app, B, stormwind, 0);
        assert_eq!(
            both_ways(&mut app, "UnitCanAttack", "player", "target"),
            (false, true)
        );
    }

    /// The stock tooltip colour (`GameTooltip.lua:7`): yellow for a flagged enemy while we are
    /// unflagged, red once both are.
    #[test]
    fn the_stock_tooltip_colours_a_flagged_enemy_yellow_until_we_are_flagged() {
        let dir = benilla_formats::wow_data_or_skip!();
        let lua = benilla_formats::Chain::open(&dir)
            .expect("open chain")
            .read_file("Interface\\FrameXML\\GameTooltip.lua")
            .expect("GameTooltip.lua");
        let lua = String::from_utf8_lossy(&lua).into_owned();
        let mut app = sides();
        // The colour table is `ReputationFrame.lua`'s; each row here answers its own index in `r`:
        // 2 is the stock red, 4 the stock yellow.
        let rows = "FACTION_BAR_COLORS = {} for i = 1, 8 do FACTION_BAR_COLORS[i] = { r = i } end";
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.run(&lua).expect("GameTooltip.lua");
            s.run(rows).expect("the colour rows");
        });
        let colour =
            |app: &mut App| -> i64 { eval(app, r#"return (GameTooltip_UnitColor("target"))"#) };
        assert_eq!(colour(&mut app), 4);
        side(&mut app, ME, HUMAN, PVP);
        assert_eq!(colour(&mut app), 2);
    }
}
