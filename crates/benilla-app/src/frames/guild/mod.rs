//! The guild session: 12340's engine-side guild state and the guild cache. The
//! roster handler writes the rank table, the MOTD, the info text and the sorted roster; the verbs
//! read them at the call through [`live::GuildLive`], and each event fires at its handler's or its
//! verb's step. The roster carries no guild or rank names: those come only from
//! `SMSG_GUILD_QUERY_RESPONSE`, cached by guild id and filled lazily, as in the reference.

use benilla_formats::GuildEmblem;
use benilla_protocol::messages::{
    guild_event, GuildCommandResult, GuildEventNotice, GuildInfo, GuildQueryResponse, GuildRoster,
    GuildRosterMember, GUILD_RANKS_MAX_COUNT,
};
use benilla_protocol::ObjectFields;
use benilla_ui::script::{GuildRank, ScriptValue, UnitGuild, GUILD_RANK_SLOTS};
use bevy::prelude::*;

use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore, SelfPlayer};
use benilla_session::query_cache::QueryCache;

mod event_log;
pub(crate) mod live;
pub(crate) mod request;

use benilla_ui::frames::guild::sort::{SortField, SortStack};
pub(crate) use event_log::name_callback as event_log_callback;

/// `GuildRoster()`'s silence after a request: the reference's 10 000 ms (`0x5ca9b0`).
const ROSTER_REQUEST_THROTTLE_SECS: f64 = 10.0;

/// One guild's identity, from `SMSG_GUILD_QUERY_RESPONSE`.
#[derive(Clone, Debug, Default)]
struct Identity {
    /// Empty means no such guild, as the reference reads it (cache insert or remove); cached as a
    /// negative so the query is not re-sent.
    name: String,
    /// The ten rank names, index 0 = guild master; empty past the guild's real rank count.
    rank_names: [String; GUILD_RANKS_MAX_COUNT],
    /// The tabard's five emblem indices for the body composite: the reference reads this record
    /// from its character compositor as well as from `GetGuildInfo`.
    emblem: GuildEmblem,
}

impl Identity {
    /// The name of rank `index`, or `""`. Deviation: bounded at the ten slots, because the
    /// reference's read runs past its array.
    fn rank_name(&self, index: u32) -> &str {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.rank_names.get(i))
            .map(String::as_str)
            .unwrap_or_default()
    }

    fn exists(&self) -> bool {
        !self.name.is_empty()
    }
}

/// The `guildMemberNotify` CVar, Guild Member Alert on the Chat options page. Off by default: its
/// register site pushes `"0"`. Kept apart from [`GuildState`], which is cleared on disconnect.
#[derive(Resource, Default)]
pub(crate) struct GuildMemberNotify(pub(crate) bool);

/// 12340's guild state: written by the roster and permissions handlers, the
/// guild events and the verbs' steps, read by the verbs at the call; reset at session end, as game
/// init (`0x5cd0b0`) resets it.
#[derive(Resource)]
pub(crate) struct GuildState {
    /// `[0xc22868]`, scrubbed to 129 characters.
    motd: String,
    /// `[0xc22090]`, scrubbed to 501 characters.
    info_text: String,
    /// `[0xc22ab8]`: set by the roster alone.
    rank_count: u32,
    /// The rank table (`0xc21e60`); the roster zeroes the records past its count.
    ranks: [GuildRank; GUILD_RANK_SLOTS],
    /// The roster (`0xc22ad8`), in the order the last sort left it.
    members: Vec<GuildRosterMember>,
    /// `[0xc22ab4]`.
    online: u32,
    /// The show-offline word (`0xc22abc`), which the `guildShowOffline` CVar's callback writes:
    /// 0 at game init, then the CVar's value when the in-game UI's init registers it
    /// ([`show_offline_from_cvar`]).
    show_offline: bool,
    /// The sort chain (`0xc22a70`).
    sort: SortStack,
    /// The selected member's guid (`0xc22ac0`), 0 for none.
    selection: u64,
    /// `GuildRoster()`'s throttle (`0xc22ac8`): real-time seconds before which it is swallowed,
    /// 0 allowed.
    next_query_at: f64,
}

impl Default for GuildState {
    fn default() -> Self {
        Self {
            motd: String::new(),
            info_text: String::new(),
            rank_count: 0,
            ranks: [GuildRank::default(); GUILD_RANK_SLOTS],
            members: Vec::new(),
            online: 0,
            show_offline: false,
            sort: SortStack::default(),
            selection: 0,
            next_query_at: 0.0,
        }
    }
}

/// A guild-cache record's callbacks the verbs and watches left, in the order they were linked: the
/// record's answer runs them in that order, and only on success (`0x6359e0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordWait {
    /// The roster callback (`0x5cc990`): a bare `GUILD_ROSTER_UPDATE`.
    Roster,
    /// The guild timestamp watch's callback (`0x6e1b90`): each visible player in the guild runs
    /// its guild change (`0x6e1b40` -> `0x6df7a0`).
    Stamp,
    /// The unit tooltip's callback (`0x61ddd0`): the tooltip with this frame id builds its unit
    /// again.
    Tooltip(u32),
}

/// The callbacks waiting on guild-cache records, by guild id, in link order.
#[derive(Resource, Default)]
pub(crate) struct GuildWaits(Vec<(u32, RecordWait)>);

impl GuildWaits {
    /// Link `wait` to `guild_id`'s record, with no de-duplication (`0x5cca18`: the flag 0).
    pub(crate) fn link(&mut self, guild_id: u32, wait: RecordWait) {
        self.0.push((guild_id, wait));
    }

    /// `guild_id`'s callbacks, taken in link order.
    fn take(&mut self, guild_id: u32) -> Vec<RecordWait> {
        let mut taken = Vec::new();
        self.0.retain(|&(g, w)| {
            if g == guild_id {
                taken.push(w);
                false
            } else {
                true
            }
        });
        taken
    }

    /// How many callbacks wait on `guild_id`'s record.
    #[cfg(test)]
    pub(crate) fn waiting(&self, guild_id: u32) -> usize {
        self.0.iter().filter(|(g, _)| *g == guild_id).count()
    }
}

/// The guild cache (`0xc5d9c0`): each guild's record by id, asked once, negatives included; keyed by id because `PLAYER_GUILDID` is public, so any visible player's guild is nameable ([`unit_guild`]). Apart from [`GuildState`], as 12340 keeps it apart from the roster, so the verbs read it at the call.
#[derive(Resource, Default)]
pub(crate) struct GuildCache {
    identities: QueryCache<u32, Identity>,
    /// Bumped when an identity lands or is evicted, never by an ask; the unit feeds watch it.
    generation: u64,
    /// Each guild's last seen timestamp, the watch's table (`0xc9eb5c`).
    stamps: Vec<(u32, u32)>,
}

impl benilla_session::query_cache::AskOnce for GuildCache {
    fn clear_pending(&mut self) {
        self.identities.clear_pending();
    }
}

impl GuildCache {
    /// Send `CMSG_GUILD_QUERY` for a guild we hold nothing for, a negative counting as held.
    fn request(&self, guild_id: u32, commands: &NetCommands) {
        if guild_id != 0 {
            self.identities.get_or_ask(guild_id, || {
                let _ = commands.0.send(ClientCommand::GuildQuery { guild_id });
            });
        }
    }

    /// A guild's identity if we hold a real one; `None` while in flight and for no such guild.
    fn identity(&self, guild_id: u32) -> Option<&Identity> {
        self.identities.get(guild_id).filter(|i| i.exists())
    }

    /// The read that also asks: `None` on a miss, which sends the query, as the reference's
    /// `GetGuildRosterInfo` answers nil and queries inline.
    fn resolve(&self, guild_id: u32, commands: &NetCommands) -> Option<&Identity> {
        self.request(guild_id, commands);
        self.identity(guild_id)
    }

    /// A guild's designed crest read with no ask; `None` for guild 0, no record or an undesigned crest.
    pub(crate) fn cached_emblem(&self, guild_id: u32) -> Option<GuildEmblem> {
        let emblem = self.identity(guild_id)?.emblem;
        emblem.is_designed().then_some(emblem)
    }

    /// The landed-identity counter the unit feeds watch.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// A guild's record read with no ask, as `CanSaveTabardNow`, the seed and the save read it (`0x6de20c`; a miss with no callback asks nothing, `0x67d95d`): its five tabard fields, `-1`s when undesigned; `None` for guild 0 (`0x67d93c`) or no record.
    pub(crate) fn emblem_record(&self, guild_id: u32) -> Option<[i32; 5]> {
        if guild_id == 0 {
            return None;
        }
        let e = &self.identity(guild_id)?.emblem;
        Some([
            e.emblem_style,
            e.emblem_color,
            e.border_style,
            e.border_color,
            e.background_color,
        ])
    }

    /// A guild's record dropped with no ask (`0x67a5f0`); whether one was held. A pending one runs its callbacks unfound (`0x67a61f` -> `0x67a533`), which every guild callback skips, so they go.
    pub(crate) fn evict(&mut self, guild_id: u32, waits: Option<&mut GuildWaits>) -> bool {
        if let Some(waits) = waits {
            waits.take(guild_id);
        }
        let evicted = self.identities.evict(guild_id);
        if evicted {
            self.generation = self.generation.wrapping_add(1);
        }
        evicted
    }

    /// [`Self::insert`] for another module's tests: a guild's record as if it had answered.
    #[cfg(test)]
    pub(crate) fn answer_for_tests(&mut self, response: &GuildQueryResponse) {
        self.insert(response);
    }

    /// `SMSG_GUILD_QUERY_RESPONSE`'s record, an empty name as a negative.
    fn insert(&mut self, response: &GuildQueryResponse) {
        self.identities.insert(
            response.guild_id,
            Some(Identity {
                name: response.name.clone(),
                rank_names: response.rank_names.clone(),
                emblem: GuildEmblem {
                    emblem_style: response.emblem_style,
                    emblem_color: response.emblem_color,
                    border_style: response.border_style,
                    border_color: response.border_color,
                    background_color: response.background_color,
                },
            }),
        );
        self.generation = self.generation.wrapping_add(1);
    }

    /// The record lookup with a callback (`0x67d930`): whether `guild_id`'s record is held; a miss
    /// asks and links `wait`. Guild 0 and an answered negative have no record and link nothing.
    pub(crate) fn record_or_wait(
        &self,
        guild_id: u32,
        wait: RecordWait,
        waits: &mut GuildWaits,
        commands: &NetCommands,
    ) -> bool {
        if guild_id == 0 {
            return false;
        }
        if self.identity(guild_id).is_some() {
            return true;
        }
        if self.identities.answered(guild_id) {
            return false;
        }
        self.request(guild_id, commands);
        waits.link(guild_id, wait);
        false
    }

    /// Our guild's record's rank name, peeked; `""` with none.
    fn rank_name(&self, guild_id: u32, rank: u32) -> &str {
        self.identity(guild_id)
            .map(|i| i.rank_name(rank))
            .unwrap_or_default()
    }
}

/// The guild timestamp's watch (`0x6e1c60`): a stamp already held for the guild does nothing (`0x6e1ccc`); else it is stored, the record dropped and asked again with the walk's callback (`0x6e1d47`, `0x6e1d5f`).
pub(crate) fn stamp_changed(world: &mut World, guild_id: u32, stamp: u32, net: &NetCommands) {
    let Some(mut cache) = world.remove_resource::<GuildCache>() else {
        return;
    };
    let mut waits = world.remove_resource::<GuildWaits>().unwrap_or_default();
    match cache.stamps.iter_mut().find(|(g, _)| *g == guild_id) {
        Some((_, held)) if *held == stamp => {}
        found => {
            match found {
                Some((_, held)) => *held = stamp,
                None => cache.stamps.push((guild_id, stamp)),
            }
            cache.evict(guild_id, Some(&mut waits));
            cache.record_or_wait(guild_id, RecordWait::Stamp, &mut waits, net);
        }
    }
    world.insert_resource(cache);
    world.insert_resource(waits);
}

/// The active player's guild fields off its descriptor, `None` with no player object.
pub(crate) fn own_guild(store: Option<&ObjectStore>) -> Option<(u32, u32)> {
    store.map(|s| (s.0.player_guild_id(), s.0.player_guild_rank()))
}

impl GuildState {
    /// The zone and class names the sort reads (`0x5ca490`): the area's DBC name and the class's,
    /// `""` without a row.
    fn sort_members(&mut self, areas: Option<&benilla_formats::AreaTableCatalog>) {
        let show_offline = self.show_offline;
        self.sort.order(
            &mut self.members,
            show_offline,
            |zone| {
                areas
                    .and_then(|a| a.name(zone))
                    .unwrap_or_default()
                    .to_string()
            },
            |class| {
                crate::runtime::locale_names::class_names(class)
                    .map(|(name, _)| name.to_string())
                    .unwrap_or_default()
            },
        );
    }

    /// `SMSG_GUILD_ROSTER` (`0x5cc5d0`): the MOTD and info text scrubbed, the rank count and table
    /// (zeroed past the count), every member with its notes scrubbed, the online count, then the
    /// sort. Deviation: ranks past the ten records are dropped, where 12340 writes past its table.
    fn apply_roster(
        &mut self,
        roster: GuildRoster,
        areas: Option<&benilla_formats::AreaTableCatalog>,
    ) {
        use benilla_ui::script::scrub_text;
        self.motd = scrub_text(&roster.motd, 129, 516, true);
        self.info_text = scrub_text(&roster.info, 501, 2004, false);
        self.rank_count = roster.rank_rights.len() as u32;
        for (i, slot) in self.ranks.iter_mut().enumerate() {
            *slot = match roster.rank_rights.get(i) {
                Some(&rights) => {
                    let bank = roster.rank_bank.get(i).copied().unwrap_or_default();
                    GuildRank {
                        rights,
                        money_per_day: bank.gold_per_day,
                        tabs: bank.tabs,
                    }
                }
                None => GuildRank::default(),
            };
        }
        self.members = roster.members;
        for m in &mut self.members {
            m.public_note = scrub_text(&m.public_note, 32, 128, true);
            m.officer_note = scrub_text(&m.officer_note, 32, 128, true);
            if m.is_online() {
                m.last_online_days = 0.0;
            }
        }
        self.online = self.members.iter().filter(|m| m.is_online()).count() as u32;
        self.sort_members(areas);
    }

    /// `MSG_GUILD_PERMISSIONS` (`0x5cb9f0`): one rank's rights, daily gold and tabs, the rank
    /// count left alone. Deviation: a rank past the ten records writes nothing, where 12340 writes
    /// past its table.
    fn apply_permissions(&mut self, p: &benilla_protocol::messages::GuildPermissions) {
        if let Some(slot) = usize::try_from(p.rank)
            .ok()
            .and_then(|r| self.ranks.get_mut(r))
        {
            *slot = GuildRank {
                rights: p.rights,
                money_per_day: p.bank.gold_per_day,
                tabs: p.bank.tabs,
            };
        }
    }

    /// The show-offline word set (`0x5ca870`): an unchanged word does nothing; a moved one over a
    /// roster with members re-sorts it and owes the event (`0x5ca89a`, `0x5ca8a6`).
    fn set_show_offline(
        &mut self,
        on: bool,
        areas: Option<&benilla_formats::AreaTableCatalog>,
    ) -> bool {
        if self.show_offline == on {
            return false;
        }
        self.show_offline = on;
        if self.members.is_empty() {
            return false;
        }
        self.sort_members(areas);
        true
    }

    /// `SortGuildRoster`'s step (`0x5ca8b0`): the column promoted on the chain, then the sort.
    fn sort_by(&mut self, column: u8, areas: Option<&benilla_formats::AreaTableCatalog>) {
        self.sort.select(SortField::from_column(column));
        self.sort_members(areas);
    }

    /// `SetGuildRosterSelection`'s store (`0x5caf40`): row `index`'s guid, 0 past the count.
    fn select(&mut self, index: u32) {
        self.selection = self.members.get(index as usize).map_or(0, |m| m.guid);
    }

    /// The selected member's row, 1-based, 0 for none or one no longer listed (`0x5ca950`).
    fn selected_row(&self) -> u32 {
        if self.selection == 0 {
            return 0;
        }
        self.members
            .iter()
            .position(|m| m.guid == self.selection)
            .map_or(0, |i| i as u32 + 1)
    }

    /// `GuildRoster()`'s send (`0x5ca9b0`): swallowed while the throttle holds, else sent and the
    /// throttle set 10 s on.
    fn query_roster(&mut self, now: f64, commands: &NetCommands) {
        if self.next_query_at != 0.0 && now < self.next_query_at {
            return;
        }
        let _ = commands.0.send(ClientCommand::GuildRosterRequest);
        self.next_query_at = now + ROSTER_REQUEST_THROTTLE_SECS;
    }

    /// `SMSG_INVALIDATE_PLAYER` (`0x635400`): a member's guid re-asks the roster at once and
    /// restarts the `GuildRoster()` throttle (`0x5caaf0`).
    fn invalidate_member(&mut self, guid: u64, now: f64, commands: &NetCommands) {
        if self.members.iter().any(|m| m.guid == guid) {
            self.next_query_at = now + ROSTER_REQUEST_THROTTLE_SECS;
            let _ = commands.0.send(ClientCommand::GuildRosterRequest);
        }
    }

    /// Rank `rank`'s bank tab `tab`: rights and daily withdrawals, 0s past the six tabs or the
    /// table (`0x5a41c0`, `0x5a41f0`).
    pub(crate) fn rank_tab(&self, rank: u32, tab: u8) -> (u32, u32) {
        self.ranks
            .get(rank as usize)
            .and_then(|r| r.tabs.get(usize::from(tab)))
            .copied()
            .unwrap_or((0, 0))
    }

    /// Give rank `rank` `rights` and `withdrawals` on bank tab `tab`, as a permissions answer does.
    #[cfg(test)]
    pub(crate) fn set_rank_tab(&mut self, rank: u32, tab: usize, rights: u32, withdrawals: u32) {
        self.ranks[rank as usize].tabs[tab] = (rights, withdrawals);
    }
}

/// The permission asks (`0x5caa40`): `MSG_GUILD_PERMISSIONS`, then `MSG_GUILD_BANK_MONEY_WITHDRAWN`.
pub(crate) fn query_permissions(commands: &NetCommands) {
    let _ = commands.0.send(ClientCommand::GuildPermissionsRequest);
    let _ = commands
        .0
        .send(ClientCommand::GuildBankMoneyWithdrawnRequest);
}

/// The stale-roster update (`0x5ca0f0` with arg1 = 1): the throttle cleared, then
/// `GUILD_ROSTER_UPDATE` with 1, in turn with the handler's other steps.
fn update_roster(ui: &mut UiEvents) {
    ui.world(|world| {
        if let Some(mut guild) = world.get_resource_mut::<GuildState>() {
            guild.next_query_at = 0.0;
        }
    });
    ui.fire("GUILD_ROSTER_UPDATE", vec![ScriptValue::Int(1)]);
}

/// The guild change's unit signal (`0x6df7a0` -> `0x6df7d2`): `PLAYER_GUILD_UPDATE` once for each
/// token naming the player, the token as arg1, in turn with the handler's other steps.
pub(crate) fn player_guild_signal(ui: &mut UiEvents, guid: u64) {
    ui.world(move |world| {
        crate::ui_host::script::safe_world::lend(world, |s| {
            s.fire_unit_event(guid, "PLAYER_GUILD_UPDATE", Vec::new());
        });
    });
}

/// The world entry's guild step (`0x5cb900`, after `PLAYER_ENTERING_WORLD` and before the
/// calendar's): the info text and MOTD cleared, `MSG_GUILD_PERMISSIONS` alone asked by a player in
/// a guild, and rank 0's twelve tab words set to -1.
pub(crate) fn enter_world(world: &mut World) {
    let in_guild = world
        .query_filtered::<&ObjectStore, With<SelfPlayer>>()
        .iter(world)
        .next()
        .is_some_and(|s| s.0.player_guild_id() != 0);
    if let Some(mut guild) = world.get_resource_mut::<GuildState>() {
        guild.info_text.clear();
        guild.motd.clear();
        guild.ranks[0].tabs = [(u32::MAX, u32::MAX); benilla_ui::script::GUILD_RANK_BANK_TABS];
    }
    if in_guild {
        if let Some(net) = world.get_resource::<NetCommands>() {
            let _ = net.0.send(ClientCommand::GuildPermissionsRequest);
        }
    }
}

/// `GetGuildInfo(unit)`: the unit's public guild fields joined against the identity cache, asking
/// on a miss. `None` for a guildless unit, a creature or an unanswered query, one nil path in the
/// reference.
pub(crate) fn unit_guild(
    fields: &ObjectFields,
    guild: &GuildCache,
    commands: &NetCommands,
) -> Option<UnitGuild> {
    let guild_id = fields.player_guild_id();
    let rank_index = fields.player_guild_rank();
    let identity = guild.resolve(guild_id, commands)?;
    Some(UnitGuild {
        name: identity.name.clone(),
        rank_name: identity.rank_name(rank_index).to_string(),
        rank_index,
    })
}

/// [`unit_guild`] read with no ask, as a getter that is not `GetGuildInfo` reads it.
pub(crate) fn unit_guild_cached(fields: &ObjectFields, guild: &GuildCache) -> Option<UnitGuild> {
    let rank_index = fields.player_guild_rank();
    let identity = guild.identity(fields.player_guild_id())?;
    Some(UnitGuild {
        name: identity.name.clone(),
        rank_name: identity.rank_name(rank_index).to_string(),
        rank_index,
    })
}

/// A unit's guild name alone off its `PLAYER_GUILDID`, asking on a miss (`0x6db6a0`): `None` for no
/// guild or a query in flight. The overhead name stack's guild line (`"\n<%s>"`), shown under
/// `UnitNamePlayerGuild`'s mask bit `0x10`, and `/who`'s local row. [`unit_guild`] without its
/// clones: [`crate::units::nameplates::drive_nameplates`] reads it per frame.
pub(crate) fn unit_guild_name<'a>(
    fields: &ObjectFields,
    guild: &'a GuildCache,
    commands: &NetCommands,
) -> Option<&'a str> {
    guild
        .resolve(fields.player_guild_id(), commands)
        .map(|identity| identity.name.as_str())
}

/// A unit's guild crest for the body composite, off its public `PLAYER_GUILDID`, asking on a miss
/// like [`unit_guild`]. `None` keeps a Guild Tabard's own `Tabard_A_05Default` art, as the
/// reference never enters its install for a guildless wearer, a creature, a query in flight
/// (re-dressed when [`GuildCache::generation`] moves) or an undesigned `-1` crest, which
/// would paint blank.
pub(crate) fn unit_guild_emblem(
    fields: &ObjectFields,
    guild: &GuildCache,
    commands: &NetCommands,
) -> Option<GuildEmblem> {
    guild_emblem(fields.player_guild_id(), guild, commands)
}

/// The same crest for a corpse, off its own `CORPSE_FIELD_GUILD` through the same lookup, with the
/// same `None` cases.
pub(crate) fn corpse_guild_emblem(
    fields: &ObjectFields,
    guild: &GuildCache,
    commands: &NetCommands,
) -> Option<GuildEmblem> {
    guild_emblem(fields.corpse_guild(), guild, commands)
}

fn guild_emblem(guild_id: u32, guild: &GuildCache, commands: &NetCommands) -> Option<GuildEmblem> {
    let emblem = guild.resolve(guild_id, commands)?.emblem;
    emblem.is_designed().then_some(emblem)
}

/// The guild packet handlers: each writes the state and queues its lines and events in 12340's
/// order, which fire at the handler's step.
pub(crate) mod net {
    use super::*;
    use crate::frames::action::signals::SignalSink;
    use crate::frames::social::SocialState;
    use crate::game_world::area::AreaTableRes;
    use benilla_protocol::{SessionEvent, SessionEventKind};
    use benilla_ui::frames::action::errors::UiError;

    use crate::net::NetHandlerApp;

    /// Register the guild handlers, one per kind, plus the session-end listener.
    pub(super) fn register(app: &mut App) {
        use SessionEventKind as K;
        app.net_handler(K::GuildQueryResponse, on_query_response)
            .net_handler(K::GuildRoster, on_roster)
            .net_handler(K::GuildPermissions, on_permissions)
            .net_handler(K::GuildEvent, on_event)
            .net_handler(K::GuildCommandResult, on_command_result)
            .net_handler(K::GuildInvite, on_invite)
            .net_handler(K::GuildDecline, on_decline)
            .net_handler(K::GuildInfo, on_info)
            .net_handler(K::InvalidatePlayer, on_invalidate_player)
            .net_handler(K::Disconnected, on_session_end);
    }

    /// `SMSG_INVALIDATE_PLAYER` (`0x635400`): a guild guid drops that guild's record; a member's
    /// guid re-asks the roster (`0x5caaf0`).
    fn on_invalidate_player(
        In(ev): In<SessionEvent>,
        mut guild: ResMut<GuildState>,
        mut cache: ResMut<GuildCache>,
        mut waits: ResMut<GuildWaits>,
        commands: Res<NetCommands>,
        time: Res<Time<Real>>,
    ) {
        if let SessionEvent::InvalidatePlayer { guid } = ev {
            if benilla_protocol::guid::is_guild(guid) {
                cache.evict(guid as u32, Some(&mut waits));
            } else {
                guild.invalidate_member(guid, time.elapsed_secs_f64(), &commands);
            }
        }
    }

    /// `SMSG_GUILD_QUERY_RESPONSE` (`0x6359e0`): the record added, then its callbacks in link
    /// order, each on success only: the roster's bare `GUILD_ROSTER_UPDATE` (`0x5cc990`), and the
    /// timestamp watch's walk, each visible player in that guild running its guild change
    /// (`0x6e1b90` -> `0x6e1b40` -> `0x6df7a0`).
    fn on_query_response(
        In(ev): In<SessionEvent>,
        mut cache: ResMut<GuildCache>,
        mut waits: ResMut<GuildWaits>,
        players: Query<
            (&ObjectStore, &benilla_session::net::Guid),
            With<benilla_session::net::NetEntity>,
        >,
        mut ui: ResMut<UiEvents>,
    ) {
        let SessionEvent::GuildQueryResponse(response) = ev else {
            return;
        };
        let guild_id = response.guild_id;
        let found = !response.name.is_empty();
        cache.insert(&response);
        let called = waits.take(guild_id);
        if !found {
            return;
        }
        for wait in called {
            match wait {
                RecordWait::Roster => ui.fire("GUILD_ROSTER_UPDATE", Vec::new()),
                RecordWait::Tooltip(id) => ui.write(move |script| script.rebuild_unit_tooltip(id)),
                RecordWait::Stamp => {
                    for (_, guid) in players.iter().filter(|(s, _)| {
                        s.0.object_type() == Some(benilla_protocol::messages::ObjectType::Player)
                            && s.0.player_guild_id() == guild_id
                    }) {
                        ui.fire("TABARD_CANSAVE_CHANGED", Vec::new());
                        player_guild_signal(&mut ui, guid.0);
                    }
                }
            }
        }
    }

    /// `SMSG_GUILD_ROSTER` (`0x5cc5d0`): the roster written and sorted, then a bare
    /// `GUILD_ROSTER_UPDATE` (`0x5cc95f`).
    fn on_roster(
        In(ev): In<SessionEvent>,
        mut guild: ResMut<GuildState>,
        areas: Option<Res<AreaTableRes>>,
        mut ui: ResMut<UiEvents>,
    ) {
        if let SessionEvent::GuildRoster(r) = ev {
            guild.apply_roster(r, areas.as_deref().map(|a| &a.0));
            ui.fire("GUILD_ROSTER_UPDATE", Vec::new());
        }
    }

    /// `MSG_GUILD_PERMISSIONS` (`0x5cb9f0`): nothing with no player object; else the rank's record
    /// and the bank's tab count, then a bare `GUILD_ROSTER_UPDATE` (`0x5cbaca`).
    fn on_permissions(
        In(ev): In<SessionEvent>,
        mut guild: ResMut<GuildState>,
        me: Query<(), With<SelfPlayer>>,
        bank: Option<NonSendMut<crate::frames::guild_bank::GuildBankState>>,
        mut ui: ResMut<UiEvents>,
    ) {
        let SessionEvent::GuildPermissions(p) = ev else {
            return;
        };
        if me.is_empty() {
            return;
        }
        guild.apply_permissions(&p);
        if let Some(mut bank) = bank {
            bank.set_num_tabs(p.num_tabs);
        }
        ui.fire("GUILD_ROSTER_UPDATE", Vec::new());
    }

    /// `SMSG_GUILD_EVENT` (`0x6d92d0`) outside its bank arms, which
    /// [`crate::frames::guild_bank`]'s handler runs. Reads the friends list, the notify CVar and
    /// our player for the sign-on line ([`announce_signon`]), and our guild record for the rank
    /// arms.
    #[allow(clippy::too_many_arguments)]
    fn on_event(
        In(ev): In<SessionEvent>,
        mut cache: ResMut<GuildCache>,
        mut ui: ResMut<UiEvents>,
        social: Res<SocialState>,
        notify: Res<GuildMemberNotify>,
        self_guid: Res<benilla_session::net::SelfGuid>,
        me: Query<&ObjectStore, With<SelfPlayer>>,
        commands: Res<NetCommands>,
    ) {
        let SessionEvent::GuildEvent(notice) = ev else {
            return;
        };
        let announce = announce_signon(&social, &notify, self_guid.0, notice.guid);
        event(
            &mut cache,
            &mut ui,
            announce,
            own_guild(me.iter().next()),
            &commands,
            notice,
        );
    }

    /// `SMSG_GUILD_COMMAND_RESULT` (`0x6cc590`): the result's line, and the stale-roster update
    /// (`0x5ca0f0`) for a successful command 19 or 20 and for result 20 on command 5 (`0x6cc806`).
    fn on_command_result(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
        if let SessionEvent::GuildCommandResult(result) = ev {
            command_result(&mut ui, result);
        }
    }

    /// `SMSG_GUILD_INVITE` (`0x6cc3b0`): `GUILD_INVITE_REQUEST(inviter, guild)` (`0x6cc3e5`), then
    /// the notice line (`0x6cc3fa`).
    fn on_invite(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
        if let SessionEvent::GuildInvite { inviter, guild } = ev {
            ui.fire(
                "GUILD_INVITE_REQUEST",
                vec![
                    ScriptValue::Str(inviter.clone()),
                    ScriptValue::Str(guild.clone()),
                ],
            );
            push_lines(
                &mut *ui,
                [benilla_ui::frames::guild::lines::invite_line(
                    &inviter, &guild,
                )],
            );
        }
    }

    fn on_decline(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
        if let SessionEvent::GuildDecline { name } = ev {
            push_lines(
                &mut *ui,
                [benilla_ui::frames::guild::lines::decline_line(&name)],
            );
        }
    }

    /// `SMSG_GUILD_INFO` (`0x6cc440`), the `/ginfo` answer: `GUILD_NAME_TEMPLATE` then
    /// `GUILD_INFO_TEMPLATE`, each read off the VM and added as a system chat line in the
    /// handler's step.
    fn on_info(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
        if let SessionEvent::GuildInfo(info) = ev {
            ui.world(move |world| ginfo_lines(world, &info));
        }
    }

    /// Reset at session end, as game init resets 12340's (`0x5cd0b0`): the next login may be another
    /// character. The identity cache goes too, as 12340 builds `guildcache` with persistence off
    /// and clears it at world entry (`0x52b7c4`).
    fn on_session_end(
        In(_): In<SessionEvent>,
        mut guild: ResMut<GuildState>,
        mut cache: ResMut<GuildCache>,
        mut waits: ResMut<GuildWaits>,
    ) {
        *guild = GuildState::default();
        *cache = GuildCache::default();
        *waits = GuildWaits::default();
    }

    /// Show the message ids [`lines`] named, each at the display (`0x5216f0`) in the handler's turn.
    fn push_lines(errors: &mut impl SignalSink, lines: impl IntoIterator<Item = UiError>) {
        for line in lines {
            errors.line(line);
        }
    }

    /// `SMSG_GUILD_EVENT`'s arms in 12340's order (`0x6d92d0`).
    pub(crate) fn event(
        cache: &mut GuildCache,
        ui: &mut UiEvents,
        announce: bool,
        me: Option<(u32, u32)>,
        commands: &NetCommands,
        mut notice: GuildEventNotice,
    ) {
        // Every string is cut at its first line break as it is read (`0x6d931b`).
        for p in &mut notice.params {
            let cut = benilla_ui::script::new_line_cut(p.as_bytes());
            p.truncate(cut);
        }
        let param = |i: usize| notice.params.get(i).map(String::as_str).unwrap_or_default();
        match notice.event {
            // `GUILD_MOTD` with the text, before the store (`0x6d9444`), then the store scrubbed
            // (`0x6d9450`) and the stale-roster update (`0x6d9457`); no line.
            guild_event::MOTD => {
                let text = param(0).to_string();
                ui.fire("GUILD_MOTD", vec![ScriptValue::Str(text.clone())]);
                ui.world(move |world| {
                    if let Some(mut guild) = world.get_resource_mut::<GuildState>() {
                        guild.motd = benilla_ui::script::scrub_text(&text, 129, 516, true);
                    }
                });
                update_roster(ui);
            }
            // The rank rename: with a player (`0x6d948c`) and our guild's record held
            // (`0x6d94b7`), the name scrubbed into the record's slot, then the stale-roster update
            // (`0x6d950d`); for our own rank the permission asks (`0x6d9524`), then the open
            // banker's current tab again (`0x6d9543`). Deviation: a rank past the ten slots writes
            // nothing.
            guild_event::UPDATE_RANK_NAME => {
                let Some((guild_id, own_rank)) = me else {
                    return;
                };
                let Some(identity) = cache.identities.get_mut(guild_id).filter(|i| i.exists())
                else {
                    return;
                };
                let rank = benilla_ui::script::sstr_to_int(param(0)) as u32;
                if let Some(slot) = identity.rank_names.get_mut(rank as usize) {
                    *slot = benilla_ui::script::scrub_text(param(1), 16, 64, true);
                    // `GetGuildInfo(unit)` reads the record at the call (`0x5e7760`): the unit
                    // views read it again.
                    cache.generation = cache.generation.wrapping_add(1);
                }
                update_roster(ui);
                if own_rank == rank {
                    let net = NetCommands(commands.0.clone());
                    ui.world(move |world| {
                        query_permissions(&net);
                        if let Some(bank) = world
                            .get_non_send_resource::<crate::frames::guild_bank::GuildBankState>()
                        {
                            bank.query_current_tab(&net);
                        }
                    });
                }
            }
            // The rank count's update (`0x6d95b3`): with a player and our record, only the
            // stale-roster update (`0x5ca0f0`).
            guild_event::UPDATE_ROSTER => {
                let held = me.is_some_and(|(guild_id, _)| cache.identity(guild_id).is_some());
                if held {
                    update_roster(ui);
                }
            }
            // The sign-on pair: the friend lines under their condition, no event (`0x6d9638`,
            // `0x6d96bb`).
            guild_event::SIGNED_ON | guild_event::SIGNED_OFF => {
                push_lines(
                    ui,
                    benilla_ui::frames::guild::lines::event_line(&notice, announce),
                );
            }
            // The bank arms act in the guild bank's handler and return.
            0x0e..=0x13 => {}
            // The disband arm's bank half first (`0x6d9416`, `0x6d9426`), then the shared tail.
            guild_event::DISBANDED => {
                crate::frames::guild_bank::disbanded(ui);
                push_lines(
                    ui,
                    benilla_ui::frames::guild::lines::event_line(&notice, announce),
                );
                update_roster(ui);
            }
            // The shared tail (`0x6d98a4`-`0x6d98f9`): the arm's line, then the stale-roster
            // update (`0x5ca0f0`), for the promotion and demotion, the member arms, the leader
            // arms and the default arm.
            _ => {
                push_lines(
                    ui,
                    benilla_ui::frames::guild::lines::event_line(&notice, announce),
                );
                update_roster(ui);
            }
        }
    }

    /// The sign-on/sign-off line's condition (`0x6d95e5`-`0x6d961c`), each conjunct failing to the
    /// silent exit:
    ///
    /// 1. a local player exists (ours: we know our guid);
    /// 2. `guildMemberNotify` is on;
    /// 3. the subject is not us: the reference compares names, we compare guids;
    /// 4. the subject is not a friend (the friend-slot lookup, not the ignore check), since
    ///    `SMSG_FRIEND_STATUS` prints the same line ungated.
    pub(super) fn announce_signon(
        social: &SocialState,
        notify: &GuildMemberNotify,
        self_guid: Option<u64>,
        subject: Option<u64>,
    ) -> bool {
        if !notify.0 {
            return false; // conjunct 2
        }
        match (self_guid, subject) {
            // conjuncts 3 and 4.
            (Some(me), Some(subject)) => subject != me && !social.is_friend(subject),
            // No local player (conjunct 1) or no guid on the wire: the silent exit.
            _ => false,
        }
    }

    /// `SMSG_GUILD_COMMAND_RESULT`'s line, then its roster update.
    pub(crate) fn command_result(ui: &mut UiEvents, result: GuildCommandResult) {
        use benilla_protocol::messages::{guild_command, guild_command_error};
        push_lines(ui, benilla_ui::frames::guild::lines::command_line(&result));
        let update = match result.result {
            guild_command_error::PLAYER_NO_MORE_IN_GUILD => {
                matches!(result.command, guild_command::UNK19 | guild_command::UNK20)
            }
            guild_command_error::UNK20 => result.command == 0x05,
            _ => false,
        };
        if update {
            update_roster(ui);
        }
    }

    /// `/ginfo`'s two chat lines: each template is read off the VM, so a missing one prints `""`.
    fn ginfo_lines(world: &mut World, info: &GuildInfo) {
        use benilla_ui::strings::Arg;
        let Some(templates) = world
            .get_non_send_resource::<benilla_ui::script::UiScript>()
            .map(|s| {
                (
                    s.engine_text("GUILD_NAME_TEMPLATE"),
                    s.engine_text("GUILD_INFO_TEMPLATE"),
                )
            })
        else {
            return;
        };
        let d = |v: u32| Arg::D(i64::from(v));
        let [month, day, year] = ginfo_date(info.created).map(Arg::D);
        let lines = [
            benilla_ui::strings::fill(&templates.0, &[Arg::S(&info.name)]),
            benilla_ui::strings::fill(
                &templates.1,
                &[
                    month,
                    day,
                    year,
                    d(info.member_count),
                    d(info.account_count),
                ],
            ),
        ];
        for line in lines {
            crate::frames::chat::add_chat_line_now(world, 0, line);
        }
    }

    /// The packed creation date as `GUILD_INFO_TEMPLATE` takes it: month + 1, day + 1, year + 2000
    /// (`0x6cc4ee`-`0x6cc4fb`), an unset field reading -1 first.
    pub(super) fn ginfo_date(created: u32) -> [i64; 3] {
        let t = benilla_ui::script::WowTime::decode(created);
        [t.month + 1, t.month_day + 1, t.year + 2000].map(i64::from)
    }
}

/// The guild windows' session: the engine state, its handlers and the verbs' steps.
pub(crate) struct UiGuildPlugin;

/// The guild CVar callbacks: `guildMemberNotify` (conjunct 2 of the sign-on/sign-off line's
/// condition) and `guildShowOffline` (`0x512730` -> `0x5ca870`, for non-VM writes such as
/// `config-cache.wtf` or the console; script writes run it inside their call).
pub(crate) fn on_cvar(
    ev: On<crate::runtime::cvars::CvarChanged>,
    mut notify: ResMut<GuildMemberNotify>,
    guild: Option<ResMut<GuildState>>,
    areas: Option<Res<crate::game_world::area::AreaTableRes>>,
    ui: Option<ResMut<UiEvents>>,
) {
    if ev.is("guildMemberNotify") {
        notify.0 = ev.flag();
    } else if ev.is("guildShowOffline") && !ev.from_vm {
        if let Some(mut guild) = guild {
            let areas = areas.as_deref().map(|a| &a.0);
            if guild.set_show_offline(ev.flag(), areas) {
                if let Some(mut ui) = ui {
                    ui.fire("GUILD_ROSTER_UPDATE", Vec::new());
                }
            }
        }
    }
}

/// The game CVars' registration in the in-game UI's init (`0x52a980` -> `0x51d9b0`), at each
/// world entry and each reload, after the guild's game init (`0x52b823` before `0x52baa3`): the
/// registration runs `guildShowOffline`'s callback with the CVar's value (`0x512730` ->
/// `0x5ca870`), so the word follows the CVar from the UI's load. The UI is not loaded yet, so a
/// moved word over a roster re-sorts with no listener to tell.
pub(crate) fn show_offline_from_cvar(world: &mut World) {
    let on = world
        .get_resource::<crate::runtime::cvars::Cvars>()
        .and_then(|c| c.flag("guildShowOffline"))
        .unwrap_or(true);
    let areas = world.remove_resource::<crate::game_world::area::AreaTableRes>();
    if let Some(mut guild) = world.get_resource_mut::<GuildState>() {
        guild.set_show_offline(on, areas.as_ref().map(|a| &a.0));
    }
    if let Some(areas) = areas {
        world.insert_resource(areas);
    }
}

impl Plugin for UiGuildPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        event_log::register(app);
        app.add_observer(on_cvar);
        crate::runtime::query_cache::register::<GuildCache>(app);
        app.init_resource::<GuildState>()
            .init_resource::<GuildCache>()
            .init_resource::<GuildWaits>()
            .init_resource::<GuildMemberNotify>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::social::SocialState;
    use benilla_protocol::messages::{guild_command, guild_command_error, guild_presence};

    fn identity(name: &str, ranks: &[&str]) -> Identity {
        let mut rank_names: [String; GUILD_RANKS_MAX_COUNT] = Default::default();
        for (slot, name) in rank_names.iter_mut().zip(ranks) {
            *slot = (*name).to_string();
        }
        Identity {
            name: name.to_string(),
            rank_names,
            emblem: GuildEmblem::default(),
        }
    }

    fn member(guid: u64, name: &str, presence: u8) -> GuildRosterMember {
        GuildRosterMember {
            guid,
            presence,
            name: name.to_string(),
            level: 60,
            ..Default::default()
        }
    }

    fn notice(event: u8, params: &[&str], guid: Option<u64>) -> GuildEventNotice {
        GuildEventNotice {
            event,
            params: params.iter().map(|p| (*p).to_string()).collect(),
            guid,
        }
    }

    /// A command channel whose receiver stays alive, so a send neither blocks nor is dropped.
    fn net_commands() -> (NetCommands, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (NetCommands(tx), rx)
    }

    fn names(guild: &GuildState) -> Vec<&str> {
        guild.members.iter().map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn the_signon_condition_is_all_four_conjuncts() {
        let mut social = SocialState::default();
        social.set_friends_for_test(&[7]);
        social.set_ignores_for_test(vec![9]);
        let on = GuildMemberNotify(true);
        let off = GuildMemberNotify(false);
        let me = Some(1);

        // 2: the CVar, off by default.
        assert!(
            !net::announce_signon(&social, &off, me, Some(5)),
            "guildMemberNotify off silences the whole family"
        );
        assert!(net::announce_signon(&social, &on, me, Some(5)));

        // 3: not us.
        assert!(
            !net::announce_signon(&social, &on, me, Some(1)),
            "your own sign-on is not announced to you"
        );

        // 4: not a friend, whose `SMSG_FRIEND_STATUS` prints the same line.
        assert!(
            !net::announce_signon(&social, &on, me, Some(7)),
            "a guildmate who is also a friend is announced by the friend path, not twice"
        );

        // An ignored guildmate is announced: the ignore list plays no part.
        assert!(social.is_ignored(9));
        assert!(net::announce_signon(&social, &on, me, Some(9)));

        // 1: a local player, and the pair's guid; either missing is the silent exit.
        assert!(!net::announce_signon(&social, &on, None, Some(5)));
        assert!(!net::announce_signon(&social, &on, me, None));
    }

    /// `0x5cc5d0`: the texts and notes scrubbed, the rank count as sent, the records past it zeroed,
    /// the online count, then the sort.
    #[test]
    fn a_roster_scrubs_counts_and_sorts() {
        let mut guild = GuildState::default();
        guild.ranks[4].rights = 0xff;
        let mut kaplan = member(2, "Kaplan", guild_presence::OFFLINE);
        kaplan.public_note = "al|t\nsecond".into();
        kaplan.last_online_days = 3.5;
        let mut tigole = member(1, "Tigole", guild_presence::ONLINE);
        tigole.last_online_days = 9.0;
        guild.apply_roster(
            GuildRoster {
                motd: "Raid|cff at eight\nsecond line".into(),
                info: "x".repeat(600),
                rank_rights: vec![0xffff, 0x3],
                rank_bank: vec![Default::default(); 2],
                members: vec![tigole, kaplan, member(3, "Away", guild_presence::AFK)],
            },
            None,
        );
        assert_eq!(guild.motd, "Raidcff at eight");
        assert_eq!(guild.info_text.chars().count(), 500);
        assert_eq!(guild.rank_count, 2);
        assert_eq!(guild.ranks[1].rights, 0x3);
        assert_eq!(
            guild.ranks[4],
            GuildRank::default(),
            "zeroed past the count"
        );
        assert_eq!(guild.online, 2);
        assert_eq!(
            names(&guild),
            ["Away", "Tigole", "Kaplan"],
            "online first by name with the word off"
        );
        assert_eq!(guild.members[2].public_note, "alt");
        assert_eq!(
            guild.members[1].last_online_days, 0.0,
            "no float for an online member"
        );
    }

    /// The roster's rank count is what it sent, even past the ten records, which bound the
    /// writes.
    #[test]
    fn an_over_long_rank_array_keeps_its_count_and_writes_ten() {
        let mut guild = GuildState::default();
        guild.apply_roster(
            GuildRoster {
                rank_rights: vec![1; 14],
                ..Default::default()
            },
            None,
        );
        assert_eq!(guild.rank_count, 14);
        assert!(guild.ranks.iter().all(|r| r.rights == 1));
    }

    /// `0x5cb9f0` writes the one rank and leaves the count; `0x5ca870` re-sorts only a moved word
    /// over members.
    #[test]
    fn permissions_write_one_record_and_show_offline_resorts() {
        let mut guild = GuildState::default();
        guild.apply_permissions(&benilla_protocol::messages::GuildPermissions {
            rank: 3,
            rights: 0x1003,
            ..Default::default()
        });
        assert_eq!((guild.rank_count, guild.ranks[3].rights), (0, 0x1003));

        assert!(!guild.set_show_offline(true, None), "no members, no event");
        guild.show_offline = false;
        guild.apply_roster(
            GuildRoster {
                members: vec![
                    member(1, "Alice", guild_presence::OFFLINE),
                    member(2, "Bob", guild_presence::ONLINE),
                ],
                ..Default::default()
            },
            None,
        );
        assert_eq!(names(&guild), ["Bob", "Alice"]);
        assert!(!guild.set_show_offline(false, None), "unchanged");
        assert!(guild.set_show_offline(true, None));
        assert_eq!(names(&guild), ["Alice", "Bob"]);
    }

    /// The selection is a guid (`0x5caf40`): a re-sort keeps the player, a row past the count
    /// clears it, a member gone reads as 0 (`0x5ca950`).
    #[test]
    fn selection_follows_the_player_not_the_row() {
        let mut guild = GuildState {
            show_offline: true,
            ..Default::default()
        };
        guild.apply_roster(
            GuildRoster {
                members: vec![
                    member(11, "Alice", guild_presence::ONLINE),
                    member(22, "Bob", guild_presence::ONLINE),
                ],
                ..Default::default()
            },
            None,
        );
        guild.select(1);
        assert_eq!((guild.selection, guild.selected_row()), (22, 2));
        guild.sort_by(2, None); // name promoted, ascending
        guild.sort_by(2, None); // name again: descending
        assert_eq!(names(&guild), ["Bob", "Alice"]);
        assert_eq!(guild.selected_row(), 1, "the same player, a new row");
        guild.select(9);
        assert_eq!(guild.selection, 0, "past the end selects nothing");
        guild.selection = 33;
        assert_eq!(guild.selected_row(), 0, "no longer listed");
    }

    /// `0x5ca9b0`: one send per 10 s, the rest swallowed; the throttle cleared by the stale-roster
    /// update (`0x5ca0f0`) lets the next through.
    #[test]
    fn the_roster_query_is_throttled() {
        let (commands, rx) = net_commands();
        let mut guild = GuildState::default();
        guild.query_roster(100.0, &commands);
        guild.query_roster(105.0, &commands);
        assert_eq!(rx.try_iter().count(), 1);
        guild.query_roster(110.0, &commands);
        assert_eq!(rx.try_iter().count(), 1);
        guild.next_query_at = 0.0;
        guild.query_roster(111.0, &commands);
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn an_empty_query_name_is_a_negative_not_a_blank_guild() {
        let (commands, rx) = net_commands();
        let mut cache = GuildCache::default();

        assert!(cache.resolve(7, &commands).is_none());
        assert!(cache.resolve(7, &commands).is_none());
        assert_eq!(rx.try_iter().count(), 1, "asked exactly once");

        cache.insert(&GuildQueryResponse {
            guild_id: 7,
            name: String::new(),
            ..Default::default()
        });
        assert!(cache.identities.answered(7), "cached as a negative");
        assert!(!cache.identities.is_pending(7), "and no longer in flight");
        assert!(cache.resolve(7, &commands).is_none());
        assert_eq!(rx.try_iter().count(), 0, "and is never re-asked");
    }

    /// `0x67d930` links a callback per miss, with no de-duplication, and the answer takes them in
    /// link order; guild 0 links nothing; an eviction drops them unrun.
    #[test]
    fn each_record_miss_links_its_own_callback() {
        let (commands, rx) = net_commands();
        let mut cache = GuildCache::default();
        let mut waits = GuildWaits::default();
        assert!(!cache.record_or_wait(7, RecordWait::Roster, &mut waits, &commands));
        assert!(!cache.record_or_wait(7, RecordWait::Stamp, &mut waits, &commands));
        assert!(!cache.record_or_wait(7, RecordWait::Roster, &mut waits, &commands));
        assert!(!cache.record_or_wait(0, RecordWait::Roster, &mut waits, &commands));
        assert_eq!(rx.try_iter().count(), 1, "one ask");
        assert_eq!(
            waits.take(7),
            [RecordWait::Roster, RecordWait::Stamp, RecordWait::Roster]
        );
        assert_eq!(waits.waiting(0), 0);
        cache.record_or_wait(8, RecordWait::Roster, &mut waits, &commands);
        cache.evict(8, Some(&mut waits));
        assert_eq!(waits.waiting(8), 0);
        cache
            .identities
            .insert(9, Some(identity("Legacy", &["GM"])));
        assert!(cache.record_or_wait(9, RecordWait::Roster, &mut waits, &commands));
        assert_eq!(waits.waiting(9), 0, "a held record links nothing");
        cache.insert(&GuildQueryResponse {
            guild_id: 10,
            name: String::new(),
            ..Default::default()
        });
        assert!(!cache.record_or_wait(10, RecordWait::Roster, &mut waits, &commands));
        assert_eq!(
            waits.waiting(10),
            0,
            "an answered negative sends nothing and links nothing"
        );
    }

    fn run_event(cache: &mut GuildCache, me: Option<(u32, u32)>, n: GuildEventNotice) -> UiEvents {
        let (commands, _rx) = net_commands();
        let mut ui = UiEvents::default();
        net::event(cache, &mut ui, false, me, &commands, n);
        ui
    }

    /// The rank rename writes our record's rank name and moves the record's generation, so a
    /// unit's `GetGuildInfo` reads the new name, as 12340's reads the record at the call
    /// (`0x5e7760`).
    #[test]
    fn a_rank_rename_moves_the_record_generation() {
        let mut cache = GuildCache::default();
        cache
            .identities
            .insert(7, Some(identity("Legacy", &["Guild Master", "Officer"])));
        let before = cache.generation();
        run_event(
            &mut cache,
            Some((7, 0)),
            notice(guild_event::UPDATE_RANK_NAME, &["1", "Veteran", "5"], None),
        );
        assert_eq!(cache.rank_name(7, 1), "Veteran");
        assert_ne!(cache.generation(), before);
    }

    /// `0x6d92d0`'s arms: the MOTD's event before its store, the shared tail's line before
    /// `GUILD_ROSTER_UPDATE(1)`, the sign-on pair and the bank arms with no roster event, and the
    /// rank arms only with a player and our record.
    #[test]
    fn the_guild_event_arms_fire_in_12340s_order() {
        let mut cache = GuildCache::default();
        let me = Some((7, 1));
        assert_eq!(
            run_event(
                &mut cache,
                me,
                notice(guild_event::MOTD, &["Raid\nnow"], None)
            )
            .lines(),
            [
                "GUILD_MOTD Raid",
                "<world>",
                "<world>",
                "GUILD_ROSTER_UPDATE 1"
            ],
            "the event, the store, the throttle, the update"
        );
        assert_eq!(
            run_event(
                &mut cache,
                me,
                notice(guild_event::JOINED, &["Furor"], Some(9))
            )
            .lines(),
            ["<world>", "<world>", "GUILD_ROSTER_UPDATE 1"],
            "the line, the throttle, the update"
        );
        for ev in [guild_event::SIGNED_ON, guild_event::SIGNED_OFF, 0x0e, 0x13] {
            assert!(
                !run_event(&mut cache, me, notice(ev, &["Tigole"], Some(9)))
                    .names()
                    .contains(&"GUILD_ROSTER_UPDATE"),
                "event {ev:#04x}"
            );
        }
        assert_eq!(
            run_event(&mut cache, me, notice(0x20, &[], None))
                .names()
                .last(),
            Some(&"GUILD_ROSTER_UPDATE"),
            "the default arm"
        );
        for ev in [guild_event::UPDATE_RANK_NAME, guild_event::UPDATE_ROSTER] {
            assert!(
                run_event(&mut cache, me, notice(ev, &["1", "Officer", "5"], None))
                    .names()
                    .is_empty(),
                "no record: silent"
            );
        }
        cache
            .identities
            .insert(7, Some(identity("Legacy", &["GM", "Off"])));
        assert!(run_event(
            &mut cache,
            None,
            notice(guild_event::UPDATE_ROSTER, &["5"], None)
        )
        .names()
        .is_empty());
        assert_eq!(
            run_event(
                &mut cache,
                me,
                notice(guild_event::UPDATE_ROSTER, &["5"], None)
            )
            .lines(),
            ["<world>", "GUILD_ROSTER_UPDATE 1"]
        );
        // The rename: the record's slot scrubbed, the update, then for our own rank the asks in a
        // later step (after `GUILD_ROSTER_UPDATE 1` runs, `0x6d950d` -> `0x6d9524`).
        let (commands, rx) = net_commands();
        let mut ui = UiEvents::default();
        net::event(
            &mut cache,
            &mut ui,
            false,
            me,
            &commands,
            notice(guild_event::UPDATE_RANK_NAME, &["1", "Of|ficer", "5"], None),
        );
        assert_eq!(cache.identity(7).unwrap().rank_name(1), "Officer");
        assert_eq!(
            ui.lines(),
            ["<world>", "GUILD_ROSTER_UPDATE 1", "<world>"],
            "the throttle, the update, then the permission asks"
        );
        assert_eq!(
            rx.try_iter().count(),
            0,
            "the permission asks wait until after GUILD_ROSTER_UPDATE(1)"
        );
        let mut world = World::new();
        world.insert_resource(ui);
        UiEvents::run_steps(&mut world);
        assert!(matches!(
            rx.try_iter().collect::<Vec<_>>().as_slice(),
            [
                ClientCommand::GuildPermissionsRequest,
                ClientCommand::GuildBankMoneyWithdrawnRequest
            ]
        ));
        let mut ui = UiEvents::default();
        net::event(
            &mut cache,
            &mut ui,
            false,
            me,
            &commands,
            notice(guild_event::UPDATE_RANK_NAME, &["2", "Member", "5"], None),
        );
        assert_eq!(
            ui.lines(),
            ["<world>", "GUILD_ROSTER_UPDATE 1"],
            "another rank queues no permission step"
        );
        assert_eq!(rx.try_iter().count(), 0, "another rank asks nothing");
    }

    /// `0x6cc590`: only a successful command 19 or 20, and result 20 on command 5, update the
    /// roster.
    #[test]
    fn most_command_results_do_not_move_the_roster() {
        let mut ui = UiEvents::default();
        net::command_result(
            &mut ui,
            GuildCommandResult {
                command: guild_command::INVITE,
                name: "Kaplan".into(),
                result: guild_command_error::PERMISSIONS,
            },
        );
        assert!(!ui.names().contains(&"GUILD_ROSTER_UPDATE"));
        net::command_result(
            &mut ui,
            GuildCommandResult {
                command: guild_command::UNK19,
                name: String::new(),
                result: guild_command_error::PLAYER_NO_MORE_IN_GUILD,
            },
        );
        assert_eq!(ui.names().last(), Some(&"GUILD_ROSTER_UPDATE"));
    }

    #[test]
    fn the_creation_date_is_one_packed_word_shown_one_based_from_2000() {
        let created = (10 << 14) | (8 << 20) | (4 << 24) | (3 << 11) | (5 << 6) | 30;
        assert_eq!(net::ginfo_date(created), [9, 11, 2004]);
        assert_eq!(
            net::ginfo_date(u32::MAX),
            [0, 0, 1999],
            "unset fields read -1"
        );
    }

    #[test]
    fn unit_guild_asks_on_a_miss_and_never_names_a_blank_guild() {
        let (commands, rx) = net_commands();
        let mut cache = GuildCache::default();
        cache
            .identities
            .insert(7, Some(identity("Legacy", &["GM", "Off"])));

        // A creature or a guildless player: no `PLAYER_GUILDID`.
        let guildless = ObjectFields::from_pairs(&[]);
        assert!(unit_guild(&guildless, &cache, &commands).is_none());
        assert_eq!(rx.try_iter().count(), 0, "guild id 0 asks nothing");

        let unknown = ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_PLAYER_GUILDID, 9),
            (benilla_protocol::field::FIELD_PLAYER_GUILDRANK, 1),
        ]);
        assert!(
            unit_guild(&unknown, &cache, &commands).is_none(),
            "a query in flight is not a blank-named guild"
        );
        assert_eq!(rx.try_iter().count(), 1, "and the miss asked for it");

        let member = ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_PLAYER_GUILDID, 7),
            (benilla_protocol::field::FIELD_PLAYER_GUILDRANK, 1),
        ]);
        let resolved = unit_guild(&member, &cache, &commands).expect("cached");
        assert_eq!(resolved.name, "Legacy");
        assert_eq!(resolved.rank_name, "Off");
        assert_eq!(resolved.rank_index, 1);

        // A rank past the ten slots names nothing.
        let odd_rank = ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_PLAYER_GUILDID, 7),
            (benilla_protocol::field::FIELD_PLAYER_GUILDRANK, 99),
        ]);
        assert_eq!(
            unit_guild(&odd_rank, &cache, &commands).unwrap().rank_name,
            ""
        );
    }

    #[test]
    fn unit_guild_name_is_unit_guilds_name_on_every_leg() {
        let (commands, rx) = net_commands();
        let mut cache = GuildCache::default();
        cache
            .identities
            .insert(7, Some(identity("Legacy", &["GM", "Off"])));
        // The negative cache: an empty answer is no such guild.
        cache.identities.insert(8, Some(identity("", &[])));

        let guildless = ObjectFields::from_pairs(&[]);
        assert_eq!(unit_guild_name(&guildless, &cache, &commands), None);
        assert_eq!(rx.try_iter().count(), 0, "guild id 0 asks nothing");

        let unknown =
            ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_PLAYER_GUILDID, 9)]);
        assert_eq!(unit_guild_name(&unknown, &cache, &commands), None);
        assert_eq!(rx.try_iter().count(), 1, "and the miss asked for it");

        let blank = ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_PLAYER_GUILDID, 8)]);
        assert_eq!(unit_guild_name(&blank, &cache, &commands), None);
        assert_eq!(
            rx.try_iter().count(),
            0,
            "the negative cache re-asks nothing"
        );

        let member = ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_PLAYER_GUILDID, 7),
            (benilla_protocol::field::FIELD_PLAYER_GUILDRANK, 1),
        ]);
        assert_eq!(unit_guild_name(&member, &cache, &commands), Some("Legacy"));
        let via_line = unit_guild_name(&member, &cache, &commands).map(str::to_owned);
        let via_api = unit_guild(&member, &cache, &commands).map(|g| g.name);
        assert_eq!(via_line, via_api, "the two readers of one cache disagree");
    }

    /// The world entry's guild step (`0x5cb900`): the texts cleared, rank 0's tab words -1, and
    /// only `MSG_GUILD_PERMISSIONS` asked, by a player in a guild.
    #[test]
    fn the_world_entry_step_clears_the_texts_and_asks_the_rights() {
        let (commands, rx) = net_commands();
        let mut world = World::new();
        world.insert_resource(commands);
        world.insert_resource(GuildState {
            motd: "old".into(),
            info_text: "old".into(),
            ..Default::default()
        });
        enter_world(&mut world);
        assert_eq!(rx.try_iter().count(), 0, "no player: no ask");
        world.spawn((
            SelfPlayer,
            ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_PLAYER_GUILDID,
                7,
            )])),
        ));
        enter_world(&mut world);
        let guild = world.resource::<GuildState>();
        assert!(guild.motd.is_empty() && guild.info_text.is_empty());
        assert_eq!(guild.ranks[0].tabs[5], (u32::MAX, u32::MAX));
        assert!(matches!(
            rx.try_iter().collect::<Vec<_>>().as_slice(),
            [ClientCommand::GuildPermissionsRequest]
        ));
    }

    /// Non-VM `guildShowOffline` changes (`config-cache.wtf` or console) run the same callback
    /// (`0x512730` -> `0x5ca870`), while VM writes are ignored here because they ran in the call.
    #[test]
    fn non_vm_show_offline_cvar_changes_move_the_word_and_resort() {
        let mut app = App::new();
        app.init_resource::<GuildMemberNotify>()
            .init_resource::<GuildState>()
            .init_resource::<UiEvents>()
            .add_observer(on_cvar);
        app.world_mut().resource_mut::<GuildState>().apply_roster(
            GuildRoster {
                members: vec![
                    member(1, "Alice", guild_presence::OFFLINE),
                    member(2, "Bob", guild_presence::ONLINE),
                ],
                ..Default::default()
            },
            None,
        );
        assert_eq!(
            names(app.world().resource::<GuildState>()),
            ["Bob", "Alice"]
        );

        // VM write: ignored by the observer (already ran inside the script call).
        app.world_mut().trigger(crate::runtime::cvars::CvarChanged {
            name: "guildShowOffline".into(),
            old: "0".into(),
            new: "1".into(),
            from_vm: true,
        });
        assert!(!app.world().resource::<GuildState>().show_offline);
        assert!(app.world().resource::<UiEvents>().names().is_empty());

        // Non-VM write: flips the word, re-sorts, and fires a bare `GUILD_ROSTER_UPDATE`.
        app.world_mut().trigger(crate::runtime::cvars::CvarChanged {
            name: "guildShowOffline".into(),
            old: "0".into(),
            new: "1".into(),
            from_vm: false,
        });
        assert!(app.world().resource::<GuildState>().show_offline);
        assert_eq!(
            names(app.world().resource::<GuildState>()),
            ["Alice", "Bob"]
        );
        assert_eq!(
            app.world().resource::<UiEvents>().lines(),
            ["GUILD_ROSTER_UPDATE"]
        );
    }
}
