//! Where the in-game UI's load stands, as [`crate::frames::lifecycle`] leaves it: what the loading
//! screen waits on and every in-world feed's run condition.

use bevy::prelude::*;

/// The world-entry UI load still owed: armed at `OnEnter(InWorld)`, due
/// ([`crate::frames::lifecycle::entry_load_turn`]) once the loading cover is on screen.
/// `OnEnter(InWorld)` runs on the frame that first presents the cover, so a load there would freeze
/// the character screen for its whole duration. The wait is
/// [`crate::ui_host::loading_screen::EntryCover`]'s, and the loading screen does not clear while
/// this exists, so the reveal never precedes the UI.
#[derive(Resource, Default)]
pub(crate) struct PendingEntryUiLoad;

/// The login the entry load owes: `CMSG_PLAYER_LOGIN` for this guid on the poll's next pass
/// (`0x4db95a`), a frame after the UI init (`0x4db8f5` -> `0x405540`).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LoginOwed(pub(crate) u64);

/// Run condition for every in-world feed: the in-game UI is up on the VM in the world, since a feed
/// that fires or drains into a VM with no frames loses what it sends. The reference likewise
/// processes no world state before its UI is up: the login request waits for the UI
/// ([`LoginOwed`]), so every packet of the session lands in it.
///
/// A `/reload`'s load in flight ([`crate::game_loop::UiInitInFlight`]) holds them too: its VM
/// is out of the world until the load ends.
///
/// The entry load is armed at `OnEnter(InWorld)`, so the frame before that transition
/// (the character screen's) has neither the latch nor the state.
pub(crate) fn ingame_ui_up(
    pending: Option<Res<PendingEntryUiLoad>>,
    in_flight: Option<Res<crate::game_loop::UiInitInFlight>>,
    state: Option<Res<State<benilla_session::char_select::ClientState>>>,
) -> bool {
    pending.is_none()
        && in_flight.is_none()
        && state.is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld)
}

/// [`ingame_ui_up`] read off the `World`, for a handler's step.
pub(crate) fn ingame_ui_up_in(world: &World) -> bool {
    world.get_resource::<PendingEntryUiLoad>().is_none()
        && world
            .get_resource::<crate::game_loop::UiInitInFlight>()
            .is_none()
        && world
            .get_resource::<State<benilla_session::char_select::ClientState>>()
            .is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld)
}

/// The share of the in-game UI load's files run, 0 to 1, for the loading screen's bar: the
/// reference's TOC loader reports each file (`0x814340` -> `0x40af90`). In the world only between
/// the load's slices, a world entry's or a `/reload`'s.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub(crate) struct UiLoadProgress(pub(crate) f32);
