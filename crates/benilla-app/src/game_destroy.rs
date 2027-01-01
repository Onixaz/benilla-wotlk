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
    crate::glue::loading_screen::disable(world);
    crate::glue::char_select::leave_character(world);
    let (state, screen) = end.screen();
    enter_state(world, state);
    // The refusal is the glue's state ahead of its screen, whose roster ask reads it (`0x4066a0`,
    // `0x4d95c0`).
    if let GameEnd::LoginRefused(result) = end {
        crate::ui_host::script::glue_mgr::character_login_refused(world, result);
    }
    if up {
        crate::ui_host::script::resume_glue(world, screen);
    }
}

/// An unattended run reconnects a lost link with its game still up, where 12340 never enters a
/// world over another: the entry that follows destroys the kept game first.
pub(crate) fn destroy_kept_game(world: &mut World) {
    destroy(world);
    crate::ui_host::script::resume_glue(world, GlueScreen::Login);
}

fn destroy(world: &mut World) {
    destroy_game_head(world);
    destroy_objects(world);
    // The screen effect clears (`0x406616`), then the map unloads.
    crate::sound::zone::clear_screen_effect(world);
    benilla_world::schedule::leave_world(world);
    crate::ui_host::script::end_ui_session(world);
    shutdown_game_ui(world);
    // The zone sounds' shutdown takes their idle off the list (`0x4c9bf6`), then the water sounds'
    // (`0x4d276f`); then every sound stops (`0x406650`).
    unregister_idle(world, IdleHandler::ZoneSounds);
    unregister_idle(world, IdleHandler::WaterSounds);
    crate::sound::end_game(world);
    // The character's account data closes, its uploads sent by the UI's shutdown.
    crate::host::account_data::release_character(world);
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
    crate::windows::loot_roll::shutdown(world);
    unregister_idle(world, IdleHandler::Movement);
    crate::spell::targeting::stop_targeting_in_world(world);
    // Our player goes with the object manager (`0x406601` -> `0x6e5090`), its world leave first.
    crate::game_world::cinematic::abandon_on_leaving_world(world);
    crate::windows::unit::destroy_active_player(world);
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
    crate::windows::dressup::drop_rooms(world);
    crate::windows::dialog_verbs::area_spirit_healer_leave_world(world);
    // The minimap's (`0x52916d`).
    crate::windows::minimap::shutdown_game_mask(world);
    crate::windows::aura::end_session_tracking(world);
    crate::game_world::poi_marker::leave_world(world);
    // The chat's (`0x529172` -> `0x5072b0`).
    crate::windows::chat::end_session(world);
    crate::windows::tradeskill::shutdown_game(world);
    crate::windows::reputation::shutdown(world);
    crate::windows::char::free_skills(world);
    crate::windows::talent::shutdown(world);
    crate::windows::instance::forget_witness(world);
    crate::net::reset_phase_mask(world);
    crate::windows::lfg::shutdown_game(world);
    crate::windows::achievement::end_session(world);
    crate::game_world::area::shutdown_zone_state(world);
    crate::windows::mirror::shutdown_game(world);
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
#[path = "game_destroy_tests.rs"]
pub(crate) mod tests;
