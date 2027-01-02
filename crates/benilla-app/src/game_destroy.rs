//! The game's destroy (`0x406510`), whole inside the handler that ends the character: a logout
//! (`0x6b21b0`), a refused login (`0x6b20a7`) or a lost link (`0x4daa8e`). Each step is the owning
//! module's, called here in the reference's order.

use bevy::prelude::*;
use bevy::state::state::StateTransition;

use crate::game_loop::{unregister_idle, IdleHandler};
use crate::ui_host::script::glue::GlueScreen;
use benilla_session::char_select::ClientState;

/// What ended the character, which says the screen the glue comes back on (`0x4066a0`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GameEnd {
    /// `SMSG_LOGOUT_COMPLETE`.
    Logout,
    /// `SMSG_CHARACTER_LOGIN_FAILED`, with its reason byte.
    LoginRefused(u8),
    /// The link is gone, and nothing reconnects it.
    LinkLost,
}

impl GameEnd {
    fn screen(self) -> (ClientState, GlueScreen) {
        match self {
            Self::Logout | Self::LoginRefused(_) => {
                (ClientState::CharSelect, GlueScreen::CharSelect)
            }
            Self::LinkLost => (ClientState::Login, GlueScreen::Login),
        }
    }
}

/// The game's destroy (`0x406510`), then the glue back up on `end`'s screen (`0x4066a0`). With no
/// game up it does nothing (`0x406516`-`0x40651c`); the client's state, benilla's own, still follows.
pub(crate) fn destroy_game(world: &mut World, end: GameEnd) {
    let up = world
        .get_resource::<State<ClientState>>()
        .is_none_or(|s| *s.get() == ClientState::InWorld);
    if up {
        info!("game: destroyed ({end:?})");
        destroy(world);
    }
    crate::ui_host::loading_screen::disable(world);
    crate::glue::char_select::leave_character(world);
    let (state, screen) = end.screen();
    enter_state(world, state);
    // The refusal is the glue's state ahead of its screen, whose roster ask reads it (`0x4066a0`,
    // `0x4d95c0`).
    if let GameEnd::LoginRefused(result) = end {
        crate::glue::glue_mgr::character_login_refused(world, result);
    }
    if up {
        crate::frames::lifecycle::resume_glue(world, screen);
    }
}

/// An unattended run reconnects a lost link with its game still up, where 12340 never enters a
/// world over another: the entry that follows destroys the kept game first.
pub(crate) fn destroy_kept_game(world: &mut World) {
    destroy(world);
    crate::frames::lifecycle::resume_glue(world, GlueScreen::Login);
}

fn destroy(world: &mut World) {
    destroy_game_head(world);
    destroy_objects(world);
    // The screen effect clears (`0x406616`), then the map unloads.
    crate::sound::zone::clear_screen_effect(world);
    benilla_world::schedule::leave_world(world);
    crate::frames::lifecycle::end_ui_session(world);
    shutdown_game_ui(world);
    // The zone sounds' shutdown takes their idle off the list (`0x4c9bf6`), then the water sounds'
    // (`0x4d276f`); then every sound stops (`0x406650`).
    unregister_idle(world, IdleHandler::ZoneSounds);
    unregister_idle(world, IdleHandler::WaterSounds);
    crate::sound::end_game(world);
    // The character's account data closes, its uploads sent by the UI's shutdown.
    crate::runtime::account_data::release_character(world);
}

/// The destroy through our player's: what a quit, whose process ends behind it, runs ahead of its
/// UI shutdown too. The rolls drop silently (`0x4065eb` -> `0x6fafb0`) and the targeting stops
/// (`0x4065fc`) with every object still held.
pub(crate) fn destroy_game_head(world: &mut World) {
    // What the steps before queued fires into the UI that still stands.
    crate::ui_host::script::live::fire_handler_events(world);
    // The client idle leaves the list first (`0x40652f`).
    unregister_idle(world, IdleHandler::Client);
    // The player client's shutdown kills the area trigger timer (`0x6e031e`), the units' empties
    // the pending casts and frees the placement preview (`0x742bb0`).
    crate::game_world::area_trigger::kill_area_triggers(world);
    crate::spell::clear_on_world_leave(world);
    crate::units::entities::drop_placement_preview(world);
    // The movement's destroy (`0x6f0c30`), the rolls', then the movement idle's end (`0x4065f7`).
    crate::player::movement_destroyed(world);
    crate::frames::loot_roll::shutdown(world);
    unregister_idle(world, IdleHandler::Movement);
    crate::spell::targeting::stop_targeting_in_world(world);
    // Our player goes with the object manager (`0x406601` -> `0x6e5090`), its world leave first.
    crate::game_world::cinematic::abandon_on_leaving_world(world);
    crate::frames::unit::destroy_active_player(world);
}

/// The object manager's destroy (`0x406601`) behind our player's: every object, live or parked,
/// and what was ours by it.
fn destroy_objects(world: &mut World) {
    crate::game_world::outdoor_pvp::leave_world(world);
    crate::net::drop_every_object(world);
    crate::player::release(world);
}

/// The game UI's shutdown behind the UI's own (`0x529160` past `0x529163`), in its order.
fn shutdown_game_ui(world: &mut World) {
    // What died with the frame tree: the world frame's relative bit (`0x4fa3b3`), the dressing panes.
    crate::target::clear_world_frame_relative(world);
    crate::frames::dressup::drop_rooms(world);
    crate::frames::dialog_verbs::area_spirit_healer_leave_world(world);
    // The minimap's (`0x52916d`).
    crate::frames::minimap::shutdown_game_mask(world);
    crate::frames::aura::end_session_tracking(world);
    crate::game_world::poi_marker::leave_world(world);
    // The chat's (`0x529172` -> `0x5072b0`).
    crate::frames::chat::end_session(world);
    crate::frames::tradeskill::shutdown_game(world);
    crate::frames::reputation::shutdown(world);
    crate::frames::char::free_skills(world);
    crate::frames::talent::shutdown(world);
    crate::frames::instance::forget_witness(world);
    crate::net::reset_phase_mask(world);
    crate::frames::lfg::shutdown_game(world);
    crate::frames::achievement::end_session(world);
    crate::game_world::area::shutdown_zone_state(world);
    crate::frames::mirror::shutdown_game(world);
}

/// The client is out of the world from this step on: what runs later in the pass sees the glue.
fn enter_state(world: &mut World, state: ClientState) {
    let Some(mut next) = world.get_resource_mut::<NextState<ClientState>>() else {
        return;
    };
    // Over an entry still pending too, and with no edge where the state already stands.
    NextState::set_if_neq(&mut next, state);
    // A bare world has no schedule to run it.
    let _ = world.try_run_schedule(StateTransition);
}

#[cfg(test)]
pub(crate) mod tests {
    //! The game's destroy, one test per handler that ends the character: a logout, a refused login,
    //! a lost link. Each runs the whole routine inside its handler, ahead of the next packet, with
    //! no walk or paint between.

    use super::*;

    use benilla_protocol::{EntityKind, ObjectFields, SessionEnd, SessionEvent, SessionEventKind};
    use benilla_ui::script::UiScript;
    use crossbeam_channel::Receiver;

    use crate::net::handlers::{dispatch, NetHandlerApp};
    use crate::runtime::local_state::test_env::{EnvGuard, ENV_LOCK};
    use benilla_session::net::{ClientCommand, GuidIndex, NetCommands, SelfGuid};

    pub(crate) const ME: u64 = 7;
    const MOB: u64 = 0xF130_0000_1234_0001;

    /// What the client was when the packet queued behind the end ran.
    #[derive(Resource, Default)]
    struct Behind(Vec<(ClientState, bool, usize)>);

    /// A packet of no consequence here, the reader of what stands behind the destroy.
    fn read_behind(In(ev): In<SessionEvent>, world: &mut World) {
        if let SessionEvent::KickReason { .. } = ev {
            let seen = (
                state(world),
                logged(world).contains("PLAYER_LOGOUT"),
                world.resource::<GuidIndex>().0.len(),
            );
            world.resource_mut::<Behind>().0.push(seen);
        }
    }

    /// The client in the world as [`ME`] with [`MOB`] streamed beside us, its world leave armed as
    /// an entry arms it, and an in-game UI whose listeners write what each event reads into a CVar,
    /// which outlives the VM.
    pub(crate) fn in_world() -> (App, Receiver<ClientCommand>) {
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        app.init_resource::<Behind>();
        app.net_handler(SessionEventKind::KickReason, read_behind);
        let (tx, rx) = crossbeam_channel::unbounded();
        let world = app.world_mut();
        world.init_resource::<crate::player::Player>();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(State::new(ClientState::InWorld));
        world.resource_mut::<SelfGuid>().0 = Some(ME);
        world.insert_non_send_resource(UiScript::new().unwrap());
        dispatch(
            world,
            vec![
                create(ME, EntityKind::Player),
                create(MOB, EntityKind::Unit),
            ],
        );
        let us = world.resource::<GuidIndex>().0[&ME];
        world
            .entity_mut(us)
            .insert(benilla_session::net::SelfPlayer);
        world
            .resource_mut::<crate::frames::lifecycle::LeavingWorldArmed>()
            .arm();
        crate::ui_host::script::live::with_live_world(world, |s| {
            s.run(
                "RegisterCVar('destroyLog', '') local f = CreateFrame('Frame') \
                 f:RegisterEvent('PLAYER_LEAVING_WORLD') f:RegisterEvent('PLAYER_LOGOUT') \
                 f:SetScript('OnEvent', function(_, e) \
                   SetCVar('destroyLog', GetCVar('destroyLog') .. e .. ' ') end)",
            )
        })
        .expect("a VM")
        .unwrap();
        rx.try_iter().count();
        (app, rx)
    }

    fn create(guid: u64, kind: EntityKind) -> SessionEvent {
        let of = match kind {
            EntityKind::Player => benilla_protocol::messages::ObjectType::Player,
            _ => benilla_protocol::messages::ObjectType::Unit,
        };
        SessionEvent::ObjectCreate {
            guid,
            kind,
            display_id: None,
            position: [0.0; 3],
            orientation: 0.0,
            scale: 1.0,
            speeds: Some(benilla_protocol::MoveSpeeds::default()),
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            vehicle: None,
            attack_target: None,
            spawned: false,
            fields: ObjectFields::default().into_created(of),
        }
    }

    fn logged(world: &World) -> String {
        world
            .resource::<crate::runtime::cvars::Cvars>()
            .get("destroyLog")
            .unwrap_or_default()
            .to_string()
    }

    fn state(world: &World) -> ClientState {
        *world.resource::<State<ClientState>>().get()
    }

    /// A home of its own, or the shutdown's files land in the checkout's.
    pub(crate) fn hermetic(tag: &str) -> (std::path::PathBuf, EnvGuard) {
        let tmp =
            std::env::temp_dir().join(format!("benilla-destroy-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let home = EnvGuard::set("BENILLA_HOME", tmp.to_str().expect("utf-8 temp path"));
        (tmp, home)
    }

    /// Everything a finished destroy leaves, read straight behind the handler: no frame ran.
    fn assert_destroyed(world: &World, to: ClientState) {
        assert_eq!(state(world), to, "the state follows in the same turn");
        assert_eq!(
            logged(world),
            "PLAYER_LEAVING_WORLD PLAYER_LOGOUT ",
            "the in-game UI heard the end"
        );
        assert!(world.resource::<GuidIndex>().0.is_empty(), "every object");
        assert_eq!(world.resource::<SelfGuid>().0, None);
        assert!(*world.resource::<crate::player::Player>() == crate::player::Player::default());
        assert!(
            !world.resource::<benilla_world::schedule::WorldLive>().0,
            "the map is unloaded"
        );
        let idles = world.resource::<crate::game_loop::IdleList>().order();
        for gone in [
            IdleHandler::Client,
            IdleHandler::Movement,
            IdleHandler::Ui,
            IdleHandler::WorldFrame,
            IdleHandler::ZoneSounds,
            IdleHandler::WaterSounds,
        ] {
            assert!(!idles.contains(&gone), "{gone:?} in {idles:?}");
        }
    }

    /// The packet behind the end, which must find the game gone.
    fn next_packet() -> SessionEvent {
        SessionEvent::KickReason { reason: 0 }
    }

    fn left_world(rx: &Receiver<ClientCommand>) -> usize {
        rx.try_iter()
            .filter(|c| matches!(c, ClientCommand::LeftWorld))
            .count()
    }

    /// `SMSG_LOGOUT_COMPLETE` (`0x6b21b0`).
    #[test]
    fn a_logout_destroys_the_game_in_its_handler() {
        let _l = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (tmp, _home) = hermetic("logout");
        let (mut app, rx) = in_world();
        let world = app.world_mut();
        dispatch(world, vec![SessionEvent::LoggedOut, next_packet()]);
        assert_eq!(
            world.resource::<Behind>().0,
            [(ClientState::CharSelect, true, 0)],
            "the packet behind the logout finds the whole destroy done"
        );
        assert_destroyed(world, ClientState::CharSelect);
        assert_eq!(left_world(&rx), 1, "the writer is given up once, last");
        // The teardown the kept link reports behind it finds no game: the glue it came back to
        // stays.
        let glue = world.non_send_resource::<UiScript>().session();
        dispatch(
            world,
            vec![SessionEvent::Disconnected {
                reason: "logged out".into(),
                end: SessionEnd::LoggedOut,
            }],
        );
        assert_eq!(state(world), ClientState::CharSelect);
        assert_eq!(world.non_send_resource::<UiScript>().session(), glue);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// `SMSG_CHARACTER_LOGIN_FAILED` (`0x6b20a7`).
    #[test]
    fn a_refused_login_destroys_the_game_in_its_handler() {
        let _l = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (tmp, _home) = hermetic("refused");
        let (mut app, rx) = in_world();
        let world = app.world_mut();
        dispatch(
            world,
            vec![
                SessionEvent::CharacterLoginFailed { result: 1 },
                next_packet(),
            ],
        );
        assert_eq!(
            world.resource::<Behind>().0,
            [(ClientState::CharSelect, true, 0)]
        );
        assert_destroyed(world, ClientState::CharSelect);
        assert_eq!(left_world(&rx), 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The connection's end (`0x4daa8e`), a person's run: nothing reconnects it.
    #[test]
    fn a_lost_link_destroys_the_game_in_its_handler() {
        let _l = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (tmp, _home) = hermetic("lost");
        let _attended = EnvGuard::unset("WOW_UNATTENDED");
        let (mut app, rx) = in_world();
        let world = app.world_mut();
        dispatch(
            world,
            vec![
                SessionEvent::Disconnected {
                    reason: "world stream closed".into(),
                    end: SessionEnd::Lost,
                },
                next_packet(),
            ],
        );
        assert_eq!(
            world.resource::<Behind>().0,
            [(ClientState::Login, true, 0)]
        );
        assert_destroyed(world, ClientState::Login);
        assert_eq!(left_world(&rx), 0, "no link is left to give up");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An unattended run reconnects a lost link itself: its game stands, our player's entity with
    /// it, until the next entry.
    #[test]
    fn a_reconnecting_run_keeps_its_game() {
        let _l = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (tmp, _home) = hermetic("reconnect");
        let _unattended = EnvGuard::set("WOW_UNATTENDED", "1");
        let (mut app, _rx) = in_world();
        let world = app.world_mut();
        dispatch(
            world,
            vec![SessionEvent::Disconnected {
                reason: "world stream closed".into(),
                end: SessionEnd::Lost,
            }],
        );
        assert_eq!(state(world), ClientState::InWorld);
        assert_eq!(logged(world), "");
        assert_eq!(world.resource::<SelfGuid>().0, Some(ME));
        // The entry its roster's answer makes destroys the kept game first.
        world
            .resource_mut::<NextState<ClientState>>()
            .set(ClientState::InWorld);
        world.run_schedule(StateTransition);
        assert_eq!(state(world), ClientState::InWorld);
        assert_eq!(logged(world), "PLAYER_LEAVING_WORLD PLAYER_LOGOUT ");
        assert_eq!(world.resource::<SelfGuid>().0, None);
        assert!(
            world.contains_resource::<crate::ui_host::script::PendingEntryUiLoad>(),
            "and its own UI load is armed behind it"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// With no game up only the state follows (`0x406516`-`0x40651c`), which takes an Enter World
    /// still on its way: a link lost as the entry commits is the last word.
    #[test]
    fn a_link_lost_as_the_entry_commits_wins_over_it() {
        let _l = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (tmp, _home) = hermetic("entry");
        let (mut app, _rx) = in_world();
        let world = app.world_mut();
        world.insert_resource(State::new(ClientState::CharSelect));
        world.write_message(benilla_session::char_select::WorldEntryCommitted { guid: ME });
        world
            .resource_mut::<NextState<ClientState>>()
            .set(ClientState::InWorld);
        let glue = world.non_send_resource::<UiScript>().session();
        destroy_game(world, GameEnd::LinkLost);
        assert_eq!(state(world), ClientState::Login);
        assert!(world
            .resource::<Messages<benilla_session::char_select::WorldEntryCommitted>>()
            .is_empty());
        assert_eq!(logged(world), "", "no in-game UI was there to end");
        assert_eq!(
            world.non_send_resource::<UiScript>().session(),
            glue,
            "the glue that stands stays"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
