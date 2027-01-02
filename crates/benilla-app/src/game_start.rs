//! The game's start, when a character enters the world, as 12340's (`0x405540`) runs it: what the
//! last game left is reset, the UI loads, and the idles of the world take their place on the list.
//! [`crate::game_loop`] runs the game from there, and [`crate::game_destroy`] ends it.
//!
//! 12340 runs it in one call of the glue's idle (`0x4db8f5`) and sends the login on the next
//! (`0x4db95a`), so no packet of the session arrives before it is done. Here the UI load spreads
//! over frames ([`EntryLoad`]), with every packet held.

use bevy::prelude::*;

use benilla_session::char_select::{ClientState, Roster};

use crate::frames::lifecycle::{self, EntryLoad, EntryLoaded};
use crate::game_loop::{register_idle, IdleHandler, IdleWork};
use crate::ui_host::script::LoginOwed;

/// The start in the glue's idle (`0x4dab40`), behind that idle's own polls.
pub(crate) fn plugin(app: &mut App) {
    app.add_systems(
        OnTransition {
            exited: ClientState::InWorld,
            entered: ClientState::InWorld,
        },
        crate::game_destroy::destroy_kept_game,
    )
    .add_systems(OnEnter(ClientState::InWorld), lifecycle::arm_entry_ui_load)
    .add_systems(
        IdleWork(IdleHandler::Glue),
        (send_owed_login, run_pending_start)
            .chain()
            .after(crate::glue::login::to_select_on_auth),
    );
}

/// The start of the entry that is armed, once the loading screen has been drawn (`0x4db864`), then
/// its UI load's next files each frame, then its end.
pub(crate) fn run_pending_start(world: &mut World) {
    let load = match lifecycle::entry_load_turn(world) {
        EntryLoad::Due { covering } => {
            let login = start_game(world);
            lifecycle::begin_entry_load(world, login, covering)
        }
        load => load,
    };
    if let EntryLoad::Up(loaded) = load {
        finish_start(world, loaded);
    }
}

/// The start ahead of the UI load, and the character whose login it owes.
fn start_game(world: &mut World) -> Option<u64> {
    // The character's account data opens (`0x4055cf`). Its slots wait for the character's times,
    // which only the login brings.
    let pick = world
        .get_resource::<Roster>()
        .and_then(|r| r.pending_row().map(|row| (row.guid, row.name.clone())));
    if let Some((guid, name)) = &pick {
        crate::runtime::account_data::open_character_scope(world, *guid, name);
    }
    // The zone sounds' idle, then the water sounds' (`0x4055e7` -> `0x4c9bd7`, `0x4d2747`).
    register_idle(world, IdleHandler::ZoneSounds);
    register_idle(world, IdleHandler::WaterSounds);
    crate::sound::zone::reset_intro_cooldowns(world);
    initialize_game_ui(world);
    pick.map(|(guid, _)| guid)
}

/// The game UI's init ahead of its load (`0x4055f6` -> `0x52b550`), never run by a `/reload`.
pub(crate) fn initialize_game_ui(world: &mut World) {
    // `0x52b7ce`, `0x52b7d8`, `0x52b805`, `0x52b82d`, `0x52b832`, `0x52b85a`, `0x52b882`.
    crate::frames::minimap::initialize_game(world);
    crate::frames::party::net::initialize_game(world);
    crate::spell::combo::clear_pet_points(world);
    crate::frames::battlefield_score::initialize_game(world);
    crate::frames::auction::initialize_game(world);
    crate::frames::lfg::initialize_game(world);
    crate::frames::rune::initialize_game(world);
    // The player has control (`0x52b8a0`), however the last game ended, and no combo points
    // (`0x52b918`-`0x52b924`).
    if let Some(mut control) = world.get_resource_mut::<benilla_session::net::ControlFlag>() {
        control.0 = true;
    }
    crate::spell::combo::clear_player_points(world);
}

/// The objects' inits, behind the UI load that ends the game UI's (`0x52baa3`): an addon's file
/// scope still reads the last character's spell modifiers, which no shutdown clears.
fn initialize_objects(world: &mut World) {
    // The units' (`0x40562b`): the spell modifiers (`0x742a5c` -> `0x8100e0`).
    crate::spell::mods::clear_on_world_enter(world);
    // The player client's (`0x405635`): the area triggers' timer (`0x6e8f67`).
    crate::game_world::area_trigger::arm_area_triggers(world);
    // The players' (`0x40563a`): the creature vision (`0x6e45f2`), the swing refusal (`0x6e4638`).
    crate::units::entities::seen_as::start_session_vision(world);
    crate::spell::swing_refusal::initialize_game(world);
}

/// The start behind the UI load: the objects' inits, the world's idles, then the login owed to the
/// next pass.
fn finish_start(world: &mut World, loaded: EntryLoaded) {
    initialize_objects(world);
    // The movement init registers the movement idle at 2.0 (`0x405662` -> `0x4015d3`), then the
    // start the client idle (`0x40566e`), which so runs ahead of the UI idle the load registered.
    register_idle(world, IdleHandler::Movement);
    register_idle(world, IdleHandler::Client);
    if let Some(guid) = loaded.login {
        world.insert_resource(LoginOwed(guid));
    }
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line("ui", "in-game UI up");
    }
    // Every entry logs the load's cost, whether the cover hid it, the frames it spread over, and
    // the session every `VmMemo` keys on.
    info!(
        "ui_script: in-game UI up in {:.0} ms over {} frame(s) (behind the cover: {}, vm session: {})",
        loaded.started.elapsed().as_secs_f32() * 1000.0,
        loaded.slices,
        loaded.covering,
        world
            .get_non_send_resource::<benilla_ui::script::UiScript>()
            .map_or(0, benilla_ui::script::UiScript::session),
    );
}

/// The login the last pass's start owes (`0x4db909`-`0x4db95a`), still in the world it was loaded
/// for; leaving the world drops it.
pub(crate) fn send_owed_login(world: &mut World) {
    let Some(LoginOwed(guid)) = world.remove_resource::<LoginOwed>() else {
        return;
    };
    let in_world = world
        .get_resource::<State<ClientState>>()
        .is_some_and(|s| *s.get() == ClientState::InWorld);
    if !in_world {
        return;
    }
    info!("ui_script: the in-game UI is up — logging in");
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line("ui", "login owed by the UI load");
    }
    if let Some(pick) = world.get_resource::<benilla_session::net::CharPick>() {
        let _ = pick.0.send(benilla_session::net::CharRequest::Enter(guid));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::lfg::InstanceDifficulty;
    use crate::game_world::area_trigger::area_trigger_timer_due;
    use crate::spell::combo::{Banked, ComboPoints};
    use crate::spell::mods::SpellModifiers;
    use crate::ui_host::script::PendingEntryUiLoad;
    use benilla_session::net::ControlFlag;

    /// The client at an armed entry, over what an earlier game left. A capture loads no UI.
    fn armed_entry() -> App {
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        let world = app.world_mut();
        world.insert_resource(crate::runtime::run_mode::CaptureMode);
        world.insert_resource(State::new(ClientState::InWorld));
        let banked = Banked {
            target: 9,
            points: 5,
        };
        *world.resource_mut::<ComboPoints>() = ComboPoints {
            player: banked,
            pet: banked,
        };
        world.resource_mut::<SpellModifiers>().set_class_family(3);
        world.resource_mut::<InstanceDifficulty>().0 = 1;
        world.resource_mut::<ControlFlag>().0 = false;
        lifecycle::arm_entry_ui_load(world);
        app
    }

    /// What of the earlier game still stands: its points and its pet's, class family, difficulty,
    /// lost control and, with no timer armed, its stopped area triggers.
    fn left_over(world: &World) -> [bool; 6] {
        let combo = world.resource::<ComboPoints>();
        [
            combo.player != Banked::default(),
            combo.pet != Banked::default(),
            world.resource::<SpellModifiers>().class_family() != 0,
            world.resource::<InstanceDifficulty>().0 != 0,
            !world.resource::<ControlFlag>().0,
            area_trigger_timer_due(world).is_none(),
        ]
    }

    #[test]
    fn a_start_resets_what_the_last_game_left() {
        let mut app = armed_entry();
        let world = app.world_mut();
        assert_eq!(left_over(world), [true; 6], "armed, not started");
        run_pending_start(world);
        assert_eq!(left_over(world), [false; 6]);
        assert!(!world.contains_resource::<PendingEntryUiLoad>());
    }

    /// The start waits for the loading screen to be drawn (`0x4db864`), and resets nothing before.
    #[test]
    fn a_start_waits_for_its_loading_screen() {
        let mut app = armed_entry();
        let world = app.world_mut();
        world.insert_resource(crate::ui_host::loading_screen::LoadingScreen::test_covering());
        world.insert_resource(crate::ui_host::loading_screen::EntryCover::default());
        for _ in 0..2 {
            world
                .resource_mut::<crate::ui_host::loading_screen::EntryCover>()
                .tick(true);
            run_pending_start(world);
            assert_eq!(left_over(world), [true; 6]);
        }
        world
            .resource_mut::<crate::ui_host::loading_screen::EntryCover>()
            .tick(true);
        run_pending_start(world);
        assert_eq!(left_over(world), [false; 6]);
    }

    /// The world left before the start: nothing of it runs.
    #[test]
    fn leaving_ahead_of_the_start_drops_it() {
        let mut app = armed_entry();
        let world = app.world_mut();
        world.insert_resource(State::new(ClientState::CharSelect));
        run_pending_start(world);
        assert_eq!(left_over(world), [true; 6]);
        assert!(!world.contains_resource::<PendingEntryUiLoad>());
    }
}
