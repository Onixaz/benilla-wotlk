//! The events a packet handler fires and the `World` lent to what hears them. 12340's handler fires
//! its events once its changes apply (`0x520fe0`): [`UiEvents`] is the queue a handler fires into,
//! emptied into the VM once that handler's commands apply. Every system that calls into Lua is
//! exclusive and lends the `World` ([`with_live_world`], [`lend_world`]).

use benilla_ui::script::{ScriptValue, UiScript};
use bevy::prelude::*;

/// A handler's write to state the VM owns, run in turn with the events around it.
type VmWrite = Box<dyn FnOnce(&mut UiScript) + Send + Sync>;

/// A step that needs the whole `World`, run in turn with the events around it.
type WorldStep = Box<dyn FnOnce(&mut World) + Send + Sync>;

/// One queued call into the VM.
enum UiEvent {
    Fire(&'static str, Vec<ScriptValue>),
    /// An event fired once for each token naming the unit, the token first (`0x60bb70`), the tokens read as it fires.
    Unit(u64, &'static str, Vec<ScriptValue>),
    /// A unit field's script watch (`0x60c240`, `0x60c280`): [`UiEvent::Unit`] for a unit the
    /// script events registered (`0x614190`), nothing for any other.
    Watch(u64, &'static str),
    /// The cursor clear a handler runs beside its event (`0x520fab`).
    ClearCursor,
    /// A write to what the VM owns, such as the battlefield list a list packet fills (`0x54e390`).
    Write(VmWrite),
    /// A step over the `World`, such as the unit pushes an event's tokens read.
    World(WorldStep),
    /// A step queued by its own type ([`QueuedStep`]).
    Step(Box<dyn QueuedStep>),
}

/// A step a module queues by its own type, such as a cast edge or a chat line, run over the `World`
/// in turn with the events around it; a test reads it back by that type.
pub(crate) trait QueuedStep: std::any::Any + Send + Sync {
    /// The step, in its turn; what it queues fires next.
    fn run(self: Box<Self>, world: &mut World);

    /// What a test's list of the queue calls it.
    #[cfg(test)]
    fn name(&self) -> &'static str;
}

/// The events this frame's handlers fired, in order; the drain empties it after each handler.
#[derive(Resource, Default)]
pub(crate) struct UiEvents(Vec<UiEvent>);

impl UiEvents {
    /// What waits now, taken: an applier's own raises then queue and fire apart from it.
    pub(crate) fn set_aside(&mut self) -> Self {
        Self(std::mem::take(&mut self.0))
    }

    /// Put what [`Self::set_aside`] took back ahead of anything queued since.
    pub(crate) fn put_back(&mut self, earlier: Self) {
        let later = std::mem::replace(&mut self.0, earlier.0);
        self.0.extend(later);
    }

    /// Nothing waits.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Fire `event` once the calling handler's changes have applied, before the next handler runs.
    pub(crate) fn fire(&mut self, event: &'static str, args: Vec<ScriptValue>) {
        self.0.push(UiEvent::Fire(event, args));
    }

    /// The unit-signal send (`0x60bf10`): `event` once to each token naming `guid` as it fires, the
    /// token ahead of `args` (`0x60bb70`), in turn with the events around it; a guid no token names
    /// fires nothing.
    pub(crate) fn unit_signal(&mut self, guid: u64, event: &'static str, args: Vec<ScriptValue>) {
        self.0.push(UiEvent::Unit(guid, event, args));
    }

    /// A unit field's script watch firing `event` ([`UiEvent::Watch`]).
    pub(crate) fn watch_signal(&mut self, guid: u64, event: &'static str) {
        self.0.push(UiEvent::Watch(guid, event));
    }

    /// Clear the cursor in turn with the events around it.
    pub(crate) fn clear_cursor(&mut self) {
        self.0.push(UiEvent::ClearCursor);
    }

    /// Write state the VM owns in turn with the events around it; `write` may fire its own.
    pub(crate) fn write(&mut self, write: impl FnOnce(&mut UiScript) + Send + Sync + 'static) {
        self.0.push(UiEvent::Write(Box::new(write)));
    }

    /// Run `step` over the `World` in turn with the events around it; what it queues fires next.
    pub(crate) fn world(&mut self, step: impl FnOnce(&mut World) + Send + Sync + 'static) {
        self.0.push(UiEvent::World(Box::new(step)));
    }

    /// Run `step`, queued by its own type, in turn with the events around it.
    pub(crate) fn step(&mut self, step: impl QueuedStep) {
        self.0.push(UiEvent::Step(Box::new(step)));
    }

    /// The steps queued by the type `T`, in order.
    #[cfg(test)]
    pub(crate) fn steps<T: QueuedStep>(&self) -> impl Iterator<Item = &T> {
        self.0.iter().filter_map(|e| match e {
            UiEvent::Step(step) => (step.as_ref() as &dyn std::any::Any).downcast_ref(),
            _ => None,
        })
    }

    /// Every step queued by the type `T` that `wanted` picks, taken in order; the rest stays.
    #[cfg(test)]
    pub(crate) fn take_steps<T: QueuedStep>(&mut self, wanted: impl Fn(&T) -> bool) -> Vec<T> {
        let mut out = Vec::new();
        let mut kept = Vec::new();
        for e in std::mem::take(&mut self.0) {
            match e {
                UiEvent::Step(step)
                    if (step.as_ref() as &dyn std::any::Any)
                        .downcast_ref()
                        .is_some_and(&wanted) =>
                {
                    let step: Box<dyn std::any::Any> = step;
                    out.extend(step.downcast().ok().map(|s| *s));
                }
                other => kept.push(other),
            }
        }
        self.0 = kept;
        out
    }

    /// Run the queued `World` steps in order, each replaced in place by what it queued; the rest
    /// stays queued.
    #[cfg(test)]
    pub(crate) fn run_steps(world: &mut World) {
        let queued = world.resource_mut::<UiEvents>().set_aside();
        let mut kept = Vec::new();
        for event in queued.0 {
            match event {
                UiEvent::World(step) => {
                    step(world);
                    kept.extend(world.resource_mut::<UiEvents>().set_aside().0);
                }
                other => kept.push(other),
            }
        }
        world.resource_mut::<UiEvents>().put_back(UiEvents(kept));
    }

    /// The queue entry by entry, for a test that reads the state between two.
    #[cfg(test)]
    pub(crate) fn one_by_one(self) -> impl Iterator<Item = Self> {
        self.0.into_iter().map(|e| Self(vec![e]))
    }

    /// The queued events as `NAME arg ...`, any other entry as `<world>`, in order.
    #[cfg(test)]
    pub(crate) fn lines(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|e| {
                let (head, args) = match e {
                    UiEvent::Fire(name, args) => (name.to_string(), args),
                    UiEvent::Unit(guid, name, args) => (format!("{name}@{guid:#x}"), args),
                    UiEvent::Watch(guid, name) => return format!("{name}@{guid:#x}"),
                    _ => return "<world>".to_string(),
                };
                std::iter::once(head)
                    .chain(args.iter().map(|a| match a {
                        ScriptValue::Int(i) => i.to_string(),
                        ScriptValue::Str(s) => s.clone(),
                        other => format!("{other:?}"),
                    }))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    /// Every queued `event`, taken in order with the unit a per-token one names; the rest stays.
    #[cfg(test)]
    pub(crate) fn take_fired(&mut self, event: &str) -> Vec<(Option<u64>, Vec<ScriptValue>)> {
        let mut out = Vec::new();
        self.0.retain_mut(|e| match e {
            UiEvent::Fire(name, args) if *name == event => {
                out.push((None, std::mem::take(args)));
                false
            }
            UiEvent::Unit(guid, name, args) if *name == event => {
                out.push((Some(*guid), std::mem::take(args)));
                false
            }
            UiEvent::Watch(guid, name) if *name == event => {
                out.push((Some(*guid), Vec::new()));
                false
            }
            _ => true,
        });
        out
    }

    /// Every queued VM write applied to `script` in order, taken; the rest stays.
    #[cfg(test)]
    pub(crate) fn apply_writes(&mut self, script: &mut UiScript) {
        for event in std::mem::take(&mut self.0) {
            match event {
                UiEvent::Write(write) => write(script),
                other => self.0.push(other),
            }
        }
    }

    /// The fired event names, in order.
    #[cfg(test)]
    pub(crate) fn names(&self) -> Vec<&'static str> {
        self.0.iter().map(name_of).collect()
    }

    /// [`Self::walk_for_test`] up to the first `event`: every step ahead of it runs, and it and the
    /// rest stay queued, so a test reads the state its listener would. False when none comes.
    #[cfg(test)]
    pub(crate) fn walk_to_for_test(world: &mut World, event: &str) -> bool {
        let mut events = std::collections::VecDeque::from(std::mem::take(
            &mut world.resource_mut::<UiEvents>().0,
        ));
        while let Some(e) = events.pop_front() {
            match e {
                UiEvent::Fire(name, _) if name == event => {
                    events.push_front(e);
                    world.resource_mut::<UiEvents>().0 = events.into();
                    return true;
                }
                UiEvent::World(step) => {
                    step(world);
                    let queued = std::mem::take(&mut world.resource_mut::<UiEvents>().0);
                    for e in queued.into_iter().rev() {
                        events.push_front(e);
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// Run the queued `World` steps in order, each one's queue put where it stood, until `stop`
    /// holds after a step; the rest stays queued. False when the queue empties first.
    #[cfg(test)]
    pub(crate) fn walk_until_for_test(
        world: &mut World,
        mut stop: impl FnMut(&mut World) -> bool,
    ) -> bool {
        let mut events = std::collections::VecDeque::from(std::mem::take(
            &mut world.resource_mut::<UiEvents>().0,
        ));
        while let Some(e) = events.pop_front() {
            if let UiEvent::World(step) = e {
                step(world);
                let queued = std::mem::take(&mut world.resource_mut::<UiEvents>().0);
                for e in queued.into_iter().rev() {
                    events.push_front(e);
                }
                if stop(world) {
                    world.resource_mut::<UiEvents>().0 = events.into();
                    return true;
                }
            }
        }
        false
    }

    /// Take the queue's names in order, each step over the `World` run where it stands and what it
    /// queued named after it, nothing fired: a handler's tail seen without a VM.
    #[cfg(test)]
    pub(crate) fn walk_for_test(world: &mut World) -> Vec<&'static str> {
        let mut out = Vec::new();
        let mut events = std::collections::VecDeque::from(std::mem::take(
            &mut world.resource_mut::<UiEvents>().0,
        ));
        while let Some(event) = events.pop_front() {
            out.push(name_of(&event));
            if let UiEvent::World(step) = event {
                step(world);
                let queued = std::mem::take(&mut world.resource_mut::<UiEvents>().0);
                for e in queued.into_iter().rev() {
                    events.push_front(e);
                }
            }
        }
        out
    }
}

/// A queued event's name, for tests.
#[cfg(test)]
fn name_of(event: &UiEvent) -> &'static str {
    match event {
        UiEvent::Fire(name, _) | UiEvent::Unit(_, name, _) | UiEvent::Watch(_, name) => name,
        UiEvent::ClearCursor => "<clear cursor>",
        UiEvent::Write(_) => "<write>",
        UiEvent::World(_) => "<world>",
        UiEvent::Step(step) => step.name(),
    }
}

/// Run `f` on the VM with the `World` lent to every verb it reaches; `None` with no VM.
pub(crate) fn with_live_world<R>(
    world: &mut World,
    f: impl FnOnce(&mut UiScript) -> R,
) -> Option<R> {
    super::safe_world::lend(world, f)
}

/// Run `f` on `script`, a VM held outside the world, with the `World` lent.
pub(crate) fn lend_world<R>(
    world: &mut World,
    script: &mut UiScript,
    f: impl FnOnce(&mut UiScript) -> R,
) -> R {
    super::safe_world::lend_to(world, script, f)
}

/// `step` in turn after the events queued so far, or now with no event queue.
pub(crate) fn in_turn(world: &mut World, step: impl FnOnce(&mut World) + Send + Sync + 'static) {
    match world.get_resource_mut::<UiEvents>() {
        Some(mut ui) => ui.world(step),
        None => step(world),
    }
}

/// Fires what the handler that just ran queued, in its order, with the `World` lent; it runs after
/// each handler, not after each packet. With no VM they are dropped, as the reference has no
/// listener before its UI loads.
pub(crate) fn fire_handler_events(world: &mut World) {
    let Some(mut queued) = world.get_resource_mut::<UiEvents>() else {
        return;
    };
    if queued.0.is_empty() {
        return;
    }
    let mut events = std::collections::VecDeque::from(std::mem::take(&mut queued.0));
    let mut batch = Vec::new();
    while let Some(event) = events.pop_front() {
        match event {
            step @ (UiEvent::World(_) | UiEvent::Step(_)) => {
                fire_batch(world, &mut batch);
                match step {
                    UiEvent::World(step) => step(world),
                    UiEvent::Step(step) => step.run(world),
                    _ => unreachable!(),
                }
                // What the step queued fires in its turn, ahead of the rest.
                if let Some(mut queued) = world.get_resource_mut::<UiEvents>() {
                    for e in std::mem::take(&mut queued.0).into_iter().rev() {
                        events.push_front(e);
                    }
                }
            }
            other => batch.push(other),
        }
    }
    fire_batch(world, &mut batch);
}

/// Fire `batch` into the VM, in order, with the `World` lent.
fn fire_batch(world: &mut World, batch: &mut Vec<UiEvent>) {
    if batch.is_empty() {
        return;
    }
    let events = std::mem::take(batch);
    with_live_world(world, |script| {
        for event in events {
            match event {
                UiEvent::Fire(event, args) => script.fire_event(event, args),
                UiEvent::Unit(guid, event, args) => script.fire_unit_event(guid, event, args),
                UiEvent::Watch(guid, event) => script.fire_watch_event(guid, event),
                UiEvent::ClearCursor => script.clear_cursor_payload(),
                UiEvent::Write(write) => write(script),
                // Split out by the caller.
                UiEvent::World(_) | UiEvent::Step(_) => {}
            }
        }
    });
}

/// The unique signals queued this frame: each `(guid, event)` once, however often it is queued (`0x6143f0`), fired in queue order once per frame after the packets (`0x52b247` -> `0x614760`), a unit's to every token naming it then (`0x60bf10`). Main-thread state the handlers fill and a verb's call queues into ([`Lent`]).
#[derive(Default)]
pub(crate) struct UniqueSignals {
    queue: Vec<(u64, &'static str)>,
    /// The queued pairs, for the once-only test.
    waiting: std::collections::HashSet<(u64, &'static str)>,
}

impl UniqueSignals {
    /// Queue `event` for the frame's flush unless it already waits (`0x615020`, the null guid).
    pub(crate) fn unique_signal(&mut self, event: &'static str) {
        self.unique_unit_signal(0, event);
    }

    /// Queue `event` for `unit` unless the pair already waits (`0x6143f0`); the flush fires it for
    /// each token naming the unit.
    pub(crate) fn unique_unit_signal(&mut self, unit: u64, event: &'static str) {
        if self.waiting.insert((unit, event)) {
            self.queue.push((unit, event));
        }
    }

    /// The game UI's shutdown empties the queue (`0x52902f`), so nothing waits for the next login.
    pub(crate) fn clear(&mut self) {
        self.queue.clear();
        self.waiting.clear();
    }

    /// The queued event names, in order.
    #[cfg(test)]
    pub(crate) fn names(&self) -> Vec<&'static str> {
        self.queue.iter().map(|&(_, event)| event).collect()
    }

    /// The queued `(guid, event)` pairs, in order.
    #[cfg(test)]
    pub(crate) fn queued(&self) -> Vec<(u64, &'static str)> {
        self.queue.clone()
    }
}

/// The game UI's idle tail (`0x52af40`): the watch timers run (`0x52b229`), then the frame's unique signals fire in queue order (`0x52b247` -> `0x614760`), a unit's with each token naming it as the argument, after the feeds that queue them; with no VM they are dropped.
pub(crate) fn flush_unique_signals(world: &mut World) {
    if world.get_non_send_resource::<UiScript>().is_none() {
        if let Some(mut signals) = world.get_non_send_resource_mut::<UniqueSignals>() {
            signals.clear();
        }
        return;
    }
    super::safe_world::lend(world, |script| script.update_quest_watch_timers());
    // The count taken at entry, its entries still queued while they fire, so a re-queue matches one in flight (`0x6143f0`); the count is zeroed after the loop, dropping what the handlers queued (`0x6147a3`).
    let Some(events) = world
        .get_non_send_resource::<UniqueSignals>()
        .map(|s| s.queue.clone())
    else {
        return;
    };
    super::safe_world::lend(world, |script| {
        for (unit, event) in events {
            if unit == 0 {
                script.fire_event(event, Vec::new());
            } else {
                // The tokens naming the unit as it fires (`0x614784` -> `0x60bf10`).
                script.fire_unit_event(unit, event, Vec::new());
            }
        }
    });
    world.non_send_resource_mut::<UniqueSignals>().clear();
}

/// Queue `event` for `unit` with the frame's unique signals (`0x6143f0`), from a step that runs
/// in a handler's turn; with no queue, as a bare app has, nothing.
pub(crate) fn queue_unit_signal(world: &mut World, unit: u64, event: &'static str) {
    if let Some(mut signals) = world.get_non_send_resource_mut::<UniqueSignals>() {
        signals.unique_unit_signal(unit, event);
    }
}
