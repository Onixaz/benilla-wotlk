//! The social session: the friend, ignore and mute lists, `/who`, and the system lines they print.
//! 12340 keeps the lists engine-side, in the order its sorts leave them: a friend array of 100
//! slots (`+0x0`), ignore and mute arrays of 50 (`+0xd490`, `+0xd7c0`), each list's selection as a
//! guid, and the `/who` answer's 50 rows (`0xc79fd8`). The packet handlers ([`net`]) apply each
//! change and raise its event and line at 12340's step, the name callbacks theirs once a name lands
//! ([`net::name_landed`]); the verbs read the lists live ([`live`]) and send inside their call
//! ([`request`]).

use benilla_protocol::messages::{WhoEntry, WhoRequest};
use bevy::prelude::*;

pub(crate) mod live;
mod local_who;
pub(crate) mod net;
mod query;
pub(crate) mod request;
mod who;

/// The friend array's slots (the friend list's `+0x0`).
const FRIEND_SLOTS: usize = 100;
/// The ignore and mute arrays' slots (`+0xd490`, `+0xd7c0`).
const LIST_SLOTS: usize = 50;
/// The complained-about ring's slots (`0x6b3750`).
const MAX_COMPLAINED: usize = 32;
/// The complaint status that also ignores and mutes whoever the player complained about
/// (`0x6b52e0`, `0x6b5350`).
const COMPLAINTS_AUTO_IGNORE: u8 = 2;
/// The rows the reference keeps of an answer (`0xc79fd8`, 50).
const WHO_SLOTS: usize = 50;

/// One friend slot (`0x220` bytes). An empty slot has guid 0; a removal clears only the guid, the
/// deleted mark and the name (`0x6b3b90`), and a seat only the guid, the connected bit and the mark
/// (`0x6b3c10`), so the other fields stand until written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Friend {
    pub(crate) guid: u64,
    /// The presence flags last sent: `0x2` AFK, `0x4` DND, `0x8` Recruit-A-Friend.
    pub(crate) flags: u8,
    pub(crate) connected: bool,
    /// The stored name (`+0x4`), set from the name record (`0x6b3c90`); `None` while its query is
    /// out.
    pub(crate) name: Option<String>,
    pub(crate) note: String,
    pub(crate) area: u32,
    pub(crate) level: u32,
    pub(crate) class: u32,
    /// Set when the name query failed (`0x6b38d0`): the client sent the remove itself, and the
    /// removal's line is `ERR_FRIEND_DELETED`.
    pub(crate) deleted: bool,
}

/// One ignore or mute slot (16 bytes): the guid and the deleted mark (`0x6b3ea0`, `0x6b3f40`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) guid: u64,
    pub(crate) deleted: bool,
}

/// A name callback the friend list linked to a missed record, with the line it shows once the
/// name lands; `None` is the no-line parameter (`ERR_MAX_VALUE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameWait {
    /// The friend callback with the sort (`0x6b6760`).
    Friend(Option<&'static str>),
    /// The ignore callback (`0x6b68b0`).
    Ignore(Option<&'static str>),
    /// The mute callback (`0x6b69d0`).
    Mute(Option<&'static str>),
}

/// The friend list (`[0xc79f98]`), created at game init (`0x6b8990`) and destroyed with the game
/// (`0x6b51b0`); the `/who` answer and the complaint state ride along.
#[derive(Resource)]
pub(crate) struct SocialState {
    friends: Vec<Friend>,
    ignores: Vec<Listed>,
    mutes: Vec<Listed>,
    /// The names each list waits on before it sorts and announces (`+0xd480`, `+0xd7b0`,
    /// `+0xdae0`).
    pending_friends: u32,
    pending_ignores: u32,
    pending_mutes: u32,
    /// The name callbacks linked, in the order they were linked.
    name_waits: Vec<(u64, NameWait)>,
    /// Each list's selection as a guid (`+0xd488`, `+0xd7b8`, `+0xdae8`); 0 is none.
    selected_friend: u64,
    selected_ignore: u64,
    selected_mute: u64,
    /// The `/who` answer's 50 slots and how many the last answer filled (`0xc7bfe0`): a slot past
    /// the count keeps an older answer's row.
    who: Vec<WhoEntry>,
    who_count: usize,
    /// The server's full match count plus the local rows (`0xc7bfe4`).
    who_total: u32,
    /// The last query sent, as `SendWho` keeps it for the battlefield pass (`0x6b5b12` on).
    who_query: WhoRequest,
    /// The `/who` sort chain (`0xc79f9c`), seeded at the list's creation (`0x6b8a64`).
    who_sort: benilla_ui::script::WhoSortChain,
    /// `SetWhoToUI` (`0xc7bfec`), which the Who frame sets on show and clears on hide.
    who_to_ui: bool,
    /// The complaint system's status from `SMSG_FEATURE_SYSTEM_STATUS` (`[0xbceffc]`): 0 off.
    complaint_status: u8,
    /// The players complained about this session, newest first (`0x6b3750`).
    complained: Vec<u64>,
}

impl Default for SocialState {
    fn default() -> Self {
        Self {
            friends: vec![Friend::default(); FRIEND_SLOTS],
            ignores: vec![Listed::default(); LIST_SLOTS],
            mutes: vec![Listed::default(); LIST_SLOTS],
            pending_friends: 0,
            pending_ignores: 0,
            pending_mutes: 0,
            name_waits: Vec::new(),
            selected_friend: 0,
            selected_ignore: 0,
            selected_mute: 0,
            who: vec![WhoEntry::default(); WHO_SLOTS],
            who_count: 0,
            who_total: 0,
            who_query: WhoRequest::default(),
            who_sort: Default::default(),
            who_to_ui: false,
            complaint_status: 0,
            complained: Vec::new(),
        }
    }
}

/// Which of the two guid lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListKind {
    Ignore,
    Mute,
}

impl From<benilla_ui::script::SocialList> for ListKind {
    fn from(list: benilla_ui::script::SocialList) -> Self {
        match list {
            benilla_ui::script::SocialList::Ignore => Self::Ignore,
            benilla_ui::script::SocialList::Mute => Self::Mute,
        }
    }
}

impl SocialState {
    /// Drop the session's state with the game (`0x6b51b0`); the next login builds a fresh list.
    pub(crate) fn clear_session(&mut self) {
        *self = Self::default();
    }

    fn list(&self, kind: ListKind) -> &[Listed] {
        match kind {
            ListKind::Ignore => &self.ignores,
            ListKind::Mute => &self.mutes,
        }
    }

    fn list_mut(&mut self, kind: ListKind) -> &mut Vec<Listed> {
        match kind {
            ListKind::Ignore => &mut self.ignores,
            ListKind::Mute => &mut self.mutes,
        }
    }

    /// Is `guid` on the ignore list? `IsIgnored` with the complaint leg (`0x6b52e0`): an ignored
    /// player's chat and text emotes drop silently, and their duel is declined. At status 2 a
    /// player complained about counts as ignored too.
    pub(crate) fn is_ignored(&self, guid: u64) -> bool {
        guid != 0 && (self.ignores.iter().any(|l| l.guid == guid) || self.complained_ignores(guid))
    }

    /// `IsMuted` (`0x6b5350`), the same complaint leg.
    pub(crate) fn is_muted(&self, guid: u64) -> bool {
        guid != 0 && (self.mutes.iter().any(|l| l.guid == guid) || self.complained_ignores(guid))
    }

    fn complained_ignores(&self, guid: u64) -> bool {
        self.complaint_status == COMPLAINTS_AUTO_IGNORE && self.is_complained(guid)
    }

    /// The complaint system's status; 0 refuses every complaint.
    pub(crate) fn complaint_status(&self) -> u8 {
        self.complaint_status
    }

    /// Whether the player complained about `guid` this session (`0x6b3700`).
    pub(crate) fn is_complained(&self, guid: u64) -> bool {
        guid != 0 && self.complained.contains(&guid)
    }

    /// The complained-about guids, the calendar's mirror.
    pub(crate) fn complained_set(&self) -> std::collections::HashSet<u64> {
        self.complained.iter().copied().collect()
    }

    /// The ring add (`0x6b3750`): to the front, a repeat moved rather than duplicated, the
    /// oldest dropped past 32.
    pub(crate) fn add_complained(&mut self, guid: u64) {
        self.complained.retain(|&g| g != guid);
        self.complained.insert(0, guid);
        self.complained.truncate(MAX_COMPLAINED);
    }

    /// The ignore list as a set, the calendar's filter (`0x5c0104`).
    pub(crate) fn ignored_set(&self) -> std::collections::HashSet<u64> {
        self.ignores
            .iter()
            .filter(|l| l.guid != 0)
            .map(|l| l.guid)
            .collect()
    }

    /// The friend list's guids, which the calendar's complaint gate excludes (`0x5bca34`).
    pub(crate) fn friend_set(&self) -> std::collections::HashSet<u64> {
        self.friends
            .iter()
            .filter(|f| f.guid != 0)
            .map(|f| f.guid)
            .collect()
    }

    /// Is `guid` on the friend list? The friend test (`0x6b3920`), which keeps the guild sign-on
    /// line from announcing a friend twice.
    pub(crate) fn is_friend(&self, guid: u64) -> bool {
        guid != 0 && self.friend(guid).is_some()
    }

    /// The slot holding `guid` (`0x6b3510`); guid 0 is nobody.
    pub(crate) fn friend(&self, guid: u64) -> Option<&Friend> {
        (guid != 0)
            .then(|| self.friends.iter().find(|f| f.guid == guid))
            .flatten()
    }

    fn friend_mut(&mut self, guid: u64) -> Option<&mut Friend> {
        (guid != 0)
            .then(|| self.friends.iter_mut().find(|f| f.guid == guid))
            .flatten()
    }

    /// The slot index lookup that seats (`0x6b3c10`): the guid's slot up to the first empty one,
    /// else that empty slot, its guid set and its connected bit and mark cleared. A full list has
    /// no empty slot, where the reference writes before the array; here nothing is seated.
    fn seat_friend(&mut self, guid: u64) -> Option<&mut Friend> {
        if guid == 0 {
            return None;
        }
        let mut at = None;
        for (i, f) in self.friends.iter().enumerate() {
            if f.guid == guid {
                return self.friends.get_mut(i);
            }
            if f.guid == 0 {
                at = Some(i);
                break;
            }
        }
        let friend = self.friends.get_mut(at?)?;
        friend.guid = guid;
        friend.connected = false;
        friend.deleted = false;
        Some(friend)
    }

    /// The connected write (`0x6b3d10`).
    fn set_connected(&mut self, guid: u64, connected: bool) {
        if let Some(f) = self.friend_mut(guid) {
            f.connected = connected;
        }
    }

    /// The name write (`0x6b3c90`).
    fn set_name(&mut self, guid: u64, name: &str) {
        if let Some(f) = self.friend_mut(guid) {
            f.name = Some(name.to_string());
        }
    }

    /// The removal (`0x6b3b90`): the slot's guid, mark and name cleared, the slot left where it
    /// stands until the next sort.
    fn friend_removed(&mut self, guid: u64) {
        if let Some(f) = self.friend_mut(guid) {
            f.guid = 0;
            f.deleted = false;
            f.name = None;
        }
    }

    /// The Recruit-A-Friend clear (`0x6b3f90`), `SMSG_REFER_A_FRIEND_EXPIRED`'s friend leg.
    pub(crate) fn clear_recruit_a_friend(&mut self, guid: u64) {
        if let Some(f) = self.friend_mut(guid) {
            f.flags &= !benilla_ui::script::friend_flag::RECRUIT_A_FRIEND;
        }
    }

    /// The note write's store (`0x6b5540`), 511 bytes; `false` for a guid no slot holds.
    fn store_note(&mut self, guid: u64, note: &str) -> bool {
        let Some(f) = self.friend_mut(guid) else {
            return false;
        };
        f.note = benilla_ui::script::truncate_bytes(note, 511).to_string();
        true
    }

    /// A slot's deleted mark (`0x6b3880`).
    fn friend_deleted(&self, guid: u64) -> bool {
        self.friend(guid).is_some_and(|f| f.deleted)
    }

    /// The deleted mark write (`0x6b38d0`).
    fn mark_friend_deleted(&mut self, guid: u64) {
        if let Some(f) = self.friend_mut(guid) {
            f.deleted = true;
        }
    }

    /// An ignore or mute slot's deleted mark (`0x6b3e50`, `0x6b3ef0`).
    fn listed_deleted(&self, kind: ListKind, guid: u64) -> bool {
        guid != 0
            && self
                .list(kind)
                .iter()
                .find(|l| l.guid == guid)
                .is_some_and(|l| l.deleted)
    }

    /// Its write (`0x6b3ea0`, `0x6b3f40`).
    fn mark_listed_deleted(&mut self, kind: ListKind, guid: u64) {
        if guid == 0 {
            return;
        }
        if let Some(l) = self.list_mut(kind).iter_mut().find(|l| l.guid == guid) {
            l.deleted = true;
        }
    }

    /// The first empty slot takes `guid` (`0x6b7200`, `0x6b72e0`); `false` with the list full.
    fn seat_listed(&mut self, kind: ListKind, guid: u64) -> bool {
        if guid == 0 {
            return false;
        }
        match self.list_mut(kind).iter_mut().find(|l| l.guid == 0) {
            Some(slot) => {
                *slot = Listed {
                    guid,
                    deleted: false,
                };
                true
            }
            None => false,
        }
    }

    /// The guid's slot emptied (`0x6b6490`, `0x6b6540`); `false` when it is not listed.
    fn unseat_listed(&mut self, kind: ListKind, guid: u64) -> bool {
        if guid == 0 {
            return false;
        }
        match self.list_mut(kind).iter_mut().find(|l| l.guid == guid) {
            Some(slot) => {
                *slot = Listed::default();
                true
            }
            None => false,
        }
    }

    /// The friend sort (`0x6b3960` over all 100 slots): empty slots last, online first, then by
    /// name with unnamed slots after the named.
    fn sort_friends(&mut self) {
        use std::cmp::Ordering;
        self.friends.sort_by(|a, b| match (a.guid, b.guid) {
            (0, 0) => Ordering::Equal,
            (0, _) => Ordering::Greater,
            (_, 0) => Ordering::Less,
            _ => b
                .connected
                .cmp(&a.connected)
                .then_with(|| match (&a.name, &b.name) {
                    (Some(a), Some(b)) => benilla_ui::script::sort_utf8i(a, b),
                    (None, None) => Ordering::Equal,
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                }),
        });
    }

    /// The ignore and mute sort (`0x6b3a60`): empty slots last, then slots with a name record
    /// first, ordered by a byte compare of the full names.
    fn sort_listed(&mut self, kind: ListKind, names: &crate::names::NameCache) {
        use std::cmp::Ordering;
        self.list_mut(kind).sort_by(|a, b| match (a.guid, b.guid) {
            (0, 0) => Ordering::Equal,
            (0, _) => Ordering::Greater,
            (_, 0) => Ordering::Less,
            _ => match (names.peek_full_name(a.guid), names.peek_full_name(b.guid)) {
                (Some(a), Some(b)) => a.cmp(&b),
                (None, None) => Ordering::Equal,
                (None, _) => Ordering::Greater,
                (_, None) => Ordering::Less,
            },
        });
    }

    /// The friend slots up to the first empty one (`0x6b34a0`).
    fn friend_count(&self) -> usize {
        self.friends.iter().take_while(|f| f.guid != 0).count()
    }

    /// `list`'s slots up to the first empty one (`0x6b3630`, `0x6b3680`).
    fn listed_count(&self, kind: ListKind) -> usize {
        self.list(kind).iter().take_while(|l| l.guid != 0).count()
    }

    /// The selection's slot (`0x6b35e0`, `0x6b3800`, `0x6b3840`), -1 with none.
    fn selected_slot(&self, list: Option<ListKind>) -> i32 {
        let at = match list {
            None => {
                let selected = self.selected_friend;
                (selected != 0)
                    .then(|| self.friends.iter().position(|f| f.guid == selected))
                    .flatten()
            }
            Some(kind) => {
                let selected = match kind {
                    ListKind::Ignore => self.selected_ignore,
                    ListKind::Mute => self.selected_mute,
                };
                (selected != 0)
                    .then(|| self.list(kind).iter().position(|l| l.guid == selected))
                    .flatten()
            }
        };
        at.map_or(-1, |i| i as i32)
    }

    /// The selection setters (`0x6b4400`, `0x6b48a0`, `0x6b4950`): the slot's guid, none past the
    /// array.
    fn select(&mut self, list: Option<ListKind>, slot: u32) {
        let slot = slot as usize;
        match list {
            None => self.selected_friend = self.friends.get(slot).map_or(0, |f| f.guid),
            Some(kind) => {
                let guid = self.list(kind).get(slot).map_or(0, |l| l.guid);
                match kind {
                    ListKind::Ignore => self.selected_ignore = guid,
                    ListKind::Mute => self.selected_mute = guid,
                }
            }
        }
    }

    /// The pending count for `wait`'s list.
    fn pending_mut(&mut self, wait: NameWait) -> &mut u32 {
        match wait {
            NameWait::Friend(_) => &mut self.pending_friends,
            NameWait::Ignore(_) => &mut self.pending_ignores,
            NameWait::Mute(_) => &mut self.pending_mutes,
        }
    }

    /// The pending count down (`0x6b3d90`, `0x6b3dd0`, `0x6b3e10`): `true` when it reached zero
    /// here, the step that sorts and announces.
    fn count_down(&mut self, wait: NameWait) -> bool {
        let pending = self.pending_mut(wait);
        match *pending {
            0 => false,
            n => {
                *pending = n - 1;
                n == 1
            }
        }
    }

    /// The rows the 50-row array has left past the answer.
    fn who_room(&self) -> usize {
        WHO_SLOTS.saturating_sub(self.who_count)
    }

    /// A test's seated ignore list.
    #[cfg(test)]
    pub(crate) fn set_ignores_for_test(&mut self, guids: Vec<u64>) {
        self.ignores = vec![Listed::default(); LIST_SLOTS];
        for guid in guids {
            self.seat_listed(ListKind::Ignore, guid);
        }
    }

    /// A test's complaint system status.
    #[cfg(test)]
    pub(crate) fn set_complaint_status_for_test(&mut self, status: u8) {
        self.complaint_status = status;
    }

    /// A test's seated friend list.
    #[cfg(test)]
    pub(crate) fn set_friends_for_test(&mut self, guids: &[u64]) {
        self.friends = vec![Friend::default(); FRIEND_SLOTS];
        for &guid in guids {
            self.seat_friend(guid);
        }
    }
}

/// How many times the subject's name fills a result's message, as the key's suffix names it: none
/// for a bare key, one for `_S`, two for `_SS` (the `|Hplayer:%s|h[%s]|h` link). The display call
/// passes the name twice (`0x6b73a0`'s tail) and the template takes what it names.
fn name_pushes(key: &str) -> usize {
    if key.ends_with("_SS") {
        2
    } else if key.ends_with("_S") {
        1
    } else {
        0
    }
}

/// The social window's session: the lists, the handlers and the verbs' in-call steps.
pub(crate) struct UiSocialPlugin;

impl Plugin for UiSocialPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.init_resource::<SocialState>();
    }
}

#[cfg(test)]
mod tests;
