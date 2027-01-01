//! The app's lifecycle state ([`ClientState`]) and the roster under the stock character screens:
//! the parked IO thread emits the roster ([`CharListMessage`]), which a reconnect answers with
//! the pending pick; the first pick is the stock screen's ([`crate::ui_host::script::glue_mgr`]).

use benilla_session::char_select::{
    back_on_login_refused, back_on_logout, enter_on_commit, last_character_value,
    publish_world_live, send_pick, ClientState, InWorldGated, RealmEntrySet, Roster,
    WorldEntryCommitted, CVAR_LAST_CHARACTER,
};
use bevy::prelude::*;

use benilla_session::net::{CharListMessage, CharPick};

/// The lifecycle state and the roster.
pub(crate) struct CharSelectPlugin {
    /// The screen this session opens on: `Login` when connected, `InWorld` for a world capture.
    pub(crate) start: ClientState,
}

impl Plugin for CharSelectPlugin {
    fn build(&self, app: &mut App) {
        app.insert_state(self.start)
            .add_message::<WorldEntryCommitted>()
            .configure_sets(Update, InWorldGated.run_if(in_state(ClientState::InWorld)))
            .init_resource::<Roster>()
            // Ahead of every world stage, so `WorldLive` and its falling edge are this frame's.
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
        // destroy released (`0x406510`).
        debug_logout_smoke
            .in_set(crate::game_loop::NetStep::Handlers)
            .after(RealmEntrySet)
            .after(benilla_world::schedule::WorldWork::Net),
    );
}

/// The session's edges, in every state: the reconnect auto-answer and the logout edge arrive
/// `InWorld`. A logout or a refused login clears the pick before the roster policy reads it: the
/// roster comes right behind them on the kept link, often in the same drain, and must be shown,
/// not answered with the pick just left. `back_on_disconnect` runs after the entry: a session that
/// died during entry queues both edges into one frame, and the dead one must win.
fn session_edges() -> bevy::ecs::schedule::ScheduleConfigs<bevy::ecs::system::ScheduleSystem> {
    (
        back_on_logout,
        back_on_login_refused,
        apply_roster_policy,
        enter_on_commit,
        back_on_disconnect,
        // Last: it mirrors the pick the frame ended with.
        persist_last_character,
    )
        .chain()
        .into_configs()
}

// ── The roster ─────────────────────────────────────────────────────────────────────────────────

// ── The remembered character (`lastCharacterIndex`) ───────────────────────────────

/// Mirror the character entering the world into [`CVAR_LAST_CHARACTER`], at Enter World, not on a
/// click: the glue screen's Enter World writes the CVar. The reference flushes `Config.wtf` in the
/// same call; this reaches disk on exit with every CVar.
fn persist_last_character(
    roster: Res<Roster>,
    mut cvars: ResMut<crate::host::cvars::Cvars>,
    // The registry outlives every VM, so a row written once stays written.
    mut mirrored: Local<Option<usize>>,
) {
    let Some(row) = roster.pending_index() else {
        return;
    };
    if *mirrored == Some(row) {
        return;
    }
    cvars.set(CVAR_LAST_CHARACTER, &last_character_value(row));
    *mirrored = Some(row);
}

/// Drain each [`CharListMessage`] into the roster, then answer it with the pending pick: a
/// reconnect, or a pick that raced a dying socket, re-answers without the screen. An entry whose
/// UI is still loading, or whose login is owed, is left to send its own.
fn apply_roster_policy(
    mut msgs: MessageReader<CharListMessage>,
    mut roster: ResMut<Roster>,
    pick: Res<CharPick>,
    entry_load: Option<Res<crate::ui_host::script::PendingEntryUiLoad>>,
    login_owed: Option<Res<crate::ui_host::script::LoginOwed>>,
    mut commits: MessageReader<WorldEntryCommitted>,
) {
    let entering = entry_load.is_some() || login_owed.is_some() || commits.read().next().is_some();
    for msg in msgs.read() {
        roster.chars = msg.characters.clone();
        roster.realm = msg.realm.clone();
        if entering {
            continue;
        }
        if let Some(guid) = roster.pending_pick {
            send_pick(&mut roster, &pick, guid);
        }
    }
}

/// The session died: back to the login screen, as `GlueParent.lua`'s `DISCONNECTED_FROM_SERVER`
/// does. Chained after [`enter_on_commit`]: a stream dying during entry drains `Connected` and
/// `Disconnected` in one frame, and the dead session must be the last word.
fn back_on_disconnect(
    mut msgs: MessageReader<crate::net::DisconnectedMessage>,
    mut roster: ResMut<Roster>,
    mut next: ResMut<NextState<ClientState>>,
) {
    if !msgs.read().any(|m| m.session_over) {
        return;
    }
    // With no reconnect coming, a kept pick would auto-answer the next roster.
    roster.pending_pick = None;
    roster.pvp_realm = false;
    next.set(ClientState::Login);
}

/// The logout smoke (`WOW_LOGOUT_SMOKE=1`, with `WOW_CHAR`): once in the world, `/logout`, return
/// to CharSelect, wait for the roster the logout brings on the link the world was entered by,
/// enter the world again and close the window. The second entry streams a map
/// `terrain_stream::release_world` tore down. It ends by a window close, not an `AppExit`, since
/// only the close reaches the shutdown tail that saves variables and addon files.
pub(crate) fn debug_logout_smoke(
    state: Res<State<ClientState>>,
    player: Res<crate::player::Player>,
    commands: Res<benilla_session::net::NetCommands>,
    roster: ResMut<Roster>,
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
            let _ = commands.0.send(benilla_session::net::ClientCommand::Logout);
            *phase = 2;
        }
        2 if *state.get() == ClientState::CharSelect => {
            info!("logout-smoke: back at character select — lingering");
            (*phase, *mark) = (3, now);
        }
        // Residency is read here, not on arrival: `release_world` runs about 150 ms after the
        // state edge, on the world-live falling edge.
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
pub(crate) fn test_character(guid: u64, name: &str) -> benilla_protocol::Character {
    benilla_protocol::Character {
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

/// The roster policy and its CVar mirror without the screen, for tests over a real CVar host.
#[cfg(test)]
pub(crate) fn add_test_systems(
    app: &mut App,
    pick: crossbeam_channel::Sender<benilla_session::net::CharRequest>,
) {
    app.insert_state(ClientState::CharSelect)
        .init_resource::<Roster>()
        .insert_resource(CharPick(pick.into()))
        .add_message::<CharListMessage>()
        .add_message::<WorldEntryCommitted>()
        .add_systems(
            Update,
            (apply_roster_policy, persist_last_character).chain(),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_session::net::{CharacterLoginFailedMessage, LoggedOutMessage};

    use super::test_character as character;

    /// A socket dying as the entry commits (a displacement kick) drains with Enter World's commit
    /// in one frame; the ordering alone makes the disconnect win.
    #[test]
    fn a_session_lost_during_entry_beats_the_entry() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(ClientState::CharSelect)
            .init_resource::<Roster>()
            .insert_resource(benilla_session::realm_select::Realms::us_client())
            .init_resource::<crate::ui_host::script::PlayerUiHover>()
            .init_resource::<crate::ui_host::script::UiKeyboardCapture>()
            .add_message::<WorldEntryCommitted>()
            .add_message::<crate::net::DisconnectedMessage>()
            .add_systems(Update, (enter_on_commit, back_on_disconnect).chain());
        app.world_mut().resource_mut::<Roster>().pending_pick = Some(7);

        app.world_mut()
            .write_message(WorldEntryCommitted { guid: 7 });
        app.world_mut()
            .write_message(crate::net::DisconnectedMessage {
                reason: "disconnected: world stream closed: failed to fill whole buffer".into(),
                end: benilla_protocol::SessionEnd::Lost,
                session_over: true,
                kick_reason: 0,
            });
        app.update();
        app.update(); // `StateTransition` applies the pending state at the next frame

        assert_eq!(
            *app.world().resource::<State<ClientState>>().get(),
            ClientState::Login,
            "the dead session must be the last word — the reference's DISCONNECTED_FROM_SERVER \
             puts the client back on the account screen, not into a world with no session",
        );
        assert_eq!(
            app.world().resource::<Roster>().pending_pick,
            None,
            "and the reconnect's pending pick goes with it, or the next roster walks straight \
             back into the world the player was just thrown out of",
        );
    }

    /// A teardown whose session is not over (a logout, or a reconnect) still enters the world.
    #[test]
    fn a_teardown_that_is_not_the_end_leaves_the_entry_alone() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(ClientState::CharSelect)
            .init_resource::<Roster>()
            .insert_resource(benilla_session::realm_select::Realms::us_client())
            .init_resource::<crate::ui_host::script::PlayerUiHover>()
            .init_resource::<crate::ui_host::script::UiKeyboardCapture>()
            .add_message::<WorldEntryCommitted>()
            .add_message::<crate::net::DisconnectedMessage>()
            .add_systems(Update, (enter_on_commit, back_on_disconnect).chain());

        app.world_mut()
            .write_message(WorldEntryCommitted { guid: 7 });
        app.world_mut()
            .write_message(crate::net::DisconnectedMessage {
                reason: "logged out".into(),
                end: benilla_protocol::SessionEnd::LoggedOut,
                session_over: false,
                kick_reason: 0,
            });
        app.update();
        app.update();

        assert_eq!(
            *app.world().resource::<State<ClientState>>().get(),
            ClientState::InWorld,
        );
    }

    /// A refusal landing with an entry's commit in one frame is the last word.
    #[test]
    fn a_refused_login_beats_the_entry_it_revokes() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(ClientState::CharSelect)
            .init_resource::<Roster>()
            .insert_resource(benilla_session::realm_select::Realms::us_client())
            .init_resource::<crate::ui_host::script::PlayerUiHover>()
            .init_resource::<crate::ui_host::script::UiKeyboardCapture>()
            .add_message::<WorldEntryCommitted>()
            .add_message::<CharacterLoginFailedMessage>()
            .add_systems(Update, (enter_on_commit, back_on_login_refused).chain());
        app.world_mut().resource_mut::<Roster>().pending_pick = Some(7);

        app.world_mut()
            .write_message(WorldEntryCommitted { guid: 7 });
        app.world_mut()
            .write_message(CharacterLoginFailedMessage { result: 0x01 });
        app.update();
        app.update(); // `StateTransition` applies the pending state at the next frame

        assert_eq!(
            *app.world().resource::<State<ClientState>>().get(),
            ClientState::CharSelect,
            "the refusal must win — the reference leaves the player on the select screen it \
             never actually took them off",
        );
        assert_eq!(
            app.world().resource::<Roster>().pending_pick,
            None,
            "and the pick goes with it: the relist behind the refusal is auto-answered with \
             `pending_pick`, so keeping it would re-enter the character just refused, forever",
        );
    }

    /// A logout, or a refused login, and the roster the kept link sends right behind it can land
    /// in one drain: the pick the world was entered with goes first, so the roster is shown and
    /// not answered with that pick again.
    #[test]
    fn a_return_and_its_roster_in_one_drain_show_the_roster() {
        for refused in [false, true] {
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
                .insert_state(ClientState::InWorld)
                .insert_resource(Roster::with_pending_pick(vec![character(7, "Seven")], 7))
                .insert_resource(benilla_session::realm_select::Realms::us_client())
                .insert_resource(CharPick(tx.into()))
                .init_resource::<crate::host::cvars::Cvars>()
                .add_message::<CharListMessage>()
                .add_message::<WorldEntryCommitted>()
                .add_message::<LoggedOutMessage>()
                .add_message::<CharacterLoginFailedMessage>()
                .add_message::<crate::net::DisconnectedMessage>()
                .add_systems(Update, session_edges());
            if refused {
                app.world_mut()
                    .write_message(CharacterLoginFailedMessage { result: 0x01 });
            } else {
                app.world_mut().write_message(LoggedOutMessage);
            }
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
                "refused: {refused}"
            );
            assert!(
                rx.try_recv().is_err(),
                "refused: {refused} — the roster was answered with the pick just left"
            );
            assert_eq!(app.world().resource::<Roster>().pending_pick, None);
        }
    }

    /// A roster that lands while the entry's UI loads, or its login is owed, is not answered with
    /// the pick: the load sends the login itself, once (`0x4db95a`).
    #[test]
    fn a_roster_during_the_entry_load_is_not_answered() {
        for (loading, owed) in [(true, false), (false, true)] {
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
                .insert_state(ClientState::InWorld)
                .insert_resource(Roster::with_pending_pick(vec![character(7, "Seven")], 7))
                .insert_resource(benilla_session::realm_select::Realms::us_client())
                .insert_resource(CharPick(tx.into()))
                .init_resource::<crate::host::cvars::Cvars>()
                .add_message::<CharListMessage>()
                .add_message::<WorldEntryCommitted>()
                .add_message::<LoggedOutMessage>()
                .add_message::<CharacterLoginFailedMessage>()
                .add_message::<crate::net::DisconnectedMessage>()
                .add_systems(Update, session_edges());
            if loading {
                app.insert_resource(crate::ui_host::script::PendingEntryUiLoad);
            }
            if owed {
                app.insert_resource(crate::ui_host::script::LoginOwed(7));
            }
            app.world_mut().write_message(CharListMessage {
                characters: vec![character(7, "Seven")],
                realm: None,
                cause: benilla_protocol::RosterCause::Park,
                epoch: 1,
            });
            app.update();
            assert!(rx.try_recv().is_err(), "loading: {loading}, owed: {owed}");
            assert_eq!(app.world().resource::<Roster>().pending_pick, Some(7));
        }
    }

    /// The write is at Enter World, not at selection.
    #[test]
    fn only_entering_the_world_writes_the_cvar() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<Roster>()
            .init_resource::<crate::host::cvars::Cvars>()
            .insert_resource(CharPick(tx.into()))
            .add_systems(Update, persist_last_character);
        {
            let mut roster = app.world_mut().resource_mut::<Roster>();
            roster.chars = vec![
                character(1, "Kerwind"),
                character(2, "Xero"),
                character(3, "Zz"),
            ];
        }
        app.update();
        assert!(
            !app.world()
                .resource::<crate::host::cvars::Cvars>()
                .has_events(),
            "a roster alone must NOT be remembered — the reference writes nothing here",
        );

        app.world_mut().resource_mut::<Roster>().pending_pick = Some(2);
        app.update();
        let moved: Vec<(String, String)> = app
            .world_mut()
            .resource_mut::<crate::host::cvars::Cvars>()
            .take_events()
            .into_iter()
            .map(|e| (e.name, e.new))
            .collect();
        assert_eq!(
            moved,
            vec![(CVAR_LAST_CHARACTER.to_string(), "1".to_string())],
            "guid 2 sits at row 1, and the row is what the registry took",
        );
        // Steady frames stay quiet; the next VM is seeded from the registry.
        app.update();
        let cvars = app.world().resource::<crate::host::cvars::Cvars>();
        assert!(!cvars.has_events());
        assert!(cvars
            .vm_seed()
            .iter()
            .any(|r| r.name == CVAR_LAST_CHARACTER && r.value == "1"));
    }
}
