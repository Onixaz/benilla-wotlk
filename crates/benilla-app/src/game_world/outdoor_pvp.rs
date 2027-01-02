//! The outdoor PvP capture points in view (GameObject type 29), 12340's list at `0xac8ae0`: an
//! object joins it once its template is in (`0x710940`) and leaves when disabled (`0x70ca30`),
//! which clears its world state; a player not flagged for PvP standing in one is told to flag
//! (`0x5284d0`).

use std::time::Duration;

use bevy::prelude::*;

use crate::frames::lifecycle::LeavingWorldArmed;
use crate::game_world::go_templates::GameObjectTemplates;
use crate::game_world::world_state::WorldStates;
use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{GuidIndex, NetEntity, ObjectStore, SelfPlayer};

/// The warning's spacing, 300000 ms (`0x5285e0`).
const WARNING_SPACING: Duration = Duration::from_millis(300_000);

/// The listed points, and when the warning may next print.
#[derive(Resource, Default)]
pub(crate) struct CapturePoints {
    points: Vec<CapturePoint>,
    /// `None` is at once: the UI's world entry stamps it with the current time (`0x528276`).
    next_warning: Option<Duration>,
}

/// One entry (`0x527a30`).
#[derive(Debug)]
struct CapturePoint {
    guid: u64,
    /// The template's `data[0]`, squared.
    radius_sq: u32,
    /// The template's `data[2]`, the world state the point drives; 0 is none.
    world_state: u32,
}

pub(crate) fn register(app: &mut App) {
    app.init_resource::<CapturePoints>().add_systems(
        crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Ui),
        // Each call of the UI idle (`0x52b23d`), after its dynamic macros (`0x52b22e`) and ahead
        // of its unique signals (`0x52b247`).
        warn_unflagged
            .in_set(crate::game_loop::UiIdleStep::Rest)
            .after(crate::frames::macros::update_dynamic)
            .before(crate::ui_host::script::live::flush_unique_signals)
            .run_if(warning_due),
    );
}

/// Lists a live GameObject whose template is a capture point's: at its create or re-enable with
/// the template cached (`0x710940`).
pub(crate) fn object_enabled(world: &mut World, guid: u64) {
    let Some(&entity) = world
        .get_resource::<GuidIndex>()
        .and_then(|index| index.0.get(&guid))
    else {
        return;
    };
    if world
        .get::<NetEntity>(entity)
        .is_none_or(|n| n.kind != benilla_protocol::EntityKind::GameObject)
    {
        return;
    }
    let Some(template) = world
        .get_resource::<GameObjectTemplates>()
        .and_then(|t| t.get(guid))
        .and_then(|t| t.capture_point)
    else {
        return;
    };
    let Some(mut list) = world.get_resource_mut::<CapturePoints>() else {
        return;
    };
    list.points.retain(|p| p.guid != guid);
    list.points.push(CapturePoint {
        guid,
        radius_sq: template.radius.wrapping_mul(template.radius),
        world_state: template.world_state,
    });
}

/// A template's answer lists each live spawn that was waiting on it (`0x712400` -> `0x710940`).
pub(crate) fn template_landed(world: &mut World, entry: u32) {
    let (Some(index), Some(templates)) = (
        world.get_resource::<GuidIndex>(),
        world.get_resource::<GameObjectTemplates>(),
    ) else {
        return;
    };
    let spawns: Vec<u64> = index
        .0
        .keys()
        .copied()
        .filter(|&g| templates.entry(g) == Some(entry))
        .collect();
    for guid in spawns {
        object_enabled(world, guid);
    }
}

/// A disabled object leaves the list; its world state, if nonzero and named by no other listed
/// point, is set to 0, with the map refresh and `UPDATE_WORLD_STATES` (`0x5285f0`).
pub(crate) fn object_disabled(world: &mut World, guid: u64) {
    let Some(mut list) = world.get_resource_mut::<CapturePoints>() else {
        return;
    };
    let Some(at) = list.points.iter().position(|p| p.guid == guid) else {
        return;
    };
    let state = list.points.remove(at).world_state;
    if list.points.iter().any(|p| p.world_state == state)
        || world
            .get_resource::<WorldStates>()
            .is_none_or(|s| s.get(state) == 0)
    {
        return;
    }
    crate::net::clear_world_state(world, state);
}

/// The UI's world leave empties the list and writes no state (`0x528d87` -> `0x527b00`); the next
/// entry may warn at once.
pub(crate) fn leave_world(world: &mut World) {
    if let Some(mut list) = world.get_resource_mut::<CapturePoints>() {
        *list = CapturePoints::default();
    }
}

/// The warning's tests in their order (`0x5284d0`), once the UI is in the world: its time, the PvP flag, a taxi, then a listed
/// point whose radius holds the player, height included.
fn warning_due(
    list: Res<CapturePoints>,
    entered: Res<LeavingWorldArmed>,
    time: Res<Time<Real>>,
    me: Query<(&ObjectStore, &Transform), With<SelfPlayer>>,
    index: Res<GuidIndex>,
    objects: Query<&Transform>,
) -> bool {
    // Outside the UI's world the line would have no frame to print in.
    if !entered.is_armed()
        || list.points.is_empty()
        || list.next_warning.is_some_and(|at| time.elapsed() < at)
    {
        return false;
    }
    let Ok((store, at)) = me.single() else {
        return false;
    };
    // `UNIT_FIELD_BYTES_2` byte 1, bit `0x1` (`0x528516`).
    if store.0.unit_byte2_flags() & 0x1 != 0
        || store.0.unit_flags() & crate::player::UNIT_FLAG_TAXI_FLIGHT != 0
    {
        return false;
    }
    // Every point prints the same line, so which one matched does not show.
    list.points.iter().any(|p| {
        index
            .0
            .get(&p.guid)
            .and_then(|&e| objects.get(e).ok())
            .is_some_and(|o| {
                f64::from(o.translation.distance_squared(at.translation)) < f64::from(p.radius_sq)
            })
    })
}

/// Adds `PVP_REQUIRED_FOR_CAPTURE` as a system line (`0x5285c7`-`0x5285d5`).
fn warn_unflagged(world: &mut World) {
    let now = world.resource::<Time<Real>>().elapsed();
    world.resource_mut::<CapturePoints>().next_warning = Some(now + WARNING_SPACING);
    world
        .resource_mut::<UiEvents>()
        .system_line("PVP_REQUIRED_FOR_CAPTURE", Vec::new());
    crate::ui_host::script::live::fire_handler_events(world);
}

#[cfg(test)]
mod tests;
