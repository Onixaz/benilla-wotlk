//! Our create's sends, as the reference's: none goes out on the login edge alone, which fires
//! before the server seats the player; the create sends `CMSG_PLAYED_TIME` (`0x6e6e27`) and
//! `CMSG_SET_ACTIVE_MOVER` (`0x6e8160` -> `0x513880`), then runs the UI's world entry in its step
//! (`0x6e8186`), whose parts send the rest in their call order. This harness has no in-game UI up,
//! so only the create's pet step runs there and the cascade sends its ask; a worldport's fresh
//! create sends them all again.

use bevy::prelude::*;
use crossbeam_channel::Receiver;

use benilla_session::net::{
    ClientCommand, EnteredWorldMessage, Guid, GuidIndex, NetCommands, NetStatus, SelfGuid,
    ServerWallClock,
};

const ME: u64 = 0x0000_0000_0000_0042;

/// Logged in as [`ME`], with the cascade's pet ask scheduled as the client schedules it.
fn app() -> (App, Receiver<ClientCommand>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut app = App::new();
    app.insert_resource(NetCommands(tx))
        .insert_resource(SelfGuid(Some(ME)))
        .insert_resource(NetStatus {
            connected: true,
            last_reason: None,
        })
        // The in-game UI not yet up.
        .insert_resource(State::new(
            benilla_session::char_select::ClientState::CharSelect,
        ))
        .init_resource::<ServerWallClock>()
        .init_resource::<GuidIndex>()
        .init_resource::<benilla_session::net::PlayedClock>()
        .init_resource::<crate::windows::pet::PetBar>()
        .init_resource::<crate::windows::pet::possess::PossessSpell>()
        .init_resource::<crate::windows::pet::possess::WorldEntryPetStep>()
        .init_resource::<crate::ui_host::script::live::UiEvents>()
        .add_message::<EnteredWorldMessage>()
        .add_systems(Update, super::tag_self_player);
    (app, rx)
}

/// The login edge `connected` writes at `CMSG_PLAYER_LOGIN`.
fn log_in(app: &mut App) {
    app.world_mut().write_message(EnteredWorldMessage {
        tutorial_flags: None,
    });
}

/// Our create block with `fields`: the object spawned and indexed, then the create's tail.
fn create_with(app: &mut App, fields: &[(u16, u32)]) -> Entity {
    let me = app
        .world_mut()
        .spawn((
            Guid(ME),
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(fields)),
        ))
        .id();
    app.world_mut().resource_mut::<GuidIndex>().0.insert(ME, me);
    crate::net::enter_world_at_create(app.world_mut(), ME);
    me
}

fn self_create(app: &mut App) -> Entity {
    create_with(app, &[])
}

fn sent(rx: &Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter()
        .map(|c| match c {
            ClientCommand::SetActiveMover { guid } => format!("SetActiveMover {guid:#x}"),
            other => format!("{other:?}"),
        })
        .collect()
}

fn the_sends() -> Vec<String> {
    vec![
        "PlayedTime { show: false }".into(),
        format!("SetActiveMover {ME:#x}"),
    ]
}

/// cmangos drops each of them as "the player has not logged in yet" when it beats the load,
/// so the login edge sends none.
#[test]
fn the_login_edge_alone_sends_nothing() {
    let (mut app, rx) = app();
    log_in(&mut app);
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// The create sends in its step, tags the object ours, and later frames send nothing.
#[test]
fn the_self_create_sends_them_in_the_reference_order() {
    let (mut app, rx) = app();
    log_in(&mut app);
    app.update();
    let me = self_create(&mut app);
    assert_eq!(sent(&rx), the_sends());
    assert!(app
        .world()
        .get::<benilla_session::net::SelfPlayer>(me)
        .is_some());
    app.update();
    app.update();
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// A cross-map worldport purges the streamed world and the server creates us afresh (the reference
/// rebuilds the object manager; the create takes the login's route).
#[test]
fn a_worldport_create_sends_them_again() {
    let (mut app, rx) = app();
    log_in(&mut app);
    let first = self_create(&mut app);
    app.update();
    assert_eq!(sent(&rx), the_sends());
    app.world_mut().despawn(first);
    app.update();
    assert_eq!(sent(&rx), Vec::<String>::new(), "nothing between the two");
    self_create(&mut app);
    assert_eq!(sent(&rx), the_sends());
}

/// The clock lives on the player: each create unseeds it (`0x6e6dfe`), so another character, or the
/// same one after a worldport, reads 0 until its own answer (`0x6cf443`), never the last player's
/// total.
#[test]
fn a_create_unseeds_the_played_clock() {
    let (mut app, _rx) = app();
    log_in(&mut app);
    let first = self_create(&mut app);
    app.world_mut()
        .resource_mut::<benilla_session::net::PlayedClock>()
        .0 = Some((360_000, std::time::Instant::now()));
    assert_eq!(
        app.world()
            .resource::<benilla_session::net::PlayedClock>()
            .now(),
        360_000
    );
    app.world_mut().despawn(first);
    self_create(&mut app);
    assert_eq!(
        app.world()
            .resource::<benilla_session::net::PlayedClock>()
            .now(),
        0
    );
}

/// A create with no in-game UI up runs the pet step there (`0x5281fe` -> `0x5d6e60`): its clear,
/// then on a pet out its ask inside the create, once (`0x5d6ed6`); the UI init's entry then skips the step.
#[test]
fn a_create_before_the_ui_asks_its_pets_bar_once() {
    use benilla_protocol::field::FIELD_UNIT_SUMMON;
    let (mut app, rx) = app();
    app.world_mut()
        .resource_mut::<crate::windows::pet::PetBar>()
        .spells
        .pet_guid = 0x2A;
    log_in(&mut app);
    create_with(&mut app, &[(FIELD_UNIT_SUMMON, 0x2A)]);
    assert!(!app
        .world()
        .resource::<crate::windows::pet::PetBar>()
        .has_bar());
    let mut want = the_sends();
    want.push("RequestPetInfo".into());
    assert_eq!(sent(&rx), want);
    crate::windows::pet::possess::world_entry_step(app.world_mut());
    assert_eq!(sent(&rx), Vec::<String>::new(), "spent at the create");
    app.update();
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// With no charm or summon the step asks nothing (`0x5d6ea6`).
#[test]
fn a_create_with_no_pet_field_asks_nothing() {
    let (mut app, rx) = app();
    log_in(&mut app);
    self_create(&mut app);
    app.update();
    assert_eq!(sent(&rx), the_sends());
}

/// The entry's own pet step, run where the UI is up, clears the bar and then asks in its call
/// (`0x5d6e6d` before `0x5d6ed6`), so an answer can only land on the cleared bar.
#[test]
fn the_entrys_pet_step_asks_after_its_clear() {
    use benilla_protocol::field::FIELD_UNIT_SUMMON;
    let (mut app, rx) = app();
    app.world_mut()
        .resource_mut::<crate::windows::pet::PetBar>()
        .spells
        .pet_guid = 0x2A;
    let me = app
        .world_mut()
        .spawn((
            Guid(ME),
            benilla_session::net::SelfPlayer,
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                FIELD_UNIT_SUMMON,
                0x2A,
            )])),
        ))
        .id();
    app.world_mut().resource_mut::<GuidIndex>().0.insert(ME, me);
    crate::windows::pet::possess::world_entry_step(app.world_mut());
    assert_eq!(sent(&rx), vec!["RequestPetInfo".to_string()]);
    assert!(!app
        .world()
        .resource::<crate::windows::pet::PetBar>()
        .has_bar());
}

/// With the in-game UI up the create runs the UI's world entry in its step (`0x6e8186`), whose parts
/// send in their call order: the quest log's time query (`0x5281db` -> `0x5e6fd7`), the pet step's
/// ask (`0x5281fe` -> `0x5d6ed6`), the mail part's query (`0x52822b` -> `0x571530`), the
/// battlefield's status request (`0x528230` -> `0x54cc40`), then the dungeon finder's (`0x528267`).
#[test]
fn a_create_with_the_ui_up_sends_the_entrys_parts_in_their_order() {
    use benilla_protocol::field::FIELD_UNIT_SUMMON;
    let (mut app, rx) = app();
    app.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ))
    .init_resource::<crate::windows::mail::MailPending>()
    .init_resource::<crate::windows::battlefield::Battlefield>()
    .init_resource::<crate::windows::battlefield::StatusRequestOwed>()
    .init_resource::<crate::windows::battlefield::BattlefieldQueue>();
    log_in(&mut app);
    create_with(&mut app, &[(FIELD_UNIT_SUMMON, 0x2A)]);
    let sends = sent(&rx);
    let at = |name: &str| {
        sends
            .iter()
            .position(|s| s.starts_with(name))
            .unwrap_or_else(|| panic!("{name} in {sends:?}"))
    };
    assert_eq!(&sends[..2], &the_sends()[..]);
    assert!(at("QueryTime") < at("RequestPetInfo"), "{sends:?}");
    assert!(at("RequestPetInfo") < at("QueryNextMailTime"), "{sends:?}");
    assert!(
        at("QueryNextMailTime") < at("BattlefieldStatusRequest"),
        "{sends:?}"
    );
    assert!(
        at("BattlefieldStatusRequest") < at("Lfg(GetStatus)"),
        "{sends:?}"
    );
    app.update();
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "the cascade asks no second time"
    );
}
