//! The `World` lent into every call into Lua through a scoped loan: an exclusive system lends its
//! `&mut World` through [`lend`] for the length of its calls into Lua, and a verb, or the system
//! itself between its calls, borrows it through [`with_world`] at the moment it reads or writes. A
//! raise holds no borrow, so a listener's nested press takes the `World` itself, as 12340 re-enters
//! the cast entry from a `UNIT_SPELLCAST_SENT` listener before the outer GCD arm (`0x80b556`,
//! `0x80b583`); a borrow held across one panics in the listener, never aliases.

use benilla_ui::script::{world_loan, ScriptValue, UiScript};
use bevy::prelude::*;

/// The Lua functions over the client, hung on the VM as the `World` is lent to it: the frames' own,
/// which the host takes as a hook.
#[derive(Resource, Clone, Copy)]
pub(crate) struct LuaApi(pub(crate) fn(&mut World, &mut UiScript));

/// The functions the client's plugin seated; a test's partial world takes the client's own.
fn lua_api(world: &World) -> LuaApi {
    #[cfg(test)]
    if !world.contains_resource::<LuaApi>() {
        return super::test_live::CLIENT_API;
    }
    *world.resource::<LuaApi>()
}

/// Run `f` on the VM with the `World` lent to every verb it reaches; `None` with no VM. The VM stays
/// in the `World`: `f` gets another handle on it, so a nested step reads it there too.
pub(crate) fn lend<R>(world: &mut World, f: impl FnOnce(&mut UiScript) -> R) -> Option<R> {
    let mut script = world.get_non_send_resource::<UiScript>()?.share();
    Some(lend_to(world, &mut script, f))
}

/// Run `f` on `script`, a handle on the VM held by the caller, with the `World` lent.
pub(crate) fn lend_to<R>(
    world: &mut World,
    script: &mut UiScript,
    f: impl FnOnce(&mut UiScript) -> R,
) -> R {
    let lua = script.lua().clone();
    lua_api(world).0(world, script);
    benilla_ui::script::set_world_frame_step(&lua, crate::game_loop::run_world_frame_work);
    // The host's CVar writes since Lua last ran are what `GetCVar` answers (one table, `0x7668c0`).
    crate::runtime::cvars::reach_vm(world, script);
    // A VM held out of the `World` (the world-entry addon walk, `/reload`) sits in it for the loan,
    // so every verb, step and raise the call reaches finds the VM that called: 12340 has one Lua
    // state (loaded at `0x81acc9`), and a raise runs its listeners inside the call (`0x81b530`).
    let parked = !world.contains_non_send::<UiScript>();
    if parked {
        world.insert_non_send_resource(script.share());
    }
    let out = world_loan::lend(&lua, world, || f(script));
    if parked
        && world
            .get_non_send_resource::<UiScript>()
            .is_some_and(|s| s.session() == script.session())
    {
        world.remove_non_send_resource::<UiScript>();
    }
    out
}

/// One call into Lua from an exclusive system that holds the parameters `$p` of its
/// `SystemState` `$state`: the parameters are dropped, the `World` is lent for `$body` (run on the
/// VM as `$s`), and the parameters are fetched again, so no borrow of the `World` is held across
/// the call and what a verb wrote is what the system reads after it. `None` with no VM.
macro_rules! lua {
    ($world:expr, $state:expr, $p:ident, |$s:ident| $body:expr) => {{
        $crate::ui_host::script::safe_world::release($p);
        let out = $crate::ui_host::script::safe_world::lend($world, |$s| $body);
        $p = $state.get_mut($world);
        out
    }};
}
pub(crate) use lua;

/// End a system's borrow of the `World` by taking its parameters, before a call into Lua.
pub(crate) fn release<P>(_params: P) {}

/// `f` over the lent `World`, `None` with none lent; panics while the loan is already borrowed.
pub(crate) fn with_world<R>(f: impl FnOnce(&mut World) -> R) -> Option<R> {
    world_loan::with_lent::<World, R>(f)
}

/// Run `f` with the world's VM taken out of it, then put back: a host step that both reads the
/// `World` and calls into the VM, lending the `World` itself where Lua runs. `None` with no VM.
pub(crate) fn with_vm_out<R>(
    world: &mut World,
    f: impl FnOnce(&mut World, &mut UiScript) -> R,
) -> Option<R> {
    let mut script = world.remove_non_send_resource::<UiScript>()?;
    let out = f(world, &mut script);
    world.insert_non_send_resource(script);
    Some(out)
}

/// Fire `event` with the `World` lent: the step's raise, holding no borrow.
pub(crate) fn raise(world: &mut World, event: &'static str, args: Vec<ScriptValue>) {
    lend(world, |script| script.fire_event(event, args));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vm(world: &mut World, src: &str) {
        let script = UiScript::new().expect("a VM");
        script.run(src).expect("the chunk runs");
        world.insert_non_send_resource(script);
    }

    fn eval<T: mlua::FromLua>(world: &World, src: &str) -> T {
        world
            .non_send_resource::<UiScript>()
            .eval::<T>(src)
            .unwrap()
    }

    /// A verb reaches the lent `World` through the view (the control flag through `read_live`),
    /// and the loan ends with the call.
    #[test]
    fn a_verb_reads_the_lent_world_through_the_view() {
        let mut world = World::new();
        vm(&mut world, "");
        let lua = world.non_send_resource::<UiScript>().lua().clone();
        let f = lua
            .create_function(|_, ()| Ok(benilla_ui::script::read_live(|l| l.has_control())))
            .unwrap();
        lua.globals().set("LentHasControl", f).unwrap();
        world.insert_resource(benilla_session::net::ControlFlag(false));
        let seen = lend(&mut world, |s| {
            s.eval::<Option<bool>>("return LentHasControl()").unwrap()
        });
        assert_eq!(seen.flatten(), Some(false));
        assert_eq!(
            eval::<Option<bool>>(&world, "return LentHasControl()"),
            None
        );
    }

    /// A VM held out of the `World` (a load) sits in it for the loan: a host step the call reaches
    /// raises to its listeners inside the call (`0x81b530`), and the loan ends with the VM out again.
    #[test]
    fn a_step_inside_a_load_raises_to_the_vm_that_called() {
        let mut world = World::new();
        let mut script = UiScript::new().expect("a VM");
        script
            .run(
                r#"local f = CreateFrame("Frame")
                   f:RegisterEvent("PLAYER_ENTERING_WORLD")
                   f:SetScript("OnEvent", function() Heard = (Heard or 0) + 1 end)"#,
            )
            .expect("the chunk runs");
        let lua = script.lua().clone();
        let step = lua
            .create_function(|_, ()| {
                Ok(with_world(|w| raise(w, "PLAYER_ENTERING_WORLD", Vec::new())).is_some())
            })
            .unwrap();
        lua.globals().set("RaiseFromStep", step).unwrap();
        let stepped = lend_to(&mut world, &mut script, |s| {
            s.eval::<bool>("return RaiseFromStep()").unwrap()
        });
        assert!(stepped, "the step ran with the World lent");
        assert_eq!(script.eval::<Option<i64>>("return Heard").unwrap(), Some(1));
        assert!(
            !world.contains_non_send::<UiScript>(),
            "the loan ends with the VM out of the World"
        );
    }

    /// A `World` borrow held across a raise fails the debug build where the loan ends, although
    /// the VM's handler guard turned the listener's panic into a script error.
    #[test]
    #[cfg(debug_assertions)]
    fn a_world_borrow_held_across_a_raise_is_a_hard_failure() {
        let mut world = World::new();
        vm(
            &mut world,
            r#"local f = CreateFrame("Frame")
               f:RegisterEvent("PLAYER_ENTERING_WORLD")
               f:SetScript("OnEvent", function() LentHasControl() end)"#,
        );
        let lua = world.non_send_resource::<UiScript>().lua().clone();
        let f = lua
            .create_function(|_, ()| Ok(benilla_ui::script::read_live(|l| l.has_control())))
            .unwrap();
        lua.globals().set("LentHasControl", f).unwrap();
        let held = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lend(&mut world, |script| {
                with_world(|_held| script.fire_event("PLAYER_ENTERING_WORLD", Vec::new()));
            })
        }));
        let message = held
            .err()
            .and_then(|e| e.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        assert!(message.contains("borrowed across a raise"), "{message}");
    }
}
