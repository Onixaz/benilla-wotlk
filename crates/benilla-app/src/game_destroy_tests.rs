//! The game's destroy, one test per handler that ends the character: a logout, a refused login, a
//! lost link. Each runs the whole routine inside its handler, ahead of the next packet, with no
//! walk or paint between.

use super::*;

use benilla_protocol::{EntityKind, ObjectFields, SessionEnd, SessionEvent, SessionEventKind};
use benilla_ui::script::UiScript;
use crossbeam_channel::Receiver;

use crate::host::local_state::test_env::{EnvGuard, ENV_LOCK};
use crate::net::handlers::{dispatch, NetHandlerApp};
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

/// The client in the world as [`ME`] with [`MOB`] streamed beside us, its world leave armed as an
/// entry arms it, and an in-game UI whose listeners write what each event reads into a CVar, which
/// outlives the VM.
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
        .resource_mut::<crate::ui_host::script::LeavingWorldArmed>()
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
        .resource::<crate::host::cvars::Cvars>()
        .get("destroyLog")
        .unwrap_or_default()
        .to_string()
}

fn state(world: &World) -> ClientState {
    *world.resource::<State<ClientState>>().get()
}

/// A home of its own, or the shutdown's files land in the checkout's.
pub(crate) fn hermetic(tag: &str) -> (std::path::PathBuf, EnvGuard) {
    let tmp = std::env::temp_dir().join(format!("benilla-destroy-{tag}-{}", std::process::id()));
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
    // The teardown the kept link reports behind it finds no game: the glue it came back to stays.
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

/// An unattended run reconnects a lost link itself: its game stands, our player's entity with it,
/// until the next entry.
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

/// With no game up only the state follows (`0x406516`-`0x40651c`), which takes an Enter World still
/// on its way: a link lost as the entry commits is the last word.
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
