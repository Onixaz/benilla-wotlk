//! The app's lifecycle state ([`ClientState`]) and the roster under the stock character screens:
//! the parked IO thread emits the roster ([`CharListMessage`]), which a reconnect answers with
//! the pending pick; the first pick is the stock screen's ([`crate::ui_script::glue_mgr`]).

use benilla_protocol::Character;
use bevy::prelude::*;

use crate::net::CharListMessage;

/// The app's lifecycle: which screen owns the session.
#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) enum ClientState {
    /// Parked pre-logon at the login screen, the IO thread waiting for credentials. The realm list
    /// is no state: `GlueParent.lua`'s `GlueScreenInfo` omits it, a `DIALOG` frame over any
    /// screen.
    #[default]
    Login,
    /// Parked at the character screens, select and create, the IO thread waiting for a pick.
    CharSelect,
    /// A character is in (or entering) the world.
    InWorld,
}

/// The one "only while in the world" gate; a member's own `run_if` ANDs with it. Configured for
/// `Update` only: a set's conditions are per schedule, so a member elsewhere needs the set
/// configured there too.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct InWorldGated;

/// Enter World's commit (glue state 10, `0x4d9bd0`): the loading screen goes up and the app enters
/// the world on the char-enum record, its UI loading behind the cover before the login goes out
/// (`0x4db8f5`, then `0x4db95a` on the next pass, [`crate::ui_script::LoginOwed`]).
#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct WorldEntryCommitted {
    pub(crate) guid: u64,
}

/// The selected realm's PvP flag is latched before zone and quest UI reads it.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct RealmEntrySet;

/// The lifecycle state and the roster.
pub(crate) struct CharSelectPlugin {
    /// The screen this session opens on: `Login` when connected, `InWorld` for a world capture.
    pub(crate) start: ClientState,
}

/// Mirror the session's screen onto the engine's one-bit "is there a world" fact, in one place so
/// no transition can forget it.
pub(crate) fn publish_world_live(
    state: Res<State<ClientState>>,
    mut live: ResMut<benilla_world::schedule::WorldLive>,
) {
    let now = benilla_world::schedule::WorldLive(*state.get() == ClientState::InWorld);
    if *live != now {
        *live = now;
    }
}

impl Plugin for CharSelectPlugin {
    fn build(&self, app: &mut App) {
        app.insert_state(self.start)
            .add_message::<WorldEntryCommitted>()
            .configure_sets(Update, InWorldGated.run_if(in_state(ClientState::InWorld)))
            .init_resource::<Roster>()
            // Ahead of every world stage, so `WorldLive` is this frame's; the game's destroy clears it.
            .add_systems(
                Update,
                publish_world_live.in_set(crate::game_loop::NetStep::Runtime),
            )
            .add_systems(
                Update,
                session_edges()
                    .after(benilla_world::schedule::WorldStage::Net)
                    .in_set(RealmEntrySet),
            );
    }
}

/// The logout smoke, which the dev build registers when `WOW_LOGOUT_SMOKE` is set.
pub(crate) fn smoke_systems(app: &mut App) {
    app.add_systems(
        Update,
        // With the session's edges in the poll; it reads the residency and the mover the game's
        // destroy released in it (`0x406510`).
        debug_logout_smoke
            .in_set(crate::game_loop::NetStep::Handlers)
            .after(RealmEntrySet)
            .after(benilla_world::schedule::WorldWork::Net),
    );
}

/// The session's edges, in every state: a reconnect's roster is answered `InWorld`. The character's
/// end is no edge of its own: its handler leaves the world ([`leave_character`]), ahead of the
/// roster the kept link sends right behind it.
fn session_edges() -> bevy::ecs::schedule::ScheduleConfigs<bevy::ecs::system::ScheduleSystem> {
    (apply_roster_policy, enter_on_commit)
        .chain()
        .into_configs()
}

// ── The roster ─────────────────────────────────────────────────────────────────────────────────

/// The account roster and the pick in flight.
#[derive(Resource, Default)]
pub(crate) struct Roster {
    pub(super) chars: Vec<Character>,
    /// The guid picked; kept in-world so a reconnect's roster is answered with it, cleared by a
    /// logout so the roster is shown.
    pub(crate) pending_pick: Option<u64>,
    /// The realm-list entry this session connected to, refreshed with each roster.
    pub(super) realm: Option<benilla_protocol::RealmInfo>,
    /// `Cfg_Configs.dbc`'s selected realm PvP flag, latched on each world entry.
    pvp_realm: bool,
}

impl Roster {
    /// The connected realm's type, `Cfg_Configs.dbc`'s `RealmType` key.
    pub(crate) fn realm_type(&self) -> Option<u32> {
        self.realm.as_ref().map(|r| r.realm_type)
    }

    pub(crate) fn realm_is_pvp(&self) -> bool {
        self.pvp_realm
    }

    /// A roster with a pick in flight, for tests outside this module.
    #[cfg(test)]
    pub(crate) fn with_pending_pick(chars: Vec<Character>, guid: u64) -> Self {
        Self {
            chars,
            pending_pick: Some(guid),
            ..Self::default()
        }
    }

    /// The pending pick's map, for the loading screen's art before `SMSG_LOGIN_VERIFY_WORLD`.
    pub(crate) fn pending_map(&self) -> Option<u32> {
        self.pending_row().map(|c| c.map)
    }

    /// The pending pick's level: the reference suppresses the loading tip when it arrived as 0 in
    /// `SMSG_CHAR_ENUM` (it sets `[selChar+0x10a]`); vmangos always sends a real level.
    pub(crate) fn pending_level(&self) -> Option<u8> {
        self.pending_row().map(|c| c.level)
    }

    /// The picked character's `(map, wow xyz)`, a round trip before `SMSG_LOGIN_VERIFY_WORLD`; the
    /// streamers aim at it during world entry.
    pub(crate) fn pending_entry(&self) -> Option<(u32, [f32; 3])> {
        self.pending_row()
            .map(|c| (c.map, [c.position.x, c.position.y, c.position.z]))
    }

    /// The roster row for the pick in flight: the only description of the character until the
    /// self descriptor streams in, so the in-game UI seats `UnitName("player")` from it.
    pub(crate) fn pending_row(&self) -> Option<&Character> {
        self.pending_pick
            .and_then(|g| self.chars.iter().find(|c| c.guid == g))
    }

    /// A character service's answer applied to its row, matched by guid: the name and look the
    /// in-game UI seats from [`Self::pending_row`].
    pub(crate) fn replace_row(&mut self, row: Character) {
        if let Some(c) = self.chars.iter_mut().find(|c| c.guid == row.guid) {
            *c = row;
        }
    }
}

// ── The remembered character (`lastCharacterIndex`) ───────────────────────────────

/// The CVar the select screen remembers by: registered with default `"0"`, written by the engine's
/// Enter World (`0x4d9d82`), named by no GlueXML. Its index is 0-based, `"0"` the first character:
/// the engine's selection cell printed with `"%d"` (the Lua's 1-based row less one). The config save
/// skips a value equal to the default, so row 0 writes no line.
pub(crate) const CVAR_LAST_CHARACTER: &str = "lastCharacterIndex";

/// Drain each [`CharListMessage`] into the roster, then answer it with the pending pick: an
/// unattended reconnect, or a pick that raced a dying socket, enters the world again without the
/// screen, over the game still up ([`crate::game_destroy::destroy_kept_game`]). An entry whose UI
/// is still loading, or whose login is owed, is left to send its own.
fn apply_roster_policy(
    mut msgs: MessageReader<CharListMessage>,
    mut roster: ResMut<Roster>,
    entry_load: Option<Res<crate::ui_script::PendingEntryUiLoad>>,
    login_owed: Option<Res<crate::ui_script::LoginOwed>>,
    mut commits: ParamSet<(
        MessageReader<WorldEntryCommitted>,
        MessageWriter<WorldEntryCommitted>,
    )>,
    mut commands: Commands,
) {
    let mut entering =
        entry_load.is_some() || login_owed.is_some() || commits.p0().read().next().is_some();
    for msg in msgs.read() {
        roster.chars = msg.characters.clone();
        roster.realm = msg.realm.clone();
        if entering {
            continue;
        }
        if let Some(guid) = roster.pending_pick {
            commands.queue(crate::loading_screen::raise_for_entry);
            commits.p1().write(WorldEntryCommitted { guid });
            entering = true;
        }
    }
}

/// Enter World's commit ([`WorldEntryCommitted`]): the world owns the session, its UI loading
/// before the login. The game init selects the first matching `Cfg_Configs` row (`0x405540`).
fn enter_on_commit(
    mut msgs: MessageReader<WorldEntryCommitted>,
    mut roster: ResMut<Roster>,
    realms: Res<crate::realm_select::Realms>,
    mut next: ResMut<NextState<ClientState>>,
) {
    if let Some(commit) = msgs.read().last() {
        roster.pending_pick = Some(commit.guid);
        roster.pvp_realm = roster
            .realm_type()
            .is_some_and(|realm_type| realms.pvp_rp(realm_type).0);
        next.set(ClientState::InWorld);
    }
}

/// The character's end, in the game's destroy ([`crate::game_destroy`]): the pick goes, or the next
/// roster is answered with it and the character just left, or refused, enters again; and so does an
/// Enter World the state has not followed yet, which a session lost in the same pass revokes.
pub(crate) fn leave_character(world: &mut World) {
    if let Some(mut roster) = world.get_resource_mut::<Roster>() {
        roster.pending_pick = None;
        roster.pvp_realm = false;
    }
    if let Some(mut commits) = world.get_resource_mut::<Messages<WorldEntryCommitted>>() {
        commits.clear();
    }
}

/// The logout smoke (`WOW_LOGOUT_SMOKE=1`, with `WOW_CHAR`): once in the world, `/logout`, return
/// to CharSelect, wait for the roster the logout brings on the link the world was entered by,
/// enter the world again and close the window. The second entry streams a map the game's destroy
/// unloaded. It ends by a window close, not an `AppExit`, since
/// only the close reaches the shutdown tail that saves variables and addon files.
pub(crate) fn debug_logout_smoke(
    state: Res<State<ClientState>>,
    player: Res<crate::player::Player>,
    commands: Res<crate::net::NetCommands>,
    mut ecs: Commands,
    mut roster: ResMut<Roster>,
    mut commits: MessageWriter<WorldEntryCommitted>,
    streamer: Res<benilla_world::terrain_stream::TerrainStreamer>,
    time: Res<Time>,
    mut exit: MessageWriter<AppExit>,
    mut close: MessageWriter<bevy::window::WindowCloseRequested>,
    windows: Query<Entity, With<bevy::window::PrimaryWindow>>,
    mut lists: MessageReader<CharListMessage>,
    // The world session's number at the entry, and whether a roster has come since the logout.
    mut link: Local<Option<u64>>,
    mut relisted: Local<bool>,
    mut phase: Local<u8>,
    mut mark: Local<f32>,
) {
    for list in lists.read() {
        if *phase < 2 {
            *link = Some(list.epoch);
        } else if !*relisted {
            *relisted = true;
            if Some(list.epoch) == *link {
                info!(
                    "logout-smoke: roster after the logout on the same link — {} char(s)",
                    list.characters.len()
                );
            } else {
                error!(
                    "logout-smoke: FAILED — the roster after the logout came on world session {} \
                     where the world was entered on {:?}",
                    list.epoch, *link
                );
            }
        }
    }
    let now = time.elapsed_secs();
    match *phase {
        0 if *state.get() == ClientState::InWorld && player.active => {
            info!("logout-smoke: seated in world — lingering");
            (*phase, *mark) = (1, now);
        }
        1 if now - *mark > 3.0 => {
            info!("logout-smoke: requesting logout");
            let _ = commands.0.send(crate::net::ClientCommand::Logout);
            *phase = 2;
        }
        2 if *state.get() == ClientState::CharSelect => {
            info!("logout-smoke: back at character select — lingering");
            (*phase, *mark) = (3, now);
        }
        // The roster the logout brings, not the one that survived it, decides the re-entry.
        3 if now - *mark > 4.0 && *relisted => {
            match roster.chars.first().map(|c| (c.guid, c.name.clone())) {
                Some((guid, name)) => {
                    info!(
                        "logout-smoke: {} tiles resident after the release (must be 0)",
                        streamer.residency().1
                    );
                    info!("logout-smoke: re-entering the world as {name}");
                    // The glue's Enter World: the UI loads, then the login goes.
                    roster.pending_pick = Some(guid);
                    ecs.queue(crate::loading_screen::raise_for_entry);
                    commits.write(WorldEntryCommitted { guid });
                    (*phase, *mark) = (4, now);
                }
                None => {
                    warn!("logout-smoke: empty roster — cannot test re-entry");
                    *phase = 5;
                }
            }
        }
        4 if *state.get() == ClientState::InWorld && player.active && now - *mark > 3.0 => {
            // The suppressor reading catches a character that re-entered unable to move;
            // `scripts/smoke.sh` fails on anything but `none`. A GM account's logout is instant,
            // not rooted, so it does not exercise the rooted path.
            info!(
                "logout-smoke: re-entered — {} tiles resident, suppressors: {}, done",
                streamer.residency().1,
                player.movement_suppressors()
            );
            *phase = 5;
        }
        5 => {
            info!("logout-smoke: done");
            // Close the window as a player does; a headless run has none and exits directly.
            match windows.single() {
                Ok(window) => {
                    close.write(bevy::window::WindowCloseRequested { window });
                }
                Err(_) => {
                    warn!("logout-smoke: no primary window — exiting by AppExit instead");
                    exit.write(AppExit::Success);
                }
            }
            *phase = 6;
        }
        _ => {}
    }
}

/// A `Character` with only its identity filled in.
#[cfg(test)]
pub(crate) fn test_character(guid: u64, name: &str) -> Character {
    Character {
        guid,
        name: name.to_string(),
        race: 1,
        class: 1,
        gender: 0,
        skin: 0,
        face: 0,
        hair_style: 0,
        hair_color: 0,
        facial_hair: 0,
        level: 1,
        zone: 0,
        map: 0,
        position: benilla_protocol::wire::Vector3d {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
        flags: 0,
        customize_flags: 0,
        equipment: [benilla_protocol::CharEnumItem::default(); 19],
        bags: [benilla_protocol::CharEnumItem::default(); 4],
        pet_display_id: 0,
        pet_level: 0,
        pet_family: 0,
    }
}

/// The roster policy without the screen, for tests over a real CVar host.
#[cfg(test)]
pub(crate) fn add_test_systems(app: &mut App) {
    app.insert_state(ClientState::CharSelect)
        .init_resource::<Roster>()
        .add_message::<CharListMessage>()
        .add_message::<WorldEntryCommitted>()
        .add_systems(Update, apply_roster_policy);
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::test_character as character;

    /// The character's end takes the pick it entered with and an Enter World the state has not
    /// followed yet, so the roster the kept link sends right behind it is shown, not answered with
    /// the character just left or refused, and the world is not entered.
    #[test]
    fn a_return_and_its_roster_in_one_drain_show_the_roster() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(ClientState::CharSelect)
            .insert_resource(Roster::with_pending_pick(vec![character(7, "Seven")], 7))
            .insert_resource(crate::realm_select::Realms::us_client())
            .init_resource::<crate::cvars::Cvars>()
            .add_message::<CharListMessage>()
            .add_message::<WorldEntryCommitted>()
            .add_message::<crate::net::DisconnectedMessage>()
            .add_systems(Update, session_edges());
        app.world_mut()
            .write_message(WorldEntryCommitted { guid: 7 });
        leave_character(app.world_mut());
        app.world_mut().write_message(CharListMessage {
            characters: vec![character(7, "Seven")],
            realm: None,
            cause: benilla_protocol::RosterCause::Park,
            epoch: 1,
        });
        app.update();
        app.update();

        assert_eq!(
            *app.world().resource::<State<ClientState>>().get(),
            ClientState::CharSelect,
            "the entry went with the character"
        );
        assert!(
            app.world()
                .resource::<Messages<WorldEntryCommitted>>()
                .is_empty(),
            "the roster was answered with the pick just left"
        );
        assert_eq!(app.world().resource::<Roster>().pending_pick, None);
    }

    /// A reconnect's roster enters the world again with the kept pick, over the world still up. One
    /// that lands while the entry's UI loads, or its login is owed, is not answered: the load sends
    /// the login itself, once (`0x4db95a`).
    #[test]
    fn a_reconnects_roster_enters_again_and_one_during_the_entry_load_does_not() {
        #[derive(Resource, Default)]
        struct Entries(u32);
        for (loading, owed, entries) in [(false, false, 1), (true, false, 0), (false, true, 0)] {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
                .insert_state(ClientState::InWorld)
                .insert_resource(Roster::with_pending_pick(vec![character(7, "Seven")], 7))
                .insert_resource(crate::realm_select::Realms::us_client())
                .init_resource::<crate::cvars::Cvars>()
                .init_resource::<Entries>()
                .add_message::<CharListMessage>()
                .add_message::<WorldEntryCommitted>()
                .add_message::<crate::net::DisconnectedMessage>()
                .add_systems(Update, session_edges())
                .add_systems(
                    OnTransition {
                        exited: ClientState::InWorld,
                        entered: ClientState::InWorld,
                    },
                    |mut entries: ResMut<Entries>| entries.0 += 1,
                );
            if loading {
                app.insert_resource(crate::ui_script::PendingEntryUiLoad);
            }
            if owed {
                app.insert_resource(crate::ui_script::LoginOwed(7));
            }
            app.world_mut().write_message(CharListMessage {
                characters: vec![character(7, "Seven")],
                realm: None,
                cause: benilla_protocol::RosterCause::Park,
                epoch: 1,
            });
            app.update();
            app.update();
            app.update();
            assert_eq!(
                app.world().resource::<Entries>().0,
                entries,
                "loading: {loading}, owed: {owed}"
            );
            assert_eq!(app.world().resource::<Roster>().pending_pick, Some(7));
        }
    }

    /// The selected realm's DBC flag is sampled on each world entry, including a realm change.
    #[test]
    fn world_entry_latches_the_selected_realm_pvp_flag() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(ClientState::CharSelect)
            .init_resource::<Roster>()
            .insert_resource(crate::realm_select::Realms::us_client())
            .add_message::<WorldEntryCommitted>()
            .add_systems(Update, enter_on_commit);

        for (realm_type, expected) in [(0, false), (1, true), (10, true), (77, false)] {
            app.world_mut().resource_mut::<Roster>().realm = Some(benilla_protocol::RealmInfo {
                name: "Probe".into(),
                address: "127.0.0.1:8085".into(),
                population: 1.0,
                characters: 1,
                realm_type,
                flags: 0,
                category: 1,
                id: 1,
            });
            app.world_mut()
                .write_message(WorldEntryCommitted { guid: 7 });
            app.update();
            assert_eq!(app.world().resource::<Roster>().realm_is_pvp(), expected);
        }
    }
}
