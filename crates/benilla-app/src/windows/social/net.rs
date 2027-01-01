//! The social packet handlers: the contact lists (`0x6b7dd0`), the result codes (`0x6b73a0`),
//! `/who` (`0x6b8720`) and the complaint system's two packets, each applying its writes and raising
//! its events and lines at 12340's step with the `World` lent; and the friend list's name callbacks
//! (`0x6b6760`, `0x6b68b0`, `0x6b69d0`), run once a name it waited on lands.

use benilla_protocol::messages::{
    contact_flag, friend_result, ContactList, FriendStatusUpdate, WhoResults,
};
use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::prelude::*;

use super::{ListKind, NameWait, SocialState};
use crate::net::NetHandlerApp;
use crate::units::names::NameCache;
use benilla_session::net::{ClientCommand, NetCommands};
use benilla_ui::frames::action::errors::UiError;

/// Register the handlers, one per kind, and the session-end listener.
pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.net_handler(K::ContactList, on_contact_list)
        .net_handler(K::FriendStatus, on_friend_status)
        .net_handler(K::ComplaintStatus, on_complaint_status)
        .net_handler(K::ComplaintResult, on_complaint_result)
        .net_handler(K::WhoResults, on_who)
        .net_handler(K::Disconnected, on_session_end);
}

fn on_contact_list(In(ev): In<SessionEvent>, world: &mut World) {
    if let SessionEvent::ContactList(list) = ev {
        contact_list(world, list);
    }
}

fn on_friend_status(In(ev): In<SessionEvent>, world: &mut World) {
    if let SessionEvent::FriendStatus(update) = ev {
        friend_status(world, update);
    }
}

fn on_who(In(ev): In<SessionEvent>, world: &mut World) {
    if let SessionEvent::WhoResults(results) = ev {
        who(world, results);
    }
}

/// `SMSG_FEATURE_SYSTEM_STATUS` (`0x6e3f39`).
fn on_complaint_status(In(ev): In<SessionEvent>, mut social: ResMut<SocialState>) {
    if let SessionEvent::ComplaintStatus { status } = ev {
        debug!("complaint system status {status}");
        social.complaint_status = status;
    }
}

/// `SMSG_COMPLAIN_RESULT` (`0x6e3e94`): result 1 turns the system off; reason 12 is the
/// calendar's, whose error line the calendar shows; any other prints `COMPLAINT_ADDED` as a system
/// line (`0x6e3ed6`).
fn on_complaint_result(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::ComplaintResult(r) = ev else {
        return;
    };
    debug!("complaint result {} reason {}", r.result, r.reason);
    if r.result == 1 {
        if let Some(mut social) = world.get_resource_mut::<SocialState>() {
            social.complaint_status = 0;
        }
    }
    if r.reason == 12 {
        crate::windows::calendar::complaint_added(world);
    } else {
        complaint_added_line(world, false);
    }
}

/// `COMPLAINT_ADDED` added as a system line: in a handler's step, or inside a verb's call.
pub(super) fn complaint_added_line(world: &mut World, in_call: bool) {
    let text = global_text(world, "COMPLAINT_ADDED");
    if in_call {
        crate::windows::chat::add_chat_line_in_call(world, 0, text);
    } else {
        crate::windows::chat::add_chat_line_now(world, 0, text);
    }
}

/// A second handler on the session end, after the bridge's own teardown: the game's friend list
/// goes with it (`0x6b51b0`).
fn on_session_end(
    In(_): In<SessionEvent>,
    mut social: ResMut<SocialState>,
    mut name_waits: Option<ResMut<crate::units::names::NameWaits>>,
) {
    social.clear_session();
    if let Some(waits) = name_waits.as_deref_mut() {
        waits.cancel(|w| matches!(w, crate::units::names::NameWait::Social(_)));
    }
}

/// The VM's string for `key` (`0x819d40`), `""` with none.
fn global_text(world: &mut World, key: &str) -> String {
    crate::ui_host::script::live::with_live_world(world, |s| s.engine_text(key)).unwrap_or_default()
}

/// Raise `event` at this step.
fn raise(world: &mut World, event: &'static str) {
    crate::ui_host::script::safe_world::raise(world, event, Vec::new());
}

/// Show `line` at this step: its sound, its chat add and its event before the handler goes on
/// (`0x5216f0`).
fn line(world: &mut World, line: UiError) {
    crate::windows::action::show_line_in_world(world, "ui_social", line);
    crate::ui_host::script::live::fire_handler_events(world);
}

/// A result line naming `name` as often as its key's suffix asks.
fn named_line(key: &'static str, name: &str) -> UiError {
    UiError::strings(key, &vec![name; super::name_pushes(key)])
}

/// The name record's lookup with a callback (`0x67d770`): the cached full name, else the callback
/// linked and the name asked.
fn lookup(world: &mut World, guid: u64, wait: NameWait) -> Option<String> {
    let name = {
        let names = world.get_resource::<NameCache>()?;
        match world.get_resource::<NetCommands>() {
            Some(commands) => names.full_name_record(guid, commands),
            None => names.peek_full_name(guid),
        }
    };
    if name.is_none() {
        if let Some(mut waits) = world.get_resource_mut::<crate::units::names::NameWaits>() {
            waits.wait(
                crate::units::names::NameKey::Player(guid),
                crate::units::names::NameWait::Social(wait),
            );
        }
    }
    name
}

/// Edit the friend list.
fn with_social<R>(world: &mut World, f: impl FnOnce(&mut SocialState) -> R) -> Option<R> {
    world
        .get_resource_mut::<SocialState>()
        .map(|mut s| f(&mut s))
}

/// The friend sort and `FRIENDLIST_UPDATE` (`0x6b3960`).
fn sort_friends(world: &mut World) {
    with_social(world, SocialState::sort_friends);
    raise(world, "FRIENDLIST_UPDATE");
}

/// The ignore or mute sort and its event (`0x6b3a30`, `0x6b3b60`).
fn sort_listed(world: &mut World, kind: ListKind) {
    world.resource_scope(|world, mut social: Mut<SocialState>| {
        if let Some(names) = world.get_resource::<NameCache>() {
            social.sort_listed(kind, names);
        }
    });
    raise(
        world,
        match kind {
            ListKind::Ignore => "IGNORELIST_UPDATE",
            ListKind::Mute => "MUTELIST_UPDATE",
        },
    );
}

/// The list's sort and event once nothing it waits on is pending.
fn sort_if_named(world: &mut World, wait: NameWait) {
    let Some(pending) = with_social(world, |s| *s.pending_mut(wait)) else {
        return;
    };
    if pending != 0 {
        return;
    }
    match wait {
        NameWait::Friend(_) => sort_friends(world),
        NameWait::Ignore(_) => sort_listed(world, ListKind::Ignore),
        NameWait::Mute(_) => sort_listed(world, ListKind::Mute),
    }
}

/// The calendar's ignore step (`0x6b724b`, `0x6b64dc`, `0x6b80b4`): its day lists rebuilt over
/// the list as it stands, and `CALENDAR_UPDATE_PENDING_INVITES`.
fn calendar_ignore_moved(world: &mut World) {
    let Some((ignored, friends)) = with_social(world, |s| (s.ignored_set(), s.friend_set())) else {
        return;
    };
    crate::ui_host::script::safe_world::lend(world, |s| s.calendar_ignore_moved(ignored, friends));
}

/// Send `command`.
fn send(world: &World, command: ClientCommand) {
    if let Some(commands) = world.get_resource::<NetCommands>() {
        let _ = commands.0.send(command);
    }
}

/// `SMSG_CONTACT_LIST` (`0x6b7dd0`): each list the mask names is refilled from the entries
/// carrying its bit, a friend's name taken from its record or waited on, an ignore told to the
/// calendar as it is seated; then each refilled list with no name pending sorts and announces.
/// The friend refill rewrites slots from the first on and clears every slot's name, so a slot
/// past the new count keeps its old guid.
pub(crate) fn contact_list(world: &mut World, list: ContactList) {
    let on = |flag: u32| list.mask & flag != 0;
    with_social(world, |s| {
        if on(contact_flag::FRIEND) {
            for f in &mut s.friends {
                f.name = None;
            }
        }
        if on(contact_flag::IGNORED) {
            s.ignores.fill(Default::default());
        }
        if on(contact_flag::MUTED) {
            s.mutes.fill(Default::default());
        }
    });
    let mut seated = 0usize;
    for c in list.contacts {
        if c.flags & contact_flag::FRIEND != 0
            && on(contact_flag::FRIEND)
            && seated < super::FRIEND_SLOTS
        {
            with_social(world, |s| {
                let f = &mut s.friends[seated];
                f.flags = c.status;
                f.guid = c.guid;
                f.area = c.area;
                f.level = c.level;
                f.connected = c.status != 0;
                f.deleted = false;
                f.class = c.class;
                f.note = benilla_ui::script::truncate_bytes(&c.note, 511).to_string();
            });
            match lookup(world, c.guid, NameWait::Friend(None)) {
                Some(name) => {
                    with_social(world, |s| s.friends[seated].name = Some(name));
                }
                None => {
                    with_social(world, |s| s.pending_friends += 1);
                }
            }
            seated += 1;
        }
        if c.flags & list.mask & contact_flag::IGNORED != 0 {
            if with_social(world, |s| s.seat_listed(ListKind::Ignore, c.guid)) == Some(true) {
                calendar_ignore_moved(world);
            }
            if lookup(world, c.guid, NameWait::Ignore(None)).is_none() {
                with_social(world, |s| s.pending_ignores += 1);
            }
        }
        if c.flags & list.mask & contact_flag::MUTED != 0 {
            with_social(world, |s| s.seat_listed(ListKind::Mute, c.guid));
            if lookup(world, c.guid, NameWait::Mute(None)).is_none() {
                with_social(world, |s| s.pending_mutes += 1);
            }
        }
    }
    if on(contact_flag::FRIEND) {
        sort_if_named(world, NameWait::Friend(None));
    }
    if on(contact_flag::IGNORED) {
        sort_if_named(world, NameWait::Ignore(None));
    }
    if on(contact_flag::MUTED) {
        sort_if_named(world, NameWait::Mute(None));
    }
}

/// A result code's line (`0x6b73a0`) and whether it names the subject; `None` prints nothing.
pub(super) fn result_line(result: u8) -> Option<(&'static str, bool)> {
    use friend_result as R;
    Some(match result {
        R::DB_ERROR | R::NOT_FOUND => ("ERR_FRIEND_NOT_FOUND", false),
        R::LIST_FULL => ("ERR_FRIEND_LIST_FULL", false),
        R::ONLINE => ("ERR_FRIEND_ONLINE_SS", true),
        R::OFFLINE => ("ERR_FRIEND_OFFLINE_S", true),
        R::REMOVED => ("ERR_FRIEND_REMOVED_S", true),
        R::ADDED_ONLINE | R::ADDED_OFFLINE => ("ERR_FRIEND_ADDED_S", true),
        R::ALREADY => ("ERR_FRIEND_ALREADY_S", true),
        R::SELF => ("ERR_FRIEND_SELF", false),
        R::ENEMY => ("ERR_FRIEND_WRONG_FACTION", false),
        R::IGNORE_FULL => ("ERR_IGNORE_FULL", false),
        R::IGNORE_SELF => ("ERR_IGNORE_SELF", false),
        R::IGNORE_NOT_FOUND => ("ERR_IGNORE_NOT_FOUND", false),
        R::IGNORE_ALREADY => ("ERR_IGNORE_ALREADY_S", true),
        R::IGNORE_ADDED => ("ERR_IGNORE_ADDED_S", true),
        R::IGNORE_REMOVED => ("ERR_IGNORE_REMOVED_S", true),
        R::IGNORE_AMBIGUOUS => ("ERR_IGNORE_AMBIGUOUS", false),
        R::MUTE_FULL => ("ERR_VOICE_IGNORE_FULL", false),
        R::MUTE_SELF => ("ERR_VOICE_IGNORE_SELF", false),
        R::MUTE_NOT_FOUND => ("ERR_VOICE_IGNORE_NOT_FOUND", false),
        R::MUTE_ALREADY => ("ERR_VOICE_IGNORE_ALREADY_S", true),
        R::MUTE_ADDED => ("ERR_VOICE_IGNORE_ADDED_S", true),
        R::MUTE_REMOVED => ("ERR_VOICE_IGNORE_REMOVED_S", true),
        R::MUTE_AMBIGUOUS => ("ERR_VOICE_IGNORE_AMBIGUOUS", false),
        R::SILENT | R::FLAGS_CHANGED | R::AREA_CHANGED => return None,
        // The switch's default arm.
        _ => ("ERR_FRIEND_ERROR", false),
    })
}

/// `SMSG_FRIEND_STATUS` (`0x6b73a0`): a refusal shows its line; a change writes its list, then
/// looks up the subject's name with its list's callback; with the name cached the list sorts and
/// announces, then the line shows the name; with none, the list waits on one more name. A removal
/// of a slot marked deleted shows the deleted line instead, with no lookup and no sort.
pub(crate) fn friend_status(world: &mut World, u: FriendStatusUpdate) {
    use friend_result as R;
    let guid = u.guid;
    let Some((key, named)) = result_line(u.result) else {
        // The flags and area updates write the slot and announce, with no line (`0x6b78e1`).
        let wrote = with_social(world, |s| match (u.result, s.friend_mut(guid)) {
            (R::FLAGS_CHANGED, Some(f)) => {
                f.flags = u.status.unwrap_or(f.flags);
            }
            (R::AREA_CHANGED, Some(f)) => {
                f.area = u.area.unwrap_or(f.area);
            }
            _ => {}
        });
        if wrote.is_some() && matches!(u.result, R::FLAGS_CHANGED | R::AREA_CHANGED) {
            raise(world, "FRIENDLIST_UPDATE");
        }
        return;
    };
    if !named {
        return line(world, UiError::key(key));
    }
    let wait = match u.result {
        R::ONLINE => {
            with_social(world, |s| {
                if let (Some(f), Some(o)) = (s.friend_mut(guid), u.online) {
                    f.flags = o.status;
                    f.area = o.area;
                    f.level = o.level;
                    f.class = o.class;
                }
                s.set_connected(guid, true);
            });
            NameWait::Friend(Some(key))
        }
        R::OFFLINE => {
            with_social(world, |s| s.set_connected(guid, false));
            NameWait::Friend(Some(key))
        }
        R::REMOVED => {
            let deleted = with_social(world, |s| {
                let deleted = s.friend_deleted(guid);
                s.friend_removed(guid);
                deleted
            })
            .unwrap_or(false);
            // `0x6b73a0` -> `0x715530` -> `0x71554d`: refresh the friend's nameplate bar colour.
            crate::units::vplates::colour_watch(world, guid);
            if deleted {
                return line(world, UiError::key("ERR_FRIEND_DELETED"));
            }
            NameWait::Friend(Some(key))
        }
        R::ADDED_ONLINE | R::ADDED_OFFLINE => {
            with_social(world, |s| {
                if let Some(f) = s.seat_friend(guid) {
                    f.note =
                        benilla_ui::script::truncate_bytes(u.note.as_deref().unwrap_or(""), 511)
                            .to_string();
                    if let Some(o) = u.online {
                        f.flags = o.status;
                        f.area = o.area;
                        f.level = o.level;
                        f.class = o.class;
                    }
                }
                s.set_connected(guid, u.result == R::ADDED_ONLINE);
            });
            // `0x6b73a0` -> `0x715530` -> `0x71554d`: refresh the friend's nameplate bar colour.
            crate::units::vplates::colour_watch(world, guid);
            NameWait::Friend(Some(key))
        }
        R::ALREADY => {
            with_social(world, |s| {
                s.seat_friend(guid);
            });
            NameWait::Friend(Some(key))
        }
        R::IGNORE_ALREADY => NameWait::Ignore(Some(key)),
        R::MUTE_ALREADY => NameWait::Mute(Some(key)),
        R::IGNORE_ADDED => {
            listed_added(world, ListKind::Ignore, guid);
            NameWait::Ignore(Some(key))
        }
        R::MUTE_ADDED => {
            listed_added(world, ListKind::Mute, guid);
            NameWait::Mute(Some(key))
        }
        R::IGNORE_REMOVED | R::MUTE_REMOVED => {
            let kind = if u.result == R::IGNORE_REMOVED {
                ListKind::Ignore
            } else {
                ListKind::Mute
            };
            let deleted = with_social(world, |s| s.listed_deleted(kind, guid)).unwrap_or(false);
            listed_removed(world, kind, guid);
            if deleted {
                return line(
                    world,
                    UiError::key(match kind {
                        ListKind::Ignore => "ERR_IGNORE_DELETED",
                        ListKind::Mute => "ERR_VOICE_IGNORE_DELETED",
                    }),
                );
            }
            match kind {
                ListKind::Ignore => NameWait::Ignore(Some(key)),
                ListKind::Mute => NameWait::Mute(Some(key)),
            }
        }
        _ => return line(world, UiError::key(key)),
    };
    let Some(name) = lookup(world, guid, wait) else {
        with_social(world, |s| *s.pending_mut(wait) += 1);
        return;
    };
    if key == "ERR_FRIEND_ADDED_S" {
        with_social(world, |s| s.set_name(guid, &name));
    }
    match wait {
        NameWait::Friend(_) => sort_friends(world),
        NameWait::Ignore(_) => sort_listed(world, ListKind::Ignore),
        NameWait::Mute(_) => sort_listed(world, ListKind::Mute),
    }
    line(world, named_line(key, &name));
}

/// An ignore or mute added (`0x6b7200`, `0x6b72e0`): the guid takes the first empty slot, an
/// ignore tells the calendar, and the name is looked up with no line; with nothing pending the
/// list sorts and announces. A full list seats nothing and looks up nothing.
fn listed_added(world: &mut World, kind: ListKind, guid: u64) {
    if with_social(world, |s| s.seat_listed(kind, guid)) != Some(true) {
        return;
    }
    if kind == ListKind::Ignore {
        calendar_ignore_moved(world);
    }
    let wait = match kind {
        ListKind::Ignore => NameWait::Ignore(None),
        ListKind::Mute => NameWait::Mute(None),
    };
    if lookup(world, guid, wait).is_none() {
        with_social(world, |s| *s.pending_mut(wait) += 1);
    }
    sort_if_named(world, wait);
}

/// An ignore or mute removed (`0x6b6490`, `0x6b6540`): the slot emptied, an ignore told to the
/// calendar, and with nothing pending the list sorts and announces.
fn listed_removed(world: &mut World, kind: ListKind, guid: u64) {
    if with_social(world, |s| s.unseat_listed(kind, guid)) != Some(true) {
        return;
    }
    if kind == ListKind::Ignore {
        calendar_ignore_moved(world);
    }
    sort_if_named(
        world,
        match kind {
            ListKind::Ignore => NameWait::Ignore(None),
            ListKind::Mute => NameWait::Mute(None),
        },
    );
}

/// One of the friend list's callbacks at its turn on `guid`'s record: on a name, the friend slot
/// named (`0x6b6760`), the count down, then the line; on a denial, the error line, the slot marked
/// deleted and its remove sent, with the count down where each callback makes it: the friend's
/// before the mark, the ignore's and the mute's after the send.
pub(crate) fn name_callback(world: &mut World, guid: u64, named: bool, wait: NameWait) {
    let name = world
        .get_resource::<NameCache>()
        .and_then(|n| n.peek_full_name(guid))
        .filter(|n| named && !n.is_empty());
    let shown = match wait {
        NameWait::Friend(l) | NameWait::Ignore(l) | NameWait::Mute(l) => l,
    };
    match &name {
        Some(name) => {
            if let NameWait::Friend(_) = wait {
                with_social(world, |s| s.set_name(guid, name));
            }
            if with_social(world, |s| s.count_down(wait)) == Some(true) {
                sort_if_named(world, wait);
            }
            if let Some(key) = shown {
                line(world, named_line(key, name));
            }
        }
        None => {
            if shown.is_some() {
                line(world, UiError::key("ERR_FRIEND_ERROR"));
            }
            match wait {
                NameWait::Friend(_) => {
                    if with_social(world, |s| s.count_down(wait)) == Some(true) {
                        sort_if_named(world, wait);
                    }
                    with_social(world, |s| s.mark_friend_deleted(guid));
                    send(world, ClientCommand::DelFriend { guid });
                }
                NameWait::Ignore(_) | NameWait::Mute(_) => {
                    let kind = if matches!(wait, NameWait::Ignore(_)) {
                        ListKind::Ignore
                    } else {
                        ListKind::Mute
                    };
                    with_social(world, |s| s.mark_listed_deleted(kind, guid));
                    send(
                        world,
                        match kind {
                            ListKind::Ignore => ClientCommand::DelIgnore { guid },
                            ListKind::Mute => ClientCommand::DelMute { guid },
                        },
                    );
                    if with_social(world, |s| s.count_down(wait)) == Some(true) {
                        sort_if_named(world, wait);
                    }
                }
            }
        }
    }
}

/// `SMSG_WHO` (`0x6b8720`): the count and total stored first; each wire row kept up to 50 and,
/// when the answer prints to chat, printed as it is read; on a battleground or arena map the local
/// pass's rows after them (`0x6b8290`); then the sort (`0x6b88fe`), then the count line or
/// `WHO_LIST_UPDATE` (`0x6b8960`).
pub(crate) fn who(world: &mut World, results: WhoResults) {
    let count = results.displayed;
    let Some(to_ui) = with_social(world, |s| {
        s.who_count = (count as usize).min(super::WHO_SLOTS);
        s.who_total = results.total;
        s.who_to_ui
    }) else {
        return;
    };
    let prints = benilla_ui::frames::social::who::prints(to_ui, count);
    let unknown = global_text(world, "UNKNOWN");
    for (i, entry) in results.entries.into_iter().enumerate() {
        if i < super::WHO_SLOTS {
            with_social(world, |s| s.who[i] = entry.clone());
        }
        if prints {
            print_row(world, &entry, &unknown);
        }
    }
    let local = world
        .run_system_cached(
            |social: Res<SocialState>, local: super::local_who::LocalWho| {
                local.rows(&social.who_query, social.who_room())
            },
        )
        .unwrap_or_default();
    let added = local.len() as u32;
    if added > 0 {
        debug!("who: {added} local rows after the wire's");
        // The pass prints against the server's total, before its own rows count in (`0x6b8317`).
        let local_prints = with_social(world, |s| {
            benilla_ui::frames::social::who::prints(s.who_to_ui, s.who_total)
        })
        .unwrap_or(false);
        for entry in local {
            with_social(world, |s| {
                let at = s.who_count;
                s.who[at] = entry.clone();
                s.who_count += 1;
                s.who_total = s.who_total.wrapping_add(1);
            });
            if local_prints {
                print_row(world, &entry, &unknown);
            }
        }
    }
    sort_who(world, &unknown);
    if prints {
        let text = count_text(world, count.wrapping_add(added));
        crate::windows::chat::add_chat_line_now(world, 0, text);
    } else {
        raise(world, "WHO_LIST_UPDATE");
    }
}

/// One row's chat print (`0x6b5030`), a system line.
fn print_row(world: &mut World, entry: &benilla_protocol::messages::WhoEntry, unknown: &str) {
    let row = super::who::with_names(world, unknown.to_string(), |n| {
        benilla_ui::frames::social::who::who_row(entry, n)
    });
    let text = crate::ui_host::script::live::with_live_world(world, |s| {
        benilla_ui::frames::social::who::who_line(&row, &|key| s.engine_text(key))
    })
    .unwrap_or_default();
    if !text.is_empty() {
        crate::windows::chat::add_chat_line_now(world, 0, text);
    }
}

fn count_text(world: &mut World, count: u32) -> String {
    crate::ui_host::script::live::with_live_world(world, |s| {
        benilla_ui::frames::social::who::count_line(count, &|key| s.engine_text(key))
    })
    .unwrap_or_default()
}

/// The answer's sort by the chain (`0x6b88fe`, `0x6b500b`): the comparator orders by the record
/// names, so each row is resolved first.
pub(super) fn sort_who(world: &mut World, unknown: &str) {
    let Some((rows, chain)) = with_social(world, |s| {
        (s.who[..s.who_count].to_vec(), s.who_sort.clone())
    }) else {
        return;
    };
    let mut resolved: Vec<_> = super::who::with_names(world, unknown.to_string(), |n| {
        rows.into_iter()
            .map(|e| (benilla_ui::frames::social::who::who_row(&e, n), e))
            .collect()
    });
    benilla_ui::frames::social::who::sort_rows(&chain, &mut resolved);
    with_social(world, |s| {
        for (i, (_, e)) in resolved.into_iter().enumerate() {
            s.who[i] = e;
        }
    });
}
