//! What the social verbs read at the call, over the `World` the call is lent: the friend slots as
//! `GetFriendInfo` reads them (`0x6b4130`), the ignore and mute names off the name records
//! (`0x6b4620`), the selections (`0x6b35e0`), and the `/who` rows resolved through the DBCs
//! (`0x6b4a80`); and the writes a verb makes in its call (the selection, the note store, the sort).

use benilla_ui::script::{FriendInfo, SocialList, WhoInfo};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::{ListKind, SocialState};
use crate::game_world::area::AreaTableRes;
use crate::runtime::chr_classes::ChrClassTable;
use crate::units::entities::CharCreate;
use crate::units::names::NameCache;

#[derive(SystemParam)]
pub(crate) struct SocialLive<'w> {
    social: Option<ResMut<'w, SocialState>>,
    names: Option<Res<'w, NameCache>>,
    areas: Option<Res<'w, AreaTableRes>>,
    classes: Option<Res<'w, ChrClassTable>>,
    races: Option<Res<'w, CharCreate>>,
}

/// A case-insensitive UTF-8 compare over the whole name, as the walks compare.
fn same_name(a: &str, b: &str) -> bool {
    benilla_ui::script::cmp_utf8i(a, b) == std::cmp::Ordering::Equal
}

impl SocialLive<'_> {
    fn social(&self) -> Option<&SocialState> {
        self.social.as_deref()
    }

    /// The friend list, for another view's read (the mail row's friend test, `0x56fa70`).
    pub(crate) fn state(&self) -> Option<&SocialState> {
        self.social.as_deref()
    }

    /// The friend list, for another view's write (the mail complaint's ring add, `0x56fbb4`).
    pub(crate) fn state_mut(&mut self) -> Option<&mut SocialState> {
        self.social.as_deref_mut()
    }

    fn full_name(&self, guid: u64) -> Option<String> {
        self.names.as_deref()?.peek_full_name(guid)
    }

    fn friend_info(&self, slot: &super::Friend) -> FriendInfo {
        let classes = self.classes.as_deref().map_or(&[][..], |c| c.0.names());
        FriendInfo {
            guid: slot.guid,
            name: slot.name.clone(),
            level: slot.level,
            class: self
                .names
                .as_deref()
                .and_then(|n| super::who::friend_class(slot, n, classes)),
            area: self
                .areas
                .as_deref()
                .and_then(|a| benilla_ui::frames::social::who::friend_area(&a.0, slot.area)),
            connected: slot.connected,
            flags: slot.flags,
            note: slot.note.clone(),
        }
    }

    pub(crate) fn friend_counts(&self) -> Option<(u32, u32)> {
        let s = self.social()?;
        let count = s.friend_count();
        let online = s.friends[..count].iter().filter(|f| f.connected).count();
        Some((count as u32, online as u32))
    }

    pub(crate) fn friend_slot(&self, slot: usize) -> Option<Option<FriendInfo>> {
        Some(
            self.social()?
                .friends
                .get(slot)
                .map(|f| self.friend_info(f)),
        )
    }

    pub(crate) fn friend_named(&self, name: &str) -> Option<Option<FriendInfo>> {
        let s = self.social()?;
        Some(
            s.friends
                .iter()
                .find(|f| f.name.as_deref().is_some_and(|n| same_name(n, name)))
                .map(|f| self.friend_info(f)),
        )
    }

    /// `0x6b6e10`'s walk: each listed slot's name record, with no ask, as `Name-Realm`.
    pub(crate) fn friend_record_named(&self, name: &str) -> Option<Option<u64>> {
        let s = self.social()?;
        Some(
            s.friends
                .iter()
                .filter(|f| f.guid != 0)
                .find(|f| self.full_name(f.guid).is_some_and(|n| same_name(&n, name)))
                .map(|f| f.guid),
        )
    }

    pub(crate) fn friend_of(&self, guid: u64) -> Option<Option<FriendInfo>> {
        Some(self.social()?.friend(guid).map(|f| self.friend_info(f)))
    }

    pub(crate) fn selected_slot(&self, list: Option<SocialList>) -> Option<i32> {
        Some(self.social()?.selected_slot(list.map(ListKind::from)))
    }

    pub(crate) fn select_slot(&mut self, list: Option<SocialList>, slot: u32) -> bool {
        let Some(s) = self.social.as_deref_mut() else {
            return false;
        };
        s.select(list.map(ListKind::from), slot);
        true
    }

    pub(crate) fn store_friend_note(&mut self, guid: u64, note: &str) -> bool {
        self.social
            .as_deref_mut()
            .is_some_and(|s| s.store_note(guid, note))
    }

    pub(crate) fn listed_count(&self, list: SocialList) -> Option<u32> {
        Some(self.social()?.listed_count(list.into()) as u32)
    }

    pub(crate) fn listed_name(&self, list: SocialList, slot: usize) -> Option<Option<String>> {
        let s = self.social()?;
        Some(
            s.list(list.into())
                .get(slot)
                .filter(|l| l.guid != 0)
                .and_then(|l| self.full_name(l.guid)),
        )
    }

    /// `0x6b5f70`'s walk: each listed slot whose record's full name matches, and its bare name.
    pub(crate) fn listed_record_named(
        &self,
        list: SocialList,
        name: &str,
    ) -> Option<Option<(u64, String)>> {
        let s = self.social()?;
        let names = self.names.as_deref()?;
        Some(
            s.list(list.into())
                .iter()
                .filter(|l| l.guid != 0)
                .find(|l| {
                    names
                        .peek_full_name(l.guid)
                        .is_some_and(|n| same_name(&n, name))
                })
                .and_then(|l| Some((l.guid, names.peek(l.guid)?.to_string()))),
        )
    }

    pub(crate) fn listed_guid(&self, list: SocialList, guid: u64) -> Option<bool> {
        let s = self.social()?;
        Some(match list {
            SocialList::Ignore => s.is_ignored(guid),
            SocialList::Mute => s.is_muted(guid),
        })
    }

    pub(crate) fn name_record_guid(&self, name: &str) -> Option<Option<u64>> {
        Some(self.names.as_deref()?.player_guid_named(name))
    }

    pub(crate) fn complaint_status(&self) -> Option<u8> {
        Some(self.social()?.complaint_status)
    }

    pub(crate) fn who_counts(&self) -> Option<(u32, u32)> {
        let s = self.social()?;
        Some((s.who_count as u32, s.who_total))
    }

    /// `GetWhoInfo`'s row (`0x6b4a80`): past the count it answers the empty row, but its compare
    /// is `index > count`, so the slot at the count still answers, with an older answer's row.
    pub(crate) fn who_row(&self, slot: usize, unknown: &str) -> Option<Option<WhoInfo>> {
        let s = self.social()?;
        if slot > s.who_count {
            return Some(None);
        }
        let Some(entry) = s.who.get(slot) else {
            return Some(None);
        };
        let names = benilla_ui::frames::social::who::WhoNames {
            areas: self.areas.as_deref().map(|a| &a.0),
            races: self.races.as_deref().map_or(&[], |r| r.0.race_rows()),
            classes: self.classes.as_deref().map_or(&[], |c| c.0.names()),
            unknown: unknown.to_string(),
        };
        Some(Some(benilla_ui::frames::social::who::who_row(
            entry, &names,
        )))
    }

    /// `SortWho`'s promote and sort (`0x6b4f9b`, `0x6b500b`) over the rows resolved here.
    pub(crate) fn sort_who(&mut self, sort_type: &str) -> bool {
        let names = benilla_ui::frames::social::who::WhoNames {
            areas: self.areas.as_deref().map(|a| &a.0),
            races: self.races.as_deref().map_or(&[], |r| r.0.race_rows()),
            classes: self.classes.as_deref().map_or(&[], |c| c.0.names()),
            // The comparator orders by the record names alone, never the `UNKNOWN` text.
            unknown: String::new(),
        };
        let Some(s) = self.social.as_deref_mut() else {
            return false;
        };
        s.who_sort.promote(sort_type);
        let mut rows: Vec<(WhoInfo, benilla_protocol::messages::WhoEntry)> = s.who[..s.who_count]
            .iter()
            .map(|e| {
                (
                    benilla_ui::frames::social::who::who_row(e, &names),
                    e.clone(),
                )
            })
            .collect();
        benilla_ui::frames::social::who::sort_rows(&s.who_sort, &mut rows);
        for (i, (_, e)) in rows.into_iter().enumerate() {
            s.who[i] = e;
        }
        true
    }

    pub(crate) fn set_who_to_ui(&mut self, on: bool) -> bool {
        let Some(s) = self.social.as_deref_mut() else {
            return false;
        };
        s.who_to_ui = on;
        true
    }
}
