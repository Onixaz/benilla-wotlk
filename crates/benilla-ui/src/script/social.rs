//! The social API: friends, ignores, voice mutes and `/who` (the friend list's script table,
//! registrar `0xad93d8`). 12340's friend list is engine state the verbs read at the call: the
//! friend array of 100 slots, the ignore and mute arrays of 50, each list's selection as a guid,
//! and the `/who` answer's 50 rows. Here the app keeps them and the verbs read them through the
//! lent view ([`super::LiveState`]); a verb that sends or acts on the app's side does it inside its
//! call ([`super::ScriptCall::Social`]). Where no view is lent, a test's fixture answers.

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{bool_or_default, number_arg, optional_string, string_arg};
use super::get_text::global_text;
use super::who_sort::WhoSortChain;

/// One friend slot as `GetFriendInfo` (`0x6b4130`) reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FriendInfo {
    /// Not a Lua return: the slot's guid, which the removes and the note write send.
    pub guid: u64,
    /// The slot's stored name (`0x6b3c90`), `None` while its name query is out, which answers nil.
    pub name: Option<String>,
    pub level: u32,
    /// The class name off the friend's name record in its gender, else the `ChrClasses` row's;
    /// `None` with no row, which answers `UNKNOWN`.
    pub class: Option<String>,
    /// The zone's name, its parent zone's for a subzone; `None` with no row answers `UNKNOWN`.
    pub area: Option<String>,
    pub connected: bool,
    /// The presence flags last sent ([`friend_flag`]).
    pub flags: u8,
    /// The note; empty answers nil.
    pub note: String,
}

/// The presence flags `GetFriendInfo` reads (`0x6b4130`).
pub mod friend_flag {
    pub const AFK: u8 = 0x2;
    pub const DND: u8 = 0x4;
    pub const RECRUIT_A_FRIEND: u8 = 0x8;
}

/// One `/who` row in `GetWhoInfo`'s order (`0x6b4a80`), names resolved; race comes before class,
/// where the wire has class first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WhoInfo {
    pub name: String,
    pub guild: String,
    pub level: u32,
    /// The race name in the row's gender (`0x715970`), `UNKNOWN`'s text with no `ChrRaces` row.
    pub race: String,
    /// The class name in the row's gender (`0x7159e0`), `UNKNOWN`'s text with no `ChrClasses` row.
    pub class: String,
    /// The `AreaTable` name, `UNKNOWN`'s text with no row.
    pub zone: String,
    /// `ChrClasses` `Filename` (`"WARRIOR"`), the seventh return; `None` with no row.
    pub class_file: Option<String>,
    /// The record names the sort orders by.
    pub records: WhoRecords,
}

/// The `Name_lang` of the record each id names, `None` with no row: the comparator's class, race
/// and zone arms order by these (`0x6b4d17`, `0x6b4d7e`, `0x6b4de2`), not by the gendered names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WhoRecords {
    pub race: Option<String>,
    pub class: Option<String>,
    pub zone: Option<String>,
}

/// The ignore list (`+0xd490`) or the voice mute list (`+0xd7c0`), 50 guid slots each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocialList {
    Ignore,
    Mute,
}

/// A test's social state, read where no view is lent; slots in stored order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SocialState {
    pub friends: Vec<FriendInfo>,
    /// The selected friend's guid (`+0xd488`), 0 for none.
    pub selected_friend: u64,
    /// Each ignored player's guid and full name.
    pub ignores: Vec<(u64, String)>,
    pub selected_ignore: u64,
    pub mutes: Vec<(u64, String)>,
    pub selected_mute: u64,
    /// The complaint system's status (`[0xbceffc]`) and the players complained about.
    pub complaint_status: u8,
    pub complained: Vec<u64>,
    /// The last `/who` answer's rows and the server's full match count.
    pub who: Vec<WhoInfo>,
    pub who_total: u32,
    pub who_sort: WhoSortChain,
    /// `SetWhoToUI`'s flag (`0xc7bfec`).
    pub who_to_ui: bool,
}

impl SocialState {
    fn list(&self, list: SocialList) -> &[(u64, String)] {
        match list {
            SocialList::Ignore => &self.ignores,
            SocialList::Mute => &self.mutes,
        }
    }

    fn selected(&self, list: SocialList) -> u64 {
        match list {
            SocialList::Ignore => self.selected_ignore,
            SocialList::Mute => self.selected_mute,
        }
    }

    fn complained_listed(&self, guid: u64) -> bool {
        self.complaint_status == 2 && self.complained.contains(&guid)
    }
}

/// What a social verb does on the app's side inside its call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocialRequest {
    /// `ShowFriends()` (`0x6b44f0`): `CMSG_CONTACT_LIST` for the friend list.
    RefreshFriends,
    /// `AddFriend` (`0x6b5400`): the Friends tutorial flagged, then `CMSG_ADD_FRIEND` with the name
    /// (304 bytes) and the note (511).
    AddFriend { name: String, note: String },
    /// `CMSG_DEL_FRIEND` for the slot's guid (`0x6b54c0`).
    DelFriend(u64),
    /// The note write's send (`0x6b5540`), after its store and its `FRIENDLIST_UPDATE`.
    SendNotes { guid: u64, note: String },
    /// `CMSG_ADD_IGNORE` with the name.
    AddIgnore(String),
    /// `CMSG_DEL_IGNORE` for the slot's guid (`0x6b60b0`).
    DelIgnore(u64),
    /// `CMSG_VOICE_ADD_IGNORE` with the name.
    AddMute(String),
    /// `CMSG_VOICE_DEL_IGNORE` for the slot's guid (`0x6b6410`).
    DelMute(u64),
    /// `SendWho(filter)` (`0x6b5630`): the raw filter and the five `WHO_TAG_*` texts it parses
    /// against, name, guild, zone, race, class; the parse needs the DBCs, so the app does it.
    Who { filter: String, tags: [String; 5] },
    /// `ComplainChat`'s tail (`0x50dfd0`): a sender complained about already prints
    /// `COMPLAINT_ADDED`, anyone else joins the list and is reported.
    ComplainChat(super::ChatComplaint),
}

impl super::UiScript {
    /// A test's social state, read where no view is lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_social(&mut self, state: SocialState) {
        self.model_mut().fixture_social = state;
    }

    /// A test's social state as the verbs left it.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn social_fixture(&self) -> SocialState {
        self.model_ref().fixture_social.clone()
    }

    /// The social requests queued with no view lent to apply them.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_social_requests(&mut self) -> Vec<SocialRequest> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Social(request) => Some(request.clone()),
            _ => None,
        })
    }
}

/// The friend array's slots (the friend list's `+0x0`).
const MAX_FRIENDS: u32 = 100;
/// The ignore and mute arrays' slots (`+0xd490`, `+0xd7c0`).
const MAX_IGNORES: u32 = 50;

/// `(uint32)lua_tonumber(L, 1) - 1`: the 0-based slot of a 1-based Lua index; 0 and a negative
/// wrap past every list.
fn slot(n: i32) -> u32 {
    (n as u32).wrapping_sub(1)
}

/// The first argument as `lua_isnumber` reads it, a numeric string included.
fn number_of(lua: &Lua, v: &Value) -> Option<i32> {
    lua.coerce_number(v.clone())
        .ok()
        .flatten()
        .map(|n| n as i64 as i32)
}

/// Read through the lent view, else the fixture.
fn read<R>(
    lua: &Lua,
    live: impl FnOnce(&dyn super::LiveState) -> Option<R>,
    fixture: impl FnOnce(&SocialState) -> R,
) -> R {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    read_in(&model, live, fixture)
}

/// [`read`] for a caller holding the model.
fn read_in<R>(
    model: &super::model::Model,
    live: impl FnOnce(&dyn super::LiveState) -> Option<R>,
    fixture: impl FnOnce(&SocialState) -> R,
) -> R {
    match super::read_live(live) {
        Some(Some(r)) => r,
        _ => fixture(&model.fixture_social),
    }
}

/// Write through the lent view, else the fixture.
fn write(
    lua: &Lua,
    live: impl FnOnce(&mut dyn super::LiveState) -> bool,
    fixture: impl FnOnce(&mut SocialState),
) {
    if super::write_live(live) == Some(true) {
        return;
    }
    fixture(&mut crate::script::model_mut_of(lua).fixture_social);
}

/// A social verb's app-side step, inside the call.
fn request(lua: &Lua, request: SocialRequest) {
    super::calls::make(lua, super::ScriptCall::Social(request));
}

/// A name compare as the reference makes it: a case-insensitive UTF-8 compare over the whole name.
fn same_name(a: &str, b: &str) -> bool {
    super::who_sort::cmp_utf8i(a, b) == std::cmp::Ordering::Equal
}

/// The friend in slot `slot` (`0x6b4130`), including an empty slot whose guid is 0.
fn friend_slot(lua: &Lua, slot: u32) -> Option<FriendInfo> {
    read(
        lua,
        |l| l.friend_slot(slot as usize),
        |s| s.friends.get(slot as usize).cloned(),
    )
}

/// The first friend whose stored name matches `name` without case (`0x6b3570`).
fn friend_named(lua: &Lua, name: &str) -> Option<FriendInfo> {
    read(
        lua,
        |l| l.friend_named(name),
        |s| {
            s.friends
                .iter()
                .find(|f| f.name.as_deref().is_some_and(|n| same_name(n, name)))
                .cloned()
        },
    )
}

/// The first friend whose name record's full name matches `name` (`0x6b6e10`'s walk).
fn friend_record_named(lua: &Lua, name: &str) -> Option<u64> {
    read(
        lua,
        |l| l.friend_record_named(name),
        |s| {
            s.friends
                .iter()
                .find(|f| f.guid != 0 && f.name.as_deref().is_some_and(|n| same_name(n, name)))
                .map(|f| f.guid)
        },
    )
}

/// The first `list` slot whose name record's full name matches `name`: its guid and the record's
/// bare name (`0x6b5f70`, `0x6b7040`).
fn listed_record_named(lua: &Lua, list: SocialList, name: &str) -> Option<(u64, String)> {
    read(
        lua,
        |l| l.listed_record_named(list, name),
        |s| {
            s.list(list)
                .iter()
                .find(|(_, n)| same_name(n, name))
                .cloned()
        },
    )
}

/// The guid a name or unit token names (`0x4fb580`): a name record by that name, else the token.
fn token_guid(lua: &Lua, token: &str) -> u64 {
    let by_name = read(
        lua,
        |l| l.name_record_guid(token),
        |s| {
            s.friends
                .iter()
                .filter_map(|f| Some((f.guid, f.name.as_deref()?)))
                .chain(s.ignores.iter().map(|(g, n)| (*g, n.as_str())))
                .chain(s.mutes.iter().map(|(g, n)| (*g, n.as_str())))
                .find(|(_, n)| same_name(n, token))
                .map(|(g, _)| g)
        },
    );
    by_name.unwrap_or_else(|| {
        lua.app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data")
            .token_guid(token)
            .unwrap_or(0)
    })
}

/// `IsIgnored` (`0x6b52e0`, complained-about players counting at status 2) or `IsMuted`
/// (`0x6b5350`, the same complaint leg).
fn listed(lua: &Lua, list: SocialList, guid: u64) -> bool {
    guid != 0
        && read(
            lua,
            |l| l.listed_guid(list, guid),
            |s| s.list(list).iter().any(|(g, _)| *g == guid) || s.complained_listed(guid),
        )
}

impl super::model::Model {
    /// The friend slot holding `guid` (`0x6b3510`); guid 0 is nobody.
    pub(crate) fn friend_of(&self, guid: u64) -> Option<FriendInfo> {
        if guid == 0 {
            return None;
        }
        read_in(
            self,
            |l| l.friend_of(guid),
            |s| s.friends.iter().find(|f| f.guid == guid).cloned(),
        )
    }

    /// Whether an ignore slot's name record matches `name`.
    pub(crate) fn ignore_named(&self, name: &str) -> bool {
        read_in(
            self,
            |l| l.listed_record_named(SocialList::Ignore, name),
            |s| s.ignores.iter().find(|(_, n)| same_name(n, name)).cloned(),
        )
        .is_some()
    }

    /// The complaint system's status (`[0xbceffc]`), 0 off.
    pub(crate) fn complaint_status(&self) -> u8 {
        read_in(self, |l| l.complaint_status(), |s| s.complaint_status)
    }
}

/// The `Is*` trio's shape (`0x6b6c60`, `0x6b6cf0`, `0x6b6d80`): 1 when listed, else nil, always
/// one value. Its argument is read with `lua_tolstring`, so a number is its string.
fn token_verb(lua: &Lua, token: Value, lists: &[SocialList]) -> mlua::Result<Value> {
    let Some(token) = optional_string(lua, &token) else {
        return Ok(Value::Nil);
    };
    let guid = token_guid(lua, &token);
    Ok(super::binding_abi::flag(
        lists.iter().any(|&list| listed(lua, list, guid)),
    ))
}

/// `GetIgnoreName`/`GetMuteName` (`0x6b4620`, `0x6b4760`): the slot's name record as `Name-Realm`,
/// else `UNKNOWN`, for a slot past the list too.
fn listed_name(
    lua: &Lua,
    list: SocialList,
    index: Value,
    usage: &'static str,
) -> mlua::Result<String> {
    let slot = slot(number_arg(lua, index, usage)?);
    let name = (slot < MAX_IGNORES)
        .then(|| {
            read(
                lua,
                |l| l.listed_name(list, slot as usize),
                |s| s.list(list).get(slot as usize).map(|(_, n)| n.clone()),
            )
        })
        .flatten();
    Ok(name.unwrap_or_else(|| global_text(lua, "UNKNOWN")))
}

/// `SetSelectedIgnore`/`SetSelectedMute` (`0x6b48a0`, `0x6b4950`): the slot's guid, or none past
/// the list.
fn select_listed(
    lua: &Lua,
    list: SocialList,
    index: Value,
    usage: &'static str,
) -> mlua::Result<()> {
    let slot = slot(number_arg(lua, index, usage)?);
    write(
        lua,
        |l| l.select_slot(Some(list), slot),
        |s| {
            let guid = s.list(list).get(slot as usize).map_or(0, |(g, _)| *g);
            match list {
                SocialList::Ignore => s.selected_ignore = guid,
                SocialList::Mute => s.selected_mute = guid,
            }
        },
    );
    Ok(())
}

/// `GetSelectedIgnore`/`GetSelectedMute` (`0x6b4a00`, `0x6b4a40`): the selected guid's 1-based
/// slot (`0x6b3800`, `0x6b3840`), 0 with none.
fn selected_listed(lua: &Lua, list: SocialList) -> i64 {
    i64::from(read(
        lua,
        |l| l.selected_slot(Some(list)),
        |s| {
            let guid = s.selected(list);
            (guid != 0)
                .then(|| s.list(list).iter().position(|(g, _)| *g == guid))
                .flatten()
                .map_or(-1, |i| i as i32)
        },
    )) + 1
}

/// Register the social globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // ── The friend list ──
    // GetNumFriends() (`0x6b4060`): the slots up to the first empty one (`0x6b34a0`), then how
    // many of those are online.
    g.set(
        "GetNumFriends",
        lua.create_function(|lua, ()| {
            let (count, online) = read(
                lua,
                |l| l.friend_counts(),
                |s| {
                    let listed = s.friends.iter().take_while(|f| f.guid != 0);
                    let count = listed.clone().count() as u32;
                    (count, listed.filter(|f| f.connected).count() as u32)
                },
            );
            Ok((i64::from(count), i64::from(online)))
        })?,
    )?;

    // GetFriendInfo(index or name) (`0x6b4130`): eight values; an empty slot, a slot past the list
    // or an unlisted name answers nil, 0, UNKNOWN, UNKNOWN, nil, "", nil, nil.
    g.set(
        "GetFriendInfo",
        lua.create_function(|lua, who: Value| {
            let friend = if let Some(n) = number_of(lua, &who) {
                let slot = slot(n);
                (slot <= MAX_FRIENDS)
                    .then(|| friend_slot(lua, slot))
                    .flatten()
            } else if let Value::String(name) = &who {
                friend_named(lua, &name.to_string_lossy())
            } else {
                return Err(mlua::Error::RuntimeError(
                    "Usage: GetFriendInfo(index or name)".into(),
                ));
            };
            let text = |s: &str| lua.create_string(s).map(Value::String);
            let unknown = global_text(lua, "UNKNOWN");
            let Some(friend) = friend else {
                return Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    Value::Integer(0),
                    text(&unknown)?,
                    text(&unknown)?,
                    Value::Nil,
                    text("")?,
                    Value::Nil,
                    Value::Nil,
                ]));
            };
            // DND outranks AFK, and an offline friend has neither.
            let away = if friend.connected && friend.flags & friend_flag::DND != 0 {
                global_text(lua, "CHAT_FLAG_DND")
            } else if friend.connected && friend.flags & friend_flag::AFK != 0 {
                global_text(lua, "CHAT_FLAG_AFK")
            } else {
                String::new()
            };
            Ok(MultiValue::from_vec(vec![
                match &friend.name {
                    Some(name) => text(name)?,
                    None => Value::Nil,
                },
                Value::Integer(i64::from(friend.level)),
                text(friend.class.as_deref().unwrap_or(&unknown))?,
                text(friend.area.as_deref().unwrap_or(&unknown))?,
                super::binding_abi::flag(friend.connected),
                text(&away)?,
                if friend.note.is_empty() {
                    Value::Nil
                } else {
                    text(&friend.note)?
                },
                super::binding_abi::flag(friend.flags & friend_flag::RECRUIT_A_FRIEND != 0),
            ]))
        })?,
    )?;

    // GetSelectedFriend() (`0x6b44b0`): the selected guid's 1-based slot (`0x6b35e0`), 0 with none.
    g.set(
        "GetSelectedFriend",
        lua.create_function(|lua, ()| {
            let slot = read(
                lua,
                |l| l.selected_slot(None),
                |s| {
                    (s.selected_friend != 0)
                        .then(|| s.friends.iter().position(|f| f.guid == s.selected_friend))
                        .flatten()
                        .map_or(-1, |i| i as i32)
                },
            );
            Ok(i64::from(slot) + 1)
        })?,
    )?;

    // SetSelectedFriend(index) (`0x6b4400`): the slot's guid, or none past the list.
    g.set(
        "SetSelectedFriend",
        lua.create_function(|lua, index: Value| {
            let slot = slot(number_arg(lua, index, "Usage: SetSelectedFriend(index)")?);
            write(
                lua,
                |l| l.select_slot(None, slot),
                |s| s.selected_friend = s.friends.get(slot as usize).map_or(0, |f| f.guid),
            );
            Ok(())
        })?,
    )?;

    g.set(
        "ShowFriends",
        lua.create_function(|lua, ()| {
            request(lua, SocialRequest::RefreshFriends);
            Ok(())
        })?,
    )?;

    // AddFriend(name[, note]) (`0x6b6af0`): sent as given, a blank name too; the note is read only
    // when it passes `lua_isstring`.
    g.set(
        "AddFriend",
        lua.create_function(|lua, (name, note): (Value, Value)| {
            if let Some(name) = optional_string(lua, &name) {
                let note = optional_string(lua, &note).unwrap_or_default();
                request(lua, SocialRequest::AddFriend { name, note });
            }
            Ok(())
        })?,
    )?;

    // AddOrRemoveFriend(name[, note]) (`0x6b7b70` -> `0x6b6e10`): a friend whose name record
    // matches is removed, else the name is added.
    g.set(
        "AddOrRemoveFriend",
        lua.create_function(|lua, (name, note): (Value, Value)| {
            let Some(name) = optional_string(lua, &name) else {
                return Ok(());
            };
            let note = optional_string(lua, &note).unwrap_or_default();
            match friend_record_named(lua, &name) {
                Some(guid) => request(lua, SocialRequest::DelFriend(guid)),
                None => request(lua, SocialRequest::AddFriend { name, note }),
            }
            Ok(())
        })?,
    )?;

    // RemoveFriend(index or name) (`0x6b7bd0`): a listed slot below 100 sends its guid; a name
    // matches the stored names, else `ERR_FRIEND_NOT_FOUND` (`0x6b6f00`).
    g.set(
        "RemoveFriend",
        lua.create_function(|lua, who: Value| {
            if let Some(n) = number_of(lua, &who) {
                let slot = slot(n);
                if let Some(f) = (slot < MAX_FRIENDS)
                    .then(|| friend_slot(lua, slot))
                    .flatten()
                    .filter(|f| f.guid != 0)
                {
                    request(lua, SocialRequest::DelFriend(f.guid));
                }
                return Ok(());
            }
            let Value::String(name) = &who else {
                return Err(mlua::Error::RuntimeError(
                    "Usage: RemoveFriend([\"name\"] or [index])".into(),
                ));
            };
            match friend_named(lua, &name.to_string_lossy()) {
                Some(f) => request(lua, SocialRequest::DelFriend(f.guid)),
                None => crate::script::ui_errors::show_now(lua, "ERR_FRIEND_NOT_FOUND"),
            }
            Ok(())
        })?,
    )?;

    // SetFriendNotes(index or name, notes) (`0x6b7c90`): a listed slot below 100, or the friend a
    // stored name matches (`0x6b6f70`, else `ERR_FRIEND_NOT_FOUND`), takes the note write
    // (`0x6b5540`): the note stored (511 bytes), `FRIENDLIST_UPDATE`, then the send.
    g.set(
        "SetFriendNotes",
        lua.create_function(|lua, (who, notes): (Value, Value)| {
            const USAGE: &str = "Usage: SetFriendNotes([\"name\"] or [index], [\"notes\"])";
            let notes = string_arg(lua, notes, USAGE)?;
            let guid = if let Some(n) = number_of(lua, &who) {
                let slot = slot(n);
                (slot < MAX_FRIENDS)
                    .then(|| friend_slot(lua, slot))
                    .flatten()
                    .filter(|f| f.guid != 0)
                    .map(|f| f.guid)
            } else if let Value::String(name) = &who {
                let Some(f) = friend_named(lua, &name.to_string_lossy()) else {
                    crate::script::ui_errors::show_now(lua, "ERR_FRIEND_NOT_FOUND");
                    return Ok(());
                };
                Some(f.guid)
            } else {
                return Err(mlua::Error::RuntimeError(USAGE.into()));
            };
            let Some(guid) = guid else {
                return Ok(());
            };
            let note = truncate_bytes(&notes, 511).to_string();
            write(
                lua,
                |l| l.store_friend_note(guid, &note),
                |s| {
                    if let Some(f) = s.friends.iter_mut().find(|f| f.guid == guid) {
                        f.note = note.clone();
                    }
                },
            );
            super::tick::fire_event_into(lua, "FRIENDLIST_UPDATE", Vec::new());
            request(lua, SocialRequest::SendNotes { guid, note });
            Ok(())
        })?,
    )?;

    // ── The ignore and mute lists ──
    // GetNumIgnores() / GetNumMutes() (`0x6b4560`, `0x6b45c0`): the slots up to the first empty one.
    for (verb, list) in [
        ("GetNumIgnores", SocialList::Ignore),
        ("GetNumMutes", SocialList::Mute),
    ] {
        g.set(
            verb,
            lua.create_function(move |lua, ()| {
                Ok(i64::from(read(
                    lua,
                    |l| l.listed_count(list),
                    |s| s.list(list).iter().take_while(|(g, _)| *g != 0).count() as u32,
                )))
            })?,
        )?;
    }

    g.set(
        "GetIgnoreName",
        lua.create_function(|lua, index: Value| {
            listed_name(
                lua,
                SocialList::Ignore,
                index,
                "Usage: GetIgnoreName(index)",
            )
        })?,
    )?;
    g.set(
        "GetMuteName",
        lua.create_function(|lua, index: Value| {
            listed_name(lua, SocialList::Mute, index, "Usage: GetMuteName(index)")
        })?,
    )?;

    // GetMuteStatus(nameOrUnit[, channel]) (`0x4fcdf0`): 1 for a player ignored or muted
    // (`0x6b53b0`), the argument a name record's name, else a unit token (`0x4fb580`); no value,
    // not an error, without a string (`0x4fce0d`). A voice-channel squelch also answers 1, and
    // benilla joins no voice channel.
    g.set(
        "GetMuteStatus",
        lua.create_function(|lua, args: MultiValue| {
            let arg = match args.into_iter().next() {
                Some(v @ (Value::String(_) | Value::Integer(_) | Value::Number(_))) => v,
                _ => return Ok(MultiValue::new()),
            };
            let listed = token_verb(lua, arg, &[SocialList::Ignore, SocialList::Mute])?;
            Ok(MultiValue::from_vec(vec![listed]))
        })?,
    )?;

    // IsIgnored / IsMuted / IsIgnoredOrMuted(token) (`0x6b6c60`, `0x6b6cf0`, `0x6b6d80`).
    g.set(
        "IsIgnored",
        lua.create_function(|lua, token: Value| token_verb(lua, token, &[SocialList::Ignore]))?,
    )?;
    g.set(
        "IsMuted",
        lua.create_function(|lua, token: Value| token_verb(lua, token, &[SocialList::Mute]))?,
    )?;
    g.set(
        "IsIgnoredOrMuted",
        lua.create_function(|lua, token: Value| {
            token_verb(lua, token, &[SocialList::Ignore, SocialList::Mute])
        })?,
    )?;

    // UnitIsTalking(nameOrUnit) (`0x7df0b0`): 1 for a player speaking in a voice channel; nil, as
    // benilla joins none, and no value without a string.
    g.set(
        "UnitIsTalking",
        lua.create_function(|_, args: MultiValue| {
            Ok(match args.into_iter().next() {
                Some(Value::String(_) | Value::Integer(_) | Value::Number(_)) => {
                    MultiValue::from_vec(vec![Value::Nil])
                }
                _ => MultiValue::new(),
            })
        })?,
    )?;

    g.set(
        "GetSelectedIgnore",
        lua.create_function(|lua, ()| Ok(selected_listed(lua, SocialList::Ignore)))?,
    )?;
    g.set(
        "SetSelectedIgnore",
        lua.create_function(|lua, index: Value| {
            select_listed(
                lua,
                SocialList::Ignore,
                index,
                "Usage: SetSelectedIgnore(index)",
            )
        })?,
    )?;
    g.set(
        "GetSelectedMute",
        lua.create_function(|lua, ()| Ok(selected_listed(lua, SocialList::Mute)))?,
    )?;
    g.set(
        "SetSelectedMute",
        lua.create_function(|lua, index: Value| {
            select_listed(
                lua,
                SocialList::Mute,
                index,
                "Usage: SetSelectedMute(index)",
            )
        })?,
    )?;

    // AddIgnore(name) (`0x6b6c00` -> `0x6b5f70`): a slot whose name record matches prints
    // `ERR_IGNORE_ALREADY_S` with the record's bare name, anyone else is sent (255 bytes).
    // AddMute (`0x6b62c0`, 304 bytes) is its voice twin.
    g.set(
        "AddIgnore",
        lua.create_function(|lua, name: Value| add_listed(lua, name, SocialList::Ignore))?,
    )?;
    g.set(
        "AddMute",
        lua.create_function(|lua, name: Value| add_listed(lua, name, SocialList::Mute))?,
    )?;

    // AddOrDelIgnore(name) (`0x6b5de0`): removes a slot whose name record matches, else sends the
    // name as given. AddOrDelMute (`0x6b6130`) is its voice twin.
    g.set(
        "AddOrDelIgnore",
        lua.create_function(|lua, name: Value| toggle_listed(lua, name, SocialList::Ignore))?,
    )?;
    g.set(
        "AddOrDelMute",
        lua.create_function(|lua, name: Value| toggle_listed(lua, name, SocialList::Mute))?,
    )?;

    // DelIgnore(name) (`0x6b7040`): a slot whose name record matches is removed, else
    // `ERR_IGNORE_NOT_FOUND`. DelMute (`0x6b7120`) is its voice twin.
    g.set(
        "DelIgnore",
        lua.create_function(|lua, name: Value| del_listed(lua, name, SocialList::Ignore))?,
    )?;
    g.set(
        "DelMute",
        lua.create_function(|lua, name: Value| del_listed(lua, name, SocialList::Mute))?,
    )?;

    // ── /who ──
    // GetNumWhoResults() (`0x6b33d0`): the kept rows, then the server's full match count.
    g.set(
        "GetNumWhoResults",
        lua.create_function(|lua, ()| {
            let (shown, total) = read(
                lua,
                |l| l.who_counts(),
                |s| (s.who.len() as u32, s.who_total),
            );
            Ok((i64::from(shown), i64::from(total)))
        })?,
    )?;

    // GetWhoInfo(index) (`0x6b4a80`): seven values, the names resolved at the call.
    g.set(
        "GetWhoInfo",
        lua.create_function(|lua, index: Value| {
            let slot = slot(number_arg(lua, index, "Usage: GetWhoInfo(index)")?) as usize;
            let unknown = global_text(lua, "UNKNOWN");
            let row = read(
                lua,
                |l| l.who_row(slot, &unknown),
                |s| s.who.get(slot).cloned(),
            );
            // Past the rows, seven values with a level of 0 (`0x6b4c40`).
            let Some(row) = row else {
                let mut values = vec![Value::Nil; 7];
                values[2] = Value::Integer(0);
                return Ok(MultiValue::from_vec(values));
            };
            let text = |s: &str| lua.create_string(s).map(Value::String);
            Ok(MultiValue::from_vec(vec![
                text(&row.name)?,
                text(&row.guild)?,
                Value::Integer(i64::from(row.level)),
                text(&row.race)?,
                text(&row.class)?,
                text(&row.zone)?,
                match &row.class_file {
                    Some(file) => text(file)?,
                    None => Value::Nil,
                },
            ]))
        })?,
    )?;

    // SendWho(filter) (`0x6b6b50`): `lua_isstring` or the usage error, then the parse and send.
    g.set(
        "SendWho",
        lua.create_function(|lua, filter: Value| {
            let filter = string_arg(lua, filter, "Usage: SendWho(\"filter\")")?;
            let tags = [
                "WHO_TAG_NAME",
                "WHO_TAG_GUILD",
                "WHO_TAG_ZONE",
                "WHO_TAG_RACE",
                "WHO_TAG_CLASS",
            ]
            .map(|key| global_text(lua, key));
            request(lua, SocialRequest::Who { filter, tags });
            Ok(())
        })?,
    )?;

    // SortWho(sortType) (`0x6b4eb0`): promotes the key in the seven-slot chain, reversing it if it
    // is already in front, sorts the rows, and fires `WHO_LIST_UPDATE` (`0x6b5017`), so the list
    // redraws before the click's sound. Returns nothing; an argument neither string nor number
    // raises (`0x6b4eba`).
    g.set(
        "SortWho",
        lua.create_function(|lua, sort_type: Value| {
            let sort_type = string_arg(lua, sort_type, "Usage: SortWho(\"type\")")?;
            write(
                lua,
                |l| l.sort_who(&sort_type),
                |s| {
                    s.who_sort.promote(&sort_type);
                    s.who_sort.sort(&mut s.who);
                },
            );
            super::tick::fire_event_into(lua, "WHO_LIST_UPDATE", Vec::new());
            Ok(())
        })?,
    )?;

    // SetWhoToUI(flag) (`0x6b3430`): the Who frame passes 1 on show and 0 on hide; the flag is the
    // bool-or-default read with default 0.
    g.set(
        "SetWhoToUI",
        lua.create_function(|lua, flag: Value| {
            let on = bool_or_default(Some(&flag), false);
            write(lua, |l| l.set_who_to_ui(on), |s| s.who_to_ui = on);
            Ok(())
        })?,
    )?;

    Ok(())
}

/// `AddIgnore`/`AddMute`: a listed name prints its `already` line with the record's bare name,
/// else the add goes out; a non-string sends nothing.
fn add_listed(lua: &Lua, name: Value, list: SocialList) -> mlua::Result<()> {
    let Some(name) = optional_string(lua, &name) else {
        return Ok(());
    };
    match listed_record_named(lua, list, &name) {
        Some((_, bare)) => crate::script::ui_errors::show_now_s(
            lua,
            match list {
                SocialList::Ignore => "ERR_IGNORE_ALREADY_S",
                SocialList::Mute => "ERR_VOICE_IGNORE_ALREADY_S",
            },
            bare,
        ),
        // The copies into 256 and 305 bytes before the send (`0x6b5f70`, `0x6b62c0`).
        None => request(
            lua,
            match list {
                SocialList::Ignore => SocialRequest::AddIgnore(truncate_bytes(&name, 255).into()),
                SocialList::Mute => SocialRequest::AddMute(truncate_bytes(&name, 304).into()),
            },
        ),
    }
    Ok(())
}

/// `AddOrDelIgnore`/`AddOrDelMute`: the remove for a listed name, else the add, uncut.
fn toggle_listed(lua: &Lua, name: Value, list: SocialList) -> mlua::Result<()> {
    let Some(name) = optional_string(lua, &name) else {
        return Ok(());
    };
    let call = match (listed_record_named(lua, list, &name), list) {
        (Some((guid, _)), SocialList::Ignore) => SocialRequest::DelIgnore(guid),
        (Some((guid, _)), SocialList::Mute) => SocialRequest::DelMute(guid),
        (None, SocialList::Ignore) => SocialRequest::AddIgnore(name),
        (None, SocialList::Mute) => SocialRequest::AddMute(name),
    };
    request(lua, call);
    Ok(())
}

/// `DelIgnore`/`DelMute`: the remove for a listed name, else the not-found line.
fn del_listed(lua: &Lua, name: Value, list: SocialList) -> mlua::Result<()> {
    let Some(name) = optional_string(lua, &name) else {
        return Ok(());
    };
    match (listed_record_named(lua, list, &name), list) {
        (Some((guid, _)), SocialList::Ignore) => request(lua, SocialRequest::DelIgnore(guid)),
        (Some((guid, _)), SocialList::Mute) => request(lua, SocialRequest::DelMute(guid)),
        (None, SocialList::Ignore) => {
            crate::script::ui_errors::show_now(lua, "ERR_IGNORE_NOT_FOUND")
        }
        (None, SocialList::Mute) => {
            crate::script::ui_errors::show_now(lua, "ERR_VOICE_IGNORE_NOT_FOUND")
        }
    }
    Ok(())
}

/// A string copy into a buffer of `max + 1`: at most `max` bytes, cut on a character boundary.
pub fn truncate_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests;
