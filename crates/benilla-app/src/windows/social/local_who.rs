//! The `/who` answer's local tail on a battleground or arena map, the reference's `DoLocalWho`
//! (`0x6b8290`), which `SMSG_WHO`'s handler calls after the server's rows (`0x6b88d7`).
//!
//! It walks the raid roster, not every streamed player, and keeps a member only from another realm
//! of the battlegroup: one whose cached realm equals ours is skipped (`0x6b84da`), as the server
//! already listed it. Each kept member must pass the last query as `SendWho` stored it: race and
//! class masks, the name up to its first `-`, the guild, the level range and every search word
//! (`MatchesFilter` `0x6b5ca0`: name, race, class, our zone or guild). Its row reads `name-Realm`
//! with the realm's spaces dropped, and our own zone (`[0xbd080c]`), while the array holds under
//! 50 rows.

use benilla_protocol::messages::{WhoEntry, WhoRequest};
use benilla_ui::frames::social::local_who::{
    local_rows, LocalMember, LocalScope, INSTANCE_TYPE_ARENA, INSTANCE_TYPE_BATTLEGROUND,
};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::game_world::area::AreaTableRes;
use crate::host::chr_classes::ChrClassTable;
use crate::net::Objects;
use crate::units::entities::CharCreate;
use crate::units::names::NameCache;
use crate::windows::guild::GuildCache;
use crate::windows::party::GroupState;
use benilla_session::net::{NetCommands, SelfGuid};

/// The world the pass reads, one system parameter for the `SMSG_WHO` handler.
#[derive(SystemParam)]
pub(crate) struct LocalWho<'w, 's> {
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
    here: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
    area: Option<Res<'w, benilla_world::terrain_stream::CurrentArea>>,
    areas: Option<Res<'w, AreaTableRes>>,
    classes: Option<Res<'w, ChrClassTable>>,
    races: Option<Res<'w, CharCreate>>,
    group: Res<'w, GroupState>,
    me: Res<'w, SelfGuid>,
    names: Res<'w, NameCache>,
    guild: Res<'w, GuildCache>,
    commands: Res<'w, NetCommands>,
    objects: Objects<'w, 's>,
}

impl LocalWho<'_, '_> {
    /// Whether the current map is a battleground or an arena.
    fn on_battlefield(&self) -> bool {
        let (Some(maps), Some(here)) = (self.maps.as_deref(), self.here.as_deref()) else {
            return false;
        };
        matches!(
            maps.0.instance_type(here.0),
            Some(INSTANCE_TYPE_BATTLEGROUND | INSTANCE_TYPE_ARENA)
        )
    }

    /// The local rows for `query`, at most `room`; none off a battlefield or before our own name
    /// is cached.
    pub(crate) fn rows(&self, query: &WhoRequest, room: usize) -> Vec<WhoEntry> {
        if room == 0 || !self.on_battlefield() {
            return Vec::new();
        }
        let Some(me) = self.me.0 else {
            return Vec::new();
        };
        // The reference reads our name record unchecked; without it there is no realm to compare.
        if self.names.peek(me).is_none() {
            return Vec::new();
        }
        let own_realm = self.names.player_realm(me).unwrap_or("");
        let areas = self.areas.as_deref().map(|a| &a.0);
        let zone = self
            .area
            .as_deref()
            .and_then(|a| a.0)
            .and_then(|id| areas?.top_zone(id))
            .unwrap_or(0);
        let race_name = |id: u8| -> Option<&str> {
            let rows = self.races.as_deref()?.0.race_rows();
            rows.iter().find(|r| r.id == id).map(|r| r.name.as_str())
        };
        let class_name =
            |id: u8| -> Option<&str> { self.classes.as_deref()?.0.name(u32::from(id)) };
        let scope = LocalScope {
            query,
            own_realm,
            zone,
            zone_name: areas.and_then(|a| a.name(zone)),
            race_name: &race_name,
            class_name: &class_name,
        };
        let members = crate::windows::party::raid_row_guids(&self.group, Some(me))
            .into_iter()
            .filter_map(|guid| {
                let fields = self.objects.object(guid)?;
                if fields.object_type() != Some(benilla_protocol::messages::ObjectType::Player) {
                    return None;
                }
                Some(LocalMember {
                    name: self.names.peek(guid)?,
                    realm: self.names.player_realm(guid).unwrap_or(""),
                    race: fields.unit_race()?,
                    class: fields.unit_class()?,
                    gender: fields.unit_gender()?,
                    level: fields.unit_level()?,
                    guilded: fields.player_guild_id() != 0,
                    guild: crate::windows::guild::unit_guild_name(
                        fields,
                        &self.guild,
                        &self.commands,
                    ),
                })
            })
            .collect::<Vec<_>>();
        local_rows(&scope, members, room)
    }
}
