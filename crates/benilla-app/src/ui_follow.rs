//! The follow events, the reference's whole follow interface to the UI (there is no
//! `IsFollowing()`): `FollowUnit` arms inside its call (`0x5224c0` -> `0x72b4a0`), firing
//! `AUTOFOLLOW_END` when its cancel ends an armed follow (`0x727439`) and `AUTOFOLLOW_BEGIN` with
//! the followee's name once armed (`0x72b62a`); every other stop of an armed follow fires
//! `AUTOFOLLOW_END` at its own step: the movement cancels and the tick's leash (`0x7272c0`), our
//! own attack round, a knockback or a teleport, the mover's switch, an auto-move's arm, and the UI
//! shutdown (`0x528fdf`). A reloaded UI is told nothing until the next edge, as in 12340.

use bevy::prelude::*;

use benilla_ui::script::ScriptValue;

use crate::target::FollowArm;
use crate::ui_action::UiError;
use crate::ui_script::live::UiEvents;

/// `FollowUnit(name, exact)`'s arm and its lines and events, in 12340's order, queued in turn for
/// the caller's step: a miss or the gate's refusal shows its line; the leash's refusal ends an
/// armed follow first; an arm ends an armed follow, then fires `AUTOFOLLOW_BEGIN`.
pub(crate) fn follow_unit(world: &mut World, name: String, exact: bool) {
    let arm = match world.run_system_cached_with(crate::target::arm_follow, (name, exact)) {
        Ok(arm) => arm,
        Err(e) => {
            warn!("follow: the arm did not run: {e}");
            return;
        }
    };
    let mut ui = world.get_resource_or_init::<UiEvents>();
    match arm {
        FollowArm::Silent => {}
        FollowArm::Miss(key) | FollowArm::Refused(key) => {
            crate::ui_action::show_in_turn(&mut ui, "ui_follow", UiError::key(key));
        }
        FollowArm::TooFar { ended } => {
            if ended {
                ui.fire("AUTOFOLLOW_END", Vec::new());
            }
            crate::ui_action::show_in_turn(
                &mut ui,
                "ui_follow",
                UiError::key(crate::target::FOLLOW_TOO_FAR),
            );
        }
        FollowArm::Started { ended, name } => {
            if ended {
                ui.fire("AUTOFOLLOW_END", Vec::new());
            }
            ui.fire("AUTOFOLLOW_BEGIN", vec![ScriptValue::Str(name)]);
        }
    }
}

/// The stock `/follow` (`ChatFrame.lua:1507`) calls `FollowUnit(msg)` with no exact flag; the chat
/// layer parses it in Rust, so its arm runs as the send's own step.
pub(crate) fn follow_from_chat(commands: &mut Commands, name: String) {
    commands.queue(move |world: &mut World| {
        follow_unit(world, name, false);
        crate::ui_script::live::fire_handler_events(world);
    });
}

/// The cancel an auto-move's arm makes of an armed follow (`0x727400`): `AUTOFOLLOW_END`, no arguments
/// (`0x727439`), raised with the `World` lent as the arming step's commands apply.
pub(crate) fn announce_end(commands: &mut Commands) {
    commands.queue(|world: &mut World| {
        crate::ui_script::safe_world::raise(world, "AUTOFOLLOW_END", Vec::new());
    });
}

/// The tracking clear's end of an armed follow (`0x7272c0`): `AUTOFOLLOW_END`, no arguments, with the
/// follow still armed (`0x727306`), then the one auto-move cell's clear (`0x7273c7`-`0x7273e5`), which
/// takes with it a walk a listener armed. Whether a follow was armed.
pub(crate) fn end_follow(world: &mut World) -> bool {
    let armed = world
        .get_resource::<crate::player::FollowState>()
        .is_some_and(|f| f.guid.is_some());
    if armed {
        crate::ui_script::safe_world::raise(world, "AUTOFOLLOW_END", Vec::new());
        clear_auto_move(world);
    }
    armed
}

/// The auto-move cell idle, whatever it held, with no event.
fn clear_auto_move(world: &mut World) {
    if let Some(mut follow) = world.get_resource_mut::<crate::player::FollowState>() {
        follow.stop();
    }
    if let Some(mut approach) = world.get_resource_mut::<crate::player::Approach>() {
        approach.stop();
    }
}

/// The UI shutdown's tracking clear with its stop leg on the active player (`0x528f00` -> `0x7272c0(0, 1)` at `0x528fdf`), ahead of the world leave and `PLAYER_LOGOUT`; it acts only while that player is the mover (`0x7272ce`).
pub(crate) fn cancel_at_shutdown(world: &mut World) {
    let me = world
        .get_resource::<crate::net::SelfGuid>()
        .and_then(|g| g.0);
    let mover = world
        .get_resource::<crate::vehicle::MoverGlobal>()
        .map(|g| g.0);
    if me.is_some() && me == mover {
        crate::player::mover_sync::end_auto_move(world);
    }
}

/// The active mover's destructor (`0x734b50`): the auto-move state goes idle with no event (`0x734c06`), so a follow armed across a worldport's teardown ends silently.
pub(crate) fn clear_at_destroy(world: &mut World) {
    clear_auto_move(world);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shutdown's clear raises `END` once, with the `World` lent and the follow still armed
    /// (`0x727306` ahead of `0x7273c7`).
    #[test]
    fn a_stop_raises_end_once_with_the_world_lent() {
        let mut world = World::new();
        let mut follow = crate::player::FollowState::default();
        follow.start(42, 0);
        world.insert_resource(follow);
        world.insert_resource(crate::net::SelfGuid(Some(7)));
        world.insert_resource(crate::vehicle::MoverGlobal(7));
        let script = benilla_ui::script::UiScript::new().unwrap();
        let lua = script.lua().clone();
        let read = lua
            .create_function(|_, ()| {
                Ok(crate::ui_script::safe_world::with_world(|w| {
                    w.resource::<crate::player::FollowState>().guid
                })
                .flatten())
            })
            .unwrap();
        lua.globals().set("LentFollowee", read).unwrap();
        script
            .run(
                r#"SEEN = {}
                   local f = CreateFrame("Frame")
                   f:RegisterEvent("AUTOFOLLOW_END")
                   f:SetScript("OnEvent", function(self, event, name)
                       table.insert(SEEN, event .. ":" .. tostring(name) .. ":" .. tostring(LentFollowee()))
                   end)"#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        cancel_at_shutdown(&mut world);
        cancel_at_shutdown(&mut world);
        let seen: String = world
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval("return table.concat(SEEN, '|')")
            .unwrap();
        assert_eq!(seen, "AUTOFOLLOW_END:nil:42", "once, ahead of the clear");
        assert_eq!(world.resource::<crate::player::FollowState>().guid, None);
    }
}
