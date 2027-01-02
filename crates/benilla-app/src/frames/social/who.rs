//! The `/who` answer's names: a row's race, class and zone resolved through the DBCs as
//! `GetWhoInfo` (`0x6b4a80`) and the chat print (`0x6b5030`) resolve them, the friend row's class
//! and zone as `GetFriendInfo` (`0x6b4130`) does, and the chat lines an answer prints.

use benilla_formats::ChrClassNames;
use benilla_ui::frames::social::who::{gendered, WhoNames};

use bevy::prelude::*;

use super::Friend;
use crate::game_world::area::AreaTableRes;
use crate::runtime::chr_classes::ChrClassTable;
use crate::units::entities::CharCreate;
use crate::units::names::NameCache;

/// The three tables out of the `World`.
pub(super) fn with_names<R>(world: &World, unknown: String, f: impl FnOnce(&WhoNames) -> R) -> R {
    let names = WhoNames {
        areas: world.get_resource::<AreaTableRes>().map(|a| &a.0),
        races: world
            .get_resource::<CharCreate>()
            .map_or(&[], |r| r.0.race_rows()),
        classes: world
            .get_resource::<ChrClassTable>()
            .map_or(&[], |c| c.0.names()),
        unknown,
    };
    f(&names)
}

/// `GetFriendInfo`'s class (`0x6b4130`): with a `ChrClasses` row for the friend's class, the
/// name-cache record's class in its gender, else the row's name; no row reads `UNKNOWN`.
pub(super) fn friend_class(
    friend: &Friend,
    names: &NameCache,
    classes: &[ChrClassNames],
) -> Option<String> {
    let row = classes.iter().find(|c| c.id == friend.class)?;
    let shown = names
        .player_traits(friend.guid)
        .and_then(|(_, class, gender)| {
            let cached = classes.iter().find(|c| c.id == u32::from(class))?;
            Some(gendered(&cached.name, &cached.female, &cached.male, gender))
        })
        .unwrap_or(&row.name);
    Some(shown.to_string())
}
