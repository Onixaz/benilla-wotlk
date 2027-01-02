//! The `/who` answer's local tail on a battleground or arena map, the reference's `DoLocalWho`
//! (`0x6b8290`): the raid members it adds and how each is matched.

use crate::script::contains_utf8i;
use benilla_protocol::messages::{WhoEntry, WhoRequest};

/// `Map.dbc` instance types that run the local pass (`0x6b88cb`, `0x6b88d1`).
pub const INSTANCE_TYPE_BATTLEGROUND: u32 = 3;

pub const INSTANCE_TYPE_ARENA: u32 = 4;

/// One raid member as the pass reads it: its cached name and realm and its descriptor.
pub struct LocalMember<'a> {
    pub name: &'a str,
    /// Empty for our own realm, as the name cache files it.
    pub realm: &'a str,
    pub race: u8,
    pub class: u8,
    pub gender: u8,
    pub level: u32,
    /// `PLAYER_GUILDID` is set.
    pub guilded: bool,
    /// The guild's name once its query answered.
    pub guild: Option<&'a str>,
}

/// What every member is matched against besides itself.
pub struct LocalScope<'a> {
    pub query: &'a WhoRequest,
    pub own_realm: &'a str,
    /// Our zone id and its name.
    pub zone: u32,
    pub zone_name: Option<&'a str>,
    pub race_name: &'a dyn Fn(u8) -> Option<&'a str>,
    pub class_name: &'a dyn Fn(u8) -> Option<&'a str>,
}

/// The rows the pass appends, at most `room` of them, in roster order.
pub fn local_rows<'a>(
    scope: &LocalScope<'a>,
    members: impl IntoIterator<Item = LocalMember<'a>>,
    room: usize,
) -> Vec<WhoEntry> {
    let query = scope.query;
    // The stored name is cut at its first `-` (`0x6b8408`), the realm half of `name-Realm`.
    let name_filter = query
        .player_name
        .split_once('-')
        .map_or(query.player_name.as_str(), |(name, _)| name);
    let mut rows = Vec::new();
    for m in members {
        if rows.len() >= room {
            break;
        }
        // `shl` takes the count mod 32 (`0x6b838e`).
        if query.race_mask & 1u32.wrapping_shl(u32::from(m.race)) == 0
            || query.class_mask & 1u32.wrapping_shl(u32::from(m.class)) == 0
        {
            continue;
        }
        if !name_filter.is_empty() && !contains_utf8i(m.name, name_filter) {
            continue;
        }
        if !query.guild_name.is_empty()
            && !(m.guilded
                && m.guild
                    .is_some_and(|g| contains_utf8i(g, &query.guild_name)))
        {
            continue;
        }
        // Signed compares (`jl`/`jg` at `0x6b8491`), so a range typed past 2^31 wraps.
        let level = m.level as i32;
        if level < query.level_min as i32 || level > query.level_max as i32 {
            continue;
        }
        if m.realm == scope.own_realm {
            continue;
        }
        if !query
            .search_terms
            .iter()
            .all(|w| matches_word(scope, &m, w))
        {
            continue;
        }
        let realm: String = m.realm.chars().filter(|&c| c != ' ').collect();
        rows.push(WhoEntry {
            name: format!("{}-{realm}", m.name),
            guild: m.guild.unwrap_or_default().to_string(),
            level: m.level,
            class: u32::from(m.class),
            race: u32::from(m.race),
            gender: m.gender,
            zone: scope.zone,
        });
    }
    rows
}

/// `MatchesFilter` (`0x6b5ca0`): the word is in the name, the race or class name, our zone's
/// name, or the guild's.
fn matches_word(scope: &LocalScope, m: &LocalMember, word: &str) -> bool {
    contains_utf8i(m.name, word)
        || (scope.race_name)(m.race).is_some_and(|n| contains_utf8i(n, word))
        || (scope.class_name)(m.class).is_some_and(|n| contains_utf8i(n, word))
        || scope.zone_name.is_some_and(|n| contains_utf8i(n, word))
        || m.guild.is_some_and(|g| contains_utf8i(g, word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member<'a>(name: &'a str, realm: &'a str) -> LocalMember<'a> {
        LocalMember {
            name,
            realm,
            race: 1,
            class: 1,
            gender: 0,
            level: 80,
            guilded: false,
            guild: None,
        }
    }

    fn names(id: u8) -> Option<&'static str> {
        match id {
            1 => Some("Human"),
            _ => None,
        }
    }

    fn classes(id: u8) -> Option<&'static str> {
        match id {
            1 => Some("Warrior"),
            8 => Some("Mage"),
            _ => None,
        }
    }

    fn rows(query: &WhoRequest, members: Vec<LocalMember>, room: usize) -> Vec<String> {
        let scope = LocalScope {
            query,
            own_realm: "",
            zone: 3277,
            zone_name: Some("Warsong Gulch"),
            race_name: &|id| names(id),
            class_name: &|id| classes(id),
        };
        local_rows(&scope, members, room)
            .into_iter()
            .map(|r| r.name)
            .collect()
    }

    /// Our own realm's members are the server's to list; another realm's come back as
    /// `name-Realm`, spaces dropped, in our zone.
    #[test]
    fn only_another_realms_members_are_appended() {
        let query = WhoRequest::default();
        let members = vec![member("Ours", ""), member("Theirs", "Burning Legion")];
        assert_eq!(rows(&query, members, 50), ["Theirs-BurningLegion"]);
        let scope = LocalScope {
            query: &query,
            own_realm: "",
            zone: 3277,
            zone_name: None,
            race_name: &|id| names(id),
            class_name: &|id| classes(id),
        };
        let row = &local_rows(&scope, vec![member("Theirs", "X")], 50)[0];
        assert_eq!((row.zone, row.level, row.race, row.class), (3277, 80, 1, 1));
    }

    /// The masks, the name before its `-`, the level range and every search word filter.
    #[test]
    fn the_stored_query_filters_the_members() {
        let query = WhoRequest {
            class_mask: 1 << 8,
            ..Default::default()
        };
        let mut mage = member("Zap", "Far");
        mage.class = 8;
        assert_eq!(
            rows(&query, vec![member("Brick", "Far"), mage], 50),
            ["Zap-Far"]
        );

        let query = WhoRequest {
            player_name: "bri-Far".into(),
            ..Default::default()
        };
        assert_eq!(
            rows(
                &query,
                vec![member("Brick", "Far"), member("Zap", "Far")],
                50
            ),
            ["Brick-Far"],
            "the name filter stops at its `-`"
        );

        let query = WhoRequest {
            level_min: 70,
            level_max: 100,
            ..Default::default()
        };
        let mut low = member("Low", "Far");
        low.level = 10;
        assert_eq!(
            rows(&query, vec![low, member("High", "Far")], 50),
            ["High-Far"]
        );

        // Every word must match one of name, race, class, zone or guild.
        let query = WhoRequest {
            search_terms: vec!["warsong".into(), "warr".into()],
            ..Default::default()
        };
        let mut mage = member("Zap", "Far");
        mage.class = 8;
        assert_eq!(
            rows(&query, vec![member("Brick", "Far"), mage], 50),
            ["Brick-Far"]
        );
    }

    /// A guild word needs a guild whose name has landed.
    #[test]
    fn a_guild_filter_needs_a_named_guild() {
        let query = WhoRequest {
            guild_name: "steel".into(),
            ..Default::default()
        };
        let mut named = member("Named", "Far");
        named.guilded = true;
        named.guild = Some("Legacy of Steel");
        let mut pending = member("Pending", "Far");
        pending.guilded = true;
        assert_eq!(
            rows(&query, vec![named, pending, member("None", "Far")], 50),
            ["Named-Far"]
        );
    }

    /// The array holds 50 rows; the pass stops at the room left.
    #[test]
    fn the_pass_fills_only_the_room_left() {
        let query = WhoRequest::default();
        let members = vec![member("A", "Far"), member("B", "Far"), member("C", "Far")];
        assert_eq!(rows(&query, members, 2), ["A-Far", "B-Far"]);
    }
}
