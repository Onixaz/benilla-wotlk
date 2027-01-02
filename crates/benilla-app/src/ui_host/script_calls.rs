//! A host step run inside the Lua call that reached it: what the step raises queues while it holds
//! the `World`, and fires as it returns with the `World` lent again, so a listener's own call nests
//! inside the raise. In the reference each such call is done when it returns.

use bevy::prelude::*;

use benilla_ui::script::UiScript;

/// Run `step`, a host step that holds the lent `World`, inside the Lua call that reached it: it
/// raises nothing on the VM while it holds the `World` (a debug build fails one that does); its
/// signals, lines and a press's edges queue on the handler queue, and fire as it returns with the
/// `World` lent again, so a listener's own call applies nested.
pub(crate) fn in_call_step<R>(world: &mut World, step: impl FnOnce(&mut World) -> R) -> R {
    step_then_fire(world, step, |_, _| ())
}

/// Run `step`, which lends the `World` on for the Lua it runs, as its own turn inside the call that reached it: what it queues fires as it returns, an enclosing turn's queue set aside.
pub(crate) fn own_turn<R>(world: &mut World, step: impl FnOnce(&mut World) -> R) -> R {
    use crate::ui_host::script::live::UiEvents;
    let earlier = world.get_resource_or_init::<UiEvents>().set_aside();
    let out = step(world);
    crate::ui_host::script::live::fire_handler_events(world);
    world.resource_mut::<UiEvents>().put_back(earlier);
    out
}

/// [`in_call_step`], with `tail` run on the step's result after its borrows end and ahead of its
/// raises.
pub(crate) fn step_then_fire<R>(
    world: &mut World,
    step: impl FnOnce(&mut World) -> R,
    tail: impl FnOnce(&mut World, &R),
) -> R {
    use crate::ui_host::script::live::UiEvents;
    if world.get_non_send_resource::<UiScript>().is_none() {
        let out = step(world);
        tail(world, &out);
        return out;
    }
    // What an enclosing turn queued stays its own, fired by it.
    let earlier = world.get_resource_or_init::<UiEvents>().set_aside();
    let out = benilla_ui::script::world_loan::hold(|| step(world));
    tail(world, &out);
    // The step's raises with the `World` lent again, each last on its path or followed by its rest as a step (`0x5d8ad3`, `0x706feb`, `0x5216f0`, `0x80b556`, `0x806200`).
    crate::ui_host::script::live::fire_handler_events(world);
    world.resource_mut::<UiEvents>().put_back(earlier);
    out
}

/// One press of an exclusive holder at its own step: its raises and edges fire with the `World` lent before the holder's next press, which reads what it armed (`0x80b556`, `0x80b583`); earlier queues stay set aside.
pub(crate) fn press_step<I, O, M, S>(world: &mut World, system: S, input: I::Inner<'_>) -> Option<O>
where
    I: bevy::ecs::system::SystemInput + 'static,
    O: 'static,
    S: IntoSystem<I, O, M> + 'static,
{
    use crate::ui_host::script::live::UiEvents;
    let earlier = world.get_resource_or_init::<UiEvents>().set_aside();
    let out = benilla_ui::script::world_loan::hold(|| {
        step_ran(world.run_system_cached_with(system, input))
    });
    crate::ui_host::script::live::fire_handler_events(world);
    world.resource_mut::<UiEvents>().put_back(earlier);
    out
}

/// A scheduled step that raises: `system` runs holding the `World`, and what it queued on the handler queue fires with the `World` lent as it returns, before any other system runs, as the event raise runs its listeners inside the raising code (`0x81b530`). A step whose parameters are absent (no window after a quit) is skipped silently, as the scheduler skips it.
pub(crate) fn raising_step<M, S>(world: &mut World, system: S)
where
    S: IntoSystem<(), (), M> + 'static,
{
    raising_step_out(world, system);
}

/// [`raising_step`], with the step's output once its raises fired; `None` where it was skipped.
pub(crate) fn raising_step_out<O, M, S>(world: &mut World, system: S) -> Option<O>
where
    O: 'static,
    S: IntoSystem<(), O, M> + 'static,
{
    let out = match world.run_system_cached(system) {
        Err(bevy::ecs::system::RegisteredSystemError::Skipped(_)) => return None,
        ran => step_ran(ran),
    };
    crate::ui_host::script::live::fire_handler_events(world);
    out
}

/// [`raising_step_out`] with an input the step takes.
pub(crate) fn raising_step_out_with<I, O, M, S>(
    world: &mut World,
    system: S,
    input: I::Inner<'_>,
) -> Option<O>
where
    I: bevy::ecs::system::SystemInput + 'static,
    O: 'static,
    S: IntoSystem<I, O, M> + 'static,
{
    let out = match world.run_system_cached_with(system, input) {
        Err(bevy::ecs::system::RegisteredSystemError::Skipped(_)) => return None,
        ran => step_ran(ran),
    };
    crate::ui_host::script::live::fire_handler_events(world);
    out
}

/// A verb or host step the client's VM ran with nothing lent, which 12340 runs inside its call on
/// its one Lua state (loaded at `0x81acc9`): lost, a hard failure in a debug build.
pub(crate) fn lost_verb(what: &str) {
    step_ran::<(), _>(Err(format!("a verb ran with no World lent: {what}")));
}

/// A press that did not run drops its whole press silently: a hard failure in a debug build.
pub(crate) fn step_ran<O, E: std::fmt::Display>(ran: Result<O, E>) -> Option<O> {
    match ran {
        Ok(out) => Some(out),
        Err(e) if cfg!(debug_assertions) => panic!("a press or handler step did not run: {e}"),
        Err(e) => {
            warn!("a press or handler step did not run: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A press step whose system cannot run loses its whole press (its send, its GCD arm): a debug build fails on it.
    #[test]
    #[should_panic(expected = "a press or handler step did not run")]
    fn a_press_step_that_cannot_run_fails_loudly() {
        #[derive(Resource)]
        struct Absent;
        let mut world = World::new();
        press_step(&mut world, |_: In<()>, _: Res<Absent>| {}, ());
    }

    /// A scheduled step whose `Single` matches nothing (the window gone after a quit) is skipped silently, as the scheduler skips it.
    #[test]
    fn a_raising_step_with_no_window_is_skipped_silently() {
        #[derive(Component)]
        struct Window;
        #[derive(Resource, Default)]
        struct Ran(bool);
        let mut world = World::new();
        world.init_resource::<Ran>();
        raising_step(&mut world, |_: Single<&Window>, mut ran: ResMut<Ran>| {
            ran.0 = true
        });
        assert!(!world.resource::<Ran>().0);
        world.spawn(Window);
        raising_step(&mut world, |_: Single<&Window>, mut ran: ResMut<Ran>| {
            ran.0 = true
        });
        assert!(world.resource::<Ran>().0);
    }
}
