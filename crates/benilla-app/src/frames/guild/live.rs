//! What the guild verbs read at the call, over the `World` the call is lent: the descriptor's guild
//! fields, the rank table, the sorted roster with its DBC names, the texts, the selection, our
//! guild's record and the event log; and the writes a verb makes in its call (the selection, the
//! sort, the show-offline word, a rank record's bank half, a record miss's callback).

use benilla_ui::script::{GuildCounts, GuildEventRow, GuildMember, GuildPlayer, GuildRank};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::event_log::GuildEventLog;
use super::{GuildCache, GuildState, GuildWaits, RecordWait};
use crate::game_world::area::AreaTableRes;
use crate::units::names::NameCache;
use benilla_session::net::{NetCommands, ObjectStore, SelfPlayer};

#[derive(SystemParam)]
pub(crate) struct GuildLive<'w, 's> {
    guild: Option<ResMut<'w, GuildState>>,
    cache: Option<Res<'w, GuildCache>>,
    waits: Option<ResMut<'w, GuildWaits>>,
    log: Option<Res<'w, GuildEventLog>>,
    names: Option<Res<'w, NameCache>>,
    areas: Option<Res<'w, AreaTableRes>>,
    net: Option<Res<'w, NetCommands>>,
    me: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
}

impl GuildLive<'_, '_> {
    /// The descriptor's guild fields, `None` with no player object.
    pub(crate) fn player(&self) -> Option<GuildPlayer> {
        super::own_guild(self.me.iter().next())
            .map(|(guild_id, rank)| GuildPlayer { guild_id, rank })
    }

    pub(crate) fn rank_count(&self) -> Option<u32> {
        Some(self.guild.as_deref()?.rank_count)
    }

    pub(crate) fn rank(&self, rank: u32) -> Option<GuildRank> {
        let guild = self.guild.as_deref()?;
        Some(guild.ranks.get(rank as usize).copied().unwrap_or_default())
    }

    pub(crate) fn set_rank(&mut self, rank: u32, record: GuildRank) -> bool {
        let Some(guild) = self.guild.as_deref_mut() else {
            return false;
        };
        if let Some(slot) = guild.ranks.get_mut(rank as usize) {
            *slot = record;
        }
        true
    }

    pub(crate) fn counts(&self) -> Option<GuildCounts> {
        let guild = self.guild.as_deref()?;
        Some(GuildCounts {
            members: guild.members.len() as u32,
            online: guild.online,
            show_offline: guild.show_offline,
        })
    }

    /// Row `index` with its DBC names: the class name in the member's gender (`0x7159e0`), the
    /// zone's name.
    pub(crate) fn member(&self, index: u32) -> Option<Option<GuildMember>> {
        let guild = self.guild.as_deref()?;
        let Some(m) = guild.members.get(index as usize) else {
            return Some(None);
        };
        let class = crate::runtime::locale_names::class_names_of(m.class, Some(m.gender));
        Some(Some(GuildMember {
            guid: m.guid,
            name: m.name.clone(),
            rank: m.rank_id,
            level: u32::from(m.level),
            class: class.map(|(name, _)| name.to_string()),
            zone: self
                .areas
                .as_deref()
                .and_then(|a| a.0.name(m.zone))
                .map(str::to_string),
            note: m.public_note.clone(),
            officer_note: m.officer_note.clone(),
            online: m.is_online(),
            status: m.presence,
            class_file: class.map(|(_, file)| file.to_string()),
            last_online: m.last_online_days,
        }))
    }

    pub(crate) fn motd(&self) -> Option<String> {
        Some(self.guild.as_deref()?.motd.clone())
    }

    pub(crate) fn info_text(&self) -> Option<String> {
        Some(self.guild.as_deref()?.info_text.clone())
    }

    pub(crate) fn selection(&self) -> Option<u32> {
        Some(self.guild.as_deref()?.selected_row())
    }

    pub(crate) fn select(&mut self, index: u32) -> bool {
        let Some(guild) = self.guild.as_deref_mut() else {
            return false;
        };
        guild.select(index);
        true
    }

    pub(crate) fn sort(&mut self, column: u8) -> bool {
        let areas = self.areas.as_deref().map(|a| &a.0);
        let Some(guild) = self.guild.as_deref_mut() else {
            return false;
        };
        guild.sort_by(column, areas);
        true
    }

    pub(crate) fn set_show_offline(&mut self, on: bool) -> Option<bool> {
        let areas = self.areas.as_deref().map(|a| &a.0);
        Some(self.guild.as_deref_mut()?.set_show_offline(on, areas))
    }

    /// Our guild's record, a miss linking the roster callback (`0x5cc990`) and asking.
    pub(crate) fn record_wait(&mut self) -> Option<bool> {
        let guild_id = self.player().map_or(0, |p| p.guild_id);
        let (cache, waits, net) = (
            self.cache.as_deref()?,
            self.waits.as_deref_mut()?,
            self.net.as_deref()?,
        );
        Some(cache.record_or_wait(guild_id, RecordWait::Roster, waits, net))
    }

    /// Guild `guild_id`'s name for the unit tooltip (`0x62145b`): a miss asks and links the
    /// tooltip's rebuild (`0x61ddd0`); `None` with no cache.
    pub(crate) fn tooltip_guild(&mut self, guild_id: u32, tooltip: u32) -> Option<Option<String>> {
        let (cache, waits, net) = (
            self.cache.as_deref()?,
            self.waits.as_deref_mut()?,
            self.net.as_deref()?,
        );
        if !cache.record_or_wait(guild_id, RecordWait::Tooltip(tooltip), waits, net) {
            return Some(None);
        }
        Some(cache.identity(guild_id).map(|i| i.name.clone()))
    }

    pub(crate) fn rank_name(&self, rank: u32) -> Option<String> {
        let guild_id = self.player().map_or(0, |p| p.guild_id);
        Some(self.cache.as_deref()?.rank_name(guild_id, rank).to_string())
    }

    pub(crate) fn event_count(&self) -> Option<u32> {
        Some(self.log.as_deref()?.len())
    }

    pub(crate) fn event(&self, index: u32) -> Option<Option<GuildEventRow>> {
        Some(self.log.as_deref()?.row(index, self.names.as_deref()))
    }
}
