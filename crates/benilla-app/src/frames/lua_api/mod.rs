//! The 3.3.5a Lua functions over the client: what each reads ([`live`]) and what each does
//! ([`calls`]), through the frame or the part of the game that owns the state. The UI's host lends
//! the `World` to every call into Lua and names none of this: it takes [`seat`] as a hook
//! ([`LuaApi`]).

use benilla_ui::script::{world_loan, LiveState, UiScript};
use bevy::prelude::*;

use crate::ui_host::script::safe_world::{with_world, LuaApi};

pub(crate) mod calls;
pub(crate) mod live;

pub(crate) fn plugin(app: &mut App) {
    app.insert_resource(API);
}

/// The client's functions, for the host's loan.
pub(crate) const API: LuaApi = LuaApi(seat);

/// Hang the functions on `script` as the `World` is lent to it.
fn seat(world: &mut World, script: &mut UiScript) {
    let lua = script.lua();
    world_loan::set_live_access(live_access);
    world_loan::set_reputation_access(crate::frames::reputation::live_access);
    benilla_ui::script::set_apply(lua, calls::apply_in_call);
    benilla_ui::script::set_answer(lua, calls::answer_in_call);
    world.insert_resource(crate::frames::cast::MacroCasts(script.macro_run()));
}

/// The verbs' view over the lent `World`, built for the one read.
fn live_access(f: &mut dyn FnMut(&mut dyn LiveState)) -> bool {
    with_world(|w| live::with_world_view(w, |l| f(l))).is_some()
}

#[cfg(test)]
mod tests {
    /// The client seats the functions: every call into Lua takes them off the `World`.
    #[test]
    fn the_client_seats_its_lua_functions() {
        let app = crate::game_plugins::schedule_tests::headless_client();
        assert!(app.world().contains_resource::<super::LuaApi>());
    }
}
