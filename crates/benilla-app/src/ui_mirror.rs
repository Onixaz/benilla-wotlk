//! The mirror timers: breath, fatigue and feign-death edges off the wire, kept in the client's table ([`MirrorRecords`], `0xbd0b80`) and fired as `MIRROR_TIMER_START`, `_PAUSE` and `_STOP` (`UIParent.lua:134`, `MirrorTimer.lua:72-75`) by the handler at its step, as the reference's mirror-timer handler (`0x519a50`) does. The stock bars integrate `value + scale * elapsed` every `OnUpdate`, so a packet every few seconds paints a smooth countdown, and a world entry reads the table back through `GetMirrorTimerInfo`, which reads [`MirrorLive`] at the call.
//!
//! The client computes nothing: the server runs the timers off its own liquid checks and ships a value and a signed rate, so there is no local underwater predicate to disagree with the drowning damage that follows.

use std::time::Instant;

use benilla_ui::script::{MirrorTimer, ScriptValue, MIRROR_TIMER_TOKENS};
use bevy::prelude::*;

use benilla_protocol::messages::{MirrorTimerKind, MirrorTimerStart};

use crate::ui_action::Spells;

/// One record as the client keeps it: the wire's value, max value, scale, paused byte and owning spell, and when it was stated (`0x519c40`-`0x519c82`).
#[derive(Debug, Clone, Copy)]
struct MirrorRecord {
    value: i32,
    max_value: i32,
    scale: i32,
    paused: i32,
    spell_id: u32,
    started: Instant,
}

/// The three records (`0xbd0b80`), C-side in 12340, so a `/reload` keeps them up to its world leave, which empties them (`0x528cba` -> `0x513ea0`); the game shutdown resets them whatever the leave did (`0x529363`-`0x5293e2`).
#[derive(Resource, Default)]
pub(crate) struct MirrorRecords([Option<MirrorRecord>; 3]);

impl MirrorRecords {
    /// Whether every record is empty.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }
}

/// The game shutdown's reset of the three records with no event (`0x529160`: `0x529363`-`0x5293e2`), after the UI shutdown (`0x529163`), so no timer outlives a logout or a disconnect whose leave was spent.
fn shutdown_game(mut records: ResMut<MirrorRecords>) {
    *records = MirrorRecords::default();
}

/// The timer's arg1 and `MirrorTimerColors` key, the client's word by wire type (`0x513e00`). Type
/// 0 is `EXHAUSTION` on the client and `FATIGUE` on the server; the Lua keys on the client's word.
fn script_name(kind: MirrorTimerKind) -> &'static str {
    MIRROR_TIMER_TOKENS[record(kind)]
}

/// The kind's record in the table, its wire type.
fn record(kind: MirrorTimerKind) -> usize {
    match kind {
        MirrorTimerKind::Fatigue => 0,
        MirrorTimerKind::Breath => 1,
        MirrorTimerKind::FeignDeath => 2,
    }
}

/// What the mirror-timer verbs read at the call: the records and the spell rows their labels name (`0x5199a0`).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct MirrorLive<'w> {
    records: Option<Res<'w, MirrorRecords>>,
    spells: Option<Res<'w, Spells>>,
}

impl MirrorLive<'_> {
    /// Record `index` with its elapsed time read now (`0x517af9`); `None` for an empty one.
    pub(crate) fn timer(&self, index: usize) -> Option<MirrorTimer> {
        let r = self.records.as_deref()?.0.get(index).copied().flatten()?;
        Some(MirrorTimer {
            value: r.value,
            max_value: r.max_value,
            scale: r.scale,
            paused: r.paused,
            spell_name: spell_name(self.spells.as_deref(), r.spell_id),
            elapsed_ms: r.started.elapsed().as_millis() as u32,
        })
    }
}

/// The owning spell's name when its row exists (`0x5199a0`); 0 is none.
fn spell_name(spells: Option<&Spells>, id: u32) -> Option<String> {
    (id != 0)
        .then(|| spells?.catalog.get(id).map(|d| d.name.clone()))
        .flatten()
}

/// Fire `event` into the VM with the `World` lent, at the handler's step.
fn fire(world: &mut World, event: &'static str, args: Vec<ScriptValue>) {
    crate::ui_script::live::with_live_world(world, |script| script.fire_event(event, args));
}

/// `SMSG_START_MIRROR_TIMER` (`0x519a50`): the event with the record's label (`0x519c06`), the tutorial for types 0 and 1 (`0x519c11`-`0x519c20`), then the record (`0x519c40`).
fn start(world: &mut World, start: MirrorTimerStart, kind: MirrorTimerKind) {
    let index = record(kind);
    let spell = spell_name(world.get_resource::<Spells>(), start.spell_id);
    debug!("net: mirror timer MIRROR_TIMER_START {start:?}");
    crate::ui_script::live::with_live_world(world, |script| {
        let label = script.mirror_timer_label(index, spell.as_deref());
        script.fire_event(
            "MIRROR_TIMER_START",
            vec![
                ScriptValue::Str(script_name(kind).into()),
                ScriptValue::Int(i64::from(start.remaining_ms)),
                ScriptValue::Int(i64::from(start.duration_ms)),
                ScriptValue::Int(i64::from(start.scale)),
                ScriptValue::Int(i64::from(start.paused)),
                ScriptValue::Str(label),
            ],
        );
    });
    let tutorial = match kind {
        MirrorTimerKind::Fatigue => Some(crate::tutorial::id::FATIGUE),
        MirrorTimerKind::Breath => Some(crate::tutorial::id::BREATH),
        MirrorTimerKind::FeignDeath => None,
    };
    if let Some(id) = tutorial {
        if let Some(mut t) = world.get_resource_mut::<Messages<crate::tutorial::TutorialEvent>>() {
            t.write(crate::tutorial::TutorialEvent::trigger(id));
        }
    }
    if let Some(mut records) = world.get_resource_mut::<MirrorRecords>() {
        records.0[index] = Some(MirrorRecord {
            value: start.remaining_ms as i32,
            max_value: start.duration_ms as i32,
            scale: start.scale,
            paused: i32::from(start.paused),
            spell_id: start.spell_id,
            started: Instant::now(),
        });
    }
}

/// Fire `MIRROR_TIMER_STOP` for record `index`, then empty it (`0x519abc`, `0x519ad9`; the world leave's `0x513ea0` per record).
fn stop(world: &mut World, index: usize) {
    fire(
        world,
        "MIRROR_TIMER_STOP",
        vec![ScriptValue::Str(MIRROR_TIMER_TOKENS[index].into())],
    );
    if let Some(mut records) = world.get_resource_mut::<MirrorRecords>() {
        records.0[index] = None;
    }
}

/// The game UI's world leave's first leg (`0x528cba` -> `0x513ea0`): each of the three records signals `MIRROR_TIMER_STOP` and empties, in record order, whether it ran or not. A worldport leaves once, from our player's destructor (`0x6e70a8` -> `0x6e50da`); only its disable cancels a second time ahead of the leave (`0x6e60a7`).
pub(crate) fn cancel_mirror_timers(world: &mut World) {
    for index in 0..MIRROR_TIMER_TOKENS.len() {
        stop(world, index);
    }
}

/// The mirror timers' packet handler, exclusive: each edge fires at its step with the `World` lent.
mod net {
    use benilla_protocol::messages::MirrorTimerKind;
    use benilla_protocol::{SessionEvent, SessionEventKind};
    use bevy::prelude::*;

    use benilla_ui::script::ScriptValue;

    use crate::net::NetHandlerApp;

    pub(super) fn register(app: &mut App) {
        use SessionEventKind as K;
        app.net_handler(K::MirrorTimerStart, on_edge)
            .net_handler(K::MirrorTimerPause, on_edge)
            .net_handler(K::MirrorTimerStop, on_edge);
    }

    /// Deviation: a type with no bar is dropped, because no bar appears either way: the reference fires it as `"UNKNOWN"` and keeps no record (`0x519a50`), and `MirrorTimer_Show` errors on its nil colour before `Show()`. The server's fourth timer stays off the wire.
    fn on_edge(In(ev): In<SessionEvent>, world: &mut World) {
        match ev {
            SessionEvent::MirrorTimerStart(start) => {
                if let Some(kind) = MirrorTimerKind::from_wire(start.kind) {
                    super::start(world, start, kind);
                }
            }
            // The stock handler raises on this: it matches `arg1` as the timer name, then tests `arg1 > 0` (`MirrorTimer.lua:97-99`), the reference's own bug; servers restate with a start instead. Its fire (`0x519b58`) writes no record.
            SessionEvent::MirrorTimerPause { kind, paused } => {
                if let Some(kind) = MirrorTimerKind::from_wire(kind) {
                    debug!("net: mirror timer MIRROR_TIMER_PAUSE {kind:?} {paused}");
                    super::fire(
                        world,
                        "MIRROR_TIMER_PAUSE",
                        vec![
                            ScriptValue::Str(super::script_name(kind).into()),
                            ScriptValue::Int(i64::from(paused)),
                        ],
                    );
                }
            }
            SessionEvent::MirrorTimerStop { kind } => {
                if let Some(kind) = MirrorTimerKind::from_wire(kind) {
                    debug!("net: mirror timer MIRROR_TIMER_STOP {kind:?}");
                    super::stop(world, super::record(kind));
                }
            }
            _ => {}
        }
    }
}

pub(crate) struct UiMirrorPlugin;

impl Plugin for UiMirrorPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.init_resource::<MirrorRecords>().add_systems(
            OnExit(crate::char_select::ClientState::InWorld),
            shutdown_game.after(crate::ui_script::end_ui_session),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wrong name leaves `MirrorTimerColors[timer]` nil and the bar's colour read errors.
    #[test]
    fn arg1_is_the_clients_name_not_the_servers() {
        assert_eq!(script_name(MirrorTimerKind::Fatigue), "EXHAUSTION");
        assert_eq!(script_name(MirrorTimerKind::Breath), "BREATH");
        assert_eq!(script_name(MirrorTimerKind::FeignDeath), "FEIGNDEATH");
    }
}
