//! The calendar's game side: the holiday and map tables, seeded into each VM as it is made; every
//! calendar message applied at its handler's step; the world entry, guild change, complaint and
//! name answers at theirs; and the sends its verbs make inside their call. The calendar reads the
//! player, social and raid facts live at each borrow; the clock rides [`crate::windows::minimap`]'s
//! minute feed.

use benilla_ui::frames::calendar::{command, side, wire};
use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;

use benilla_assets::{AssetSet, LockRecover, WorldAssets};

use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::{
    CalendarCatalogView, CalendarHolidayView, CalendarName, CalendarPlayerView, CalendarRequest,
    CalendarWire, UiScript,
};

use crate::host::chr_classes::ChrClassTable;
use crate::net::NetHandlerApp;
use crate::ui_host::script::live::UiEvents;
use crate::units::names::NameCache;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore, SelfGuid, SelfPlayer};

/// The holiday and map tables, absent when the client data failed to load.
#[derive(Resource, Clone)]
pub(crate) struct CalendarCatalog {
    pub(crate) view: Arc<CalendarCatalogView>,
    /// The client's Region (`[WoW Config] Region`).
    pub(crate) region: i32,
}

pub(crate) struct UiCalendarPlugin;

impl Plugin for UiCalendarPlugin {
    fn build(&self, app: &mut App) {
        use SessionEventKind as K;
        app.add_systems(Startup, load_calendar_catalog.after(AssetSet::Open))
            .net_handler(K::Calendar, on_calendar)
            .net_handler(K::InvalidatePlayer, on_invalidate_player);
    }
}

fn load_calendar_catalog(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let mut chain = assets.chain.lock_recover();
    match read_catalog(&mut chain) {
        Ok(view) => {
            info!("ui_calendar: {} holiday(s)", view.holidays.len());
            commands.insert_resource(CalendarCatalog {
                view: Arc::new(view),
                region: benilla_formats::client_region(&chain) as i32,
            });
        }
        Err(e) => warn!("ui_calendar: the holiday tables failed to load: {e:#}"),
    }
}

/// `Holidays.dbc` with its names and descriptions, and `Map.dbc`'s names.
pub(crate) fn read_catalog(
    chain: &mut benilla_formats::Chain,
) -> anyhow::Result<CalendarCatalogView> {
    let holidays = benilla_formats::load_holidays(chain)?;
    let maps = benilla_formats::load_map_catalog(chain)?;
    Ok(CalendarCatalogView {
        holidays: holidays
            .into_iter()
            .map(|h| CalendarHolidayView {
                id: h.id as u32,
                durations: h.durations,
                dates: h.dates,
                region: h.region,
                looping: h.looping,
                calendar_flags: h.calendar_flags,
                name: h.name,
                description: h.description,
                texture: h.texture,
                priority: h.priority,
                filter_type: h.filter_type,
                flags: h.flags,
            })
            .collect(),
        map_names: maps
            .names()
            .map(|(id, name)| (id, name.to_string()))
            .collect(),
    })
}

/// Every `SMSG_CALENDAR_*` (`0x5c3fe0`, and `SMSG_CALENDAR_COMMAND_RESULT` `0x6cd380`): the arm
/// at the handler's step, with the cached names of the players it names, as its lookups find them.
fn on_calendar(
    In(ev): In<SessionEvent>,
    names: Res<NameCache>,
    classes: Option<Res<ChrClassTable>>,
    commands: Res<NetCommands>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    self_guid: Res<SelfGuid>,
    mut ui: ResMut<UiEvents>,
) {
    let SessionEvent::Calendar(packet) = ev else {
        return;
    };
    debug!("ui_calendar: {}", packet.name());
    let wire = wire(packet);
    let source = NameSource {
        names: &names,
        classes: classes.as_deref(),
        own: own_class(&self_q, &self_guid),
    };
    let known = cached_names(&wire, &source, &commands);
    ui.write(move |s| {
        if !known.is_empty() {
            s.set_calendar_names(known);
        }
        s.calendar_packet(wire);
    });
}

/// `SMSG_INVALIDATE_PLAYER` (`0x635400` -> `0x513dba`): the calendar's player invalidate; a guild
/// guid reaches only the guild cache (`0x635442`).
fn on_invalidate_player(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
    if let SessionEvent::InvalidatePlayer { guid } = ev {
        if !benilla_protocol::guid::is_guild(guid) {
            ui.write(move |s| s.calendar_invalidate_player(guid));
        }
    }
}

/// The world entry's calendar part (`0x528285` -> `0x5be2a0`), after the dungeon finder's and the
/// arena teams'.
pub(crate) fn enter_world(world: &mut World) {
    crate::ui_host::script::safe_world::lend(world, |s| s.calendar_enter_world());
}

/// The player's own guild change's calendar step (`0x6df7f1` -> `0x5c0f40`).
pub(crate) fn guild_changed(world: &mut World, in_guild: bool) {
    crate::ui_host::script::safe_world::lend(world, |s| s.calendar_guild_changed(in_guild));
}

/// A complaint result for an event (reason 12): the calendar's `COMPLAINT_ADDED` error, in the
/// handler's step (`0x6e3ebd`).
pub(crate) fn complaint_added(world: &mut World) {
    crate::ui_host::script::safe_world::lend(world, |s| s.calendar_complaint_added());
}

/// A player's name answer: the calendar's callbacks on the record (`0x5b78d0`, `0x5f1b10`) run in
/// the answer's step, each waiting read or count-down told.
pub(crate) fn name_landed(world: &mut World, guid: u64) {
    let wanted = world
        .get_non_send_resource::<UiScript>()
        .is_some_and(|s| s.calendar_names_wanted().contains(&guid));
    if !wanted {
        return;
    }
    let named = world
        .run_system_cached_with(
            |In(guid): In<u64>,
             names: Res<NameCache>,
             classes: Option<Res<ChrClassTable>>,
             self_q: Query<&ObjectStore, With<SelfPlayer>>,
             self_guid: Res<SelfGuid>| {
                NameSource {
                    names: &names,
                    classes: classes.as_deref(),
                    own: own_class(&self_q, &self_guid),
                }
                .name_of(guid)
            },
            guid,
        )
        .ok()
        .flatten();
    if let Some(name) = named {
        crate::ui_host::script::safe_world::lend(world, |s| {
            s.set_calendar_names(HashMap::from([(guid, name)]))
        });
    }
}

/// One calendar send at its step: the wire command; the mailbox re-query with its event
/// (`0x5c0c8f` -> `0x5704d0`); a name asked for (`0x5b78d0`); the complained ring's add before
/// the complaint (`0x5bcb41`).
pub(crate) fn run_request(world: &mut World, request: CalendarRequest) {
    debug!("ui_calendar: send {request:?}");
    match request {
        CalendarRequest::AskName(guid) => {
            if let (Some(names), Some(net)) = (
                world.get_resource::<NameCache>(),
                world.get_resource::<NetCommands>(),
            ) {
                let _ = names.resolve(guid, net);
            }
            return;
        }
        CalendarRequest::Complain { creator, .. } => {
            if let Some(mut social) =
                world.get_resource_mut::<crate::windows::social::SocialState>()
            {
                social.add_complained(creator);
            }
        }
        _ => {}
    }
    match command(request) {
        Some(c) => {
            if let Some(net) = world.get_resource::<NetCommands>() {
                let _ = net.0.send(ClientCommand::Calendar(c));
            }
        }
        None => {
            let arrived = world
                .run_system_cached(|mut mail: crate::windows::mail::MailArrival| {
                    mail.arrive(0.0, "calendar")
                })
                .unwrap_or(false);
            if arrived {
                world
                    .get_resource_or_init::<UiEvents>()
                    .fire("UPDATE_PENDING_MAIL", Vec::new());
            }
        }
    }
}

/// A player's cached name as the calendar reads it, the player's own class off its fields.
pub(crate) fn cached_name(
    names: &NameCache,
    classes: Option<&ChrClassTable>,
    own: Option<(u64, u8)>,
    guid: u64,
) -> Option<CalendarName> {
    NameSource {
        names,
        classes,
        own,
    }
    .name_of(guid)
}

/// The player's guid and class, which no name query answers.
fn own_class(
    self_q: &Query<&ObjectStore, With<SelfPlayer>>,
    self_guid: &SelfGuid,
) -> Option<(u64, u8)> {
    self_q
        .single()
        .ok()
        .and_then(|store| store.0.unit_class())
        .zip(self_guid.0)
        .map(|(class, guid)| (guid, class))
}

/// The player's facts the calendar reads.
pub(crate) fn player_view(
    store: &ObjectStore,
    guid: u64,
    factions: Option<&crate::target::ring::Factions>,
) -> CalendarPlayerView {
    let fields = &store.0;
    let catalog = factions.map(|f| f.catalog());
    let race_side = catalog
        .zip(fields.unit_race())
        .and_then(|(c, r)| c.race_template(r))
        .map_or(-1, |t| side(t.group_mask));
    let template_side = catalog
        .zip(fields.unit_faction_template())
        .and_then(|(c, t)| c.template(t))
        .map_or(-1, |t| side(t.group_mask));
    CalendarPlayerView {
        guid,
        level: fields.unit_level().unwrap_or(0) as u8,
        guild_id: fields.player_guild_id(),
        arena_teams: [0, 1, 2].map(|slot| fields.player_arena_team_info(slot, 0).unwrap_or(0)),
        pvp_faction: race_side,
        faction_group: template_side,
    }
}

/// Where the calendar's names come from: the name cache, with the player's own class from its
/// own fields, which no name query answers.
struct NameSource<'a> {
    names: &'a NameCache,
    classes: Option<&'a ChrClassTable>,
    own: Option<(u64, u8)>,
}

impl NameSource<'_> {
    /// One name as the calendar reads it, `None` while not cached; peeked, asking nothing.
    fn name_of(&self, guid: u64) -> Option<CalendarName> {
        let name = self.names.peek(guid)?.to_string();
        let class = self
            .names
            .player_traits(guid)
            .map(|(_, class, _)| class)
            .or_else(|| self.own.filter(|&(g, _)| g == guid).map(|(_, c)| c))
            .map(u32::from);
        let class_name = class
            .and_then(|c| self.classes?.0.name(c))
            .unwrap_or_default()
            .to_string();
        let class_file = class
            .and_then(|c| self.classes?.0.file(c))
            .unwrap_or_default()
            .to_string();
        Some(CalendarName {
            name,
            class_name,
            class_file,
        })
    }
}

/// The cached names of the players a message names, as its lookups find them; a miss asks
/// (`0x5f2c00`, `0x5f2f90`, `0x5f32b0`).
fn cached_names(
    wire: &CalendarWire,
    source: &NameSource,
    commands: &NetCommands,
) -> HashMap<u64, CalendarName> {
    let guids: Vec<u64> = match wire {
        CalendarWire::SendEvent(e) => e
            .invites
            .iter()
            .map(|i| i.guid)
            .chain([e.creator])
            .collect(),
        CalendarWire::InitialInvites(list) => list.iter().map(|&(g, _)| g).collect(),
        CalendarWire::Invite(i) => vec![i.guid],
        _ => return HashMap::new(),
    };
    guids
        .into_iter()
        .filter(|&g| g != 0)
        .filter_map(|g| {
            let _ = source.names.resolve(g, commands);
            Some((g, source.name_of(g)?))
        })
        .collect()
}
