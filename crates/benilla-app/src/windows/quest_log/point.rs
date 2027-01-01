//! The selected quest's template point on the minimap (`0x5dffa0` -> `0x5deb60` -> `0x7f4930`), its
//! slot held by [`PoiMarker`]: written by the selection, by the template answer for a pending one,
//! and cleared by the quest-slot watch (`0x5dec10`).

use bevy::prelude::*;

use super::{QuestLog, QuestLogMarks};
use crate::game_world::poi_marker::PoiMarker;
use benilla_session::net::NetCommands;

/// The selection setter's point half: the shown point cleared (`0x5dffbf`), then `quest`'s shown.
pub(super) fn select(world: &mut World, clear: bool, quest: u32) {
    if clear {
        take_down(world);
    }
    if quest != 0 {
        show(world, quest);
    }
}

/// The display a pending template's answer runs again, over whatever is selected now (`0x5deb66`).
pub(super) fn show_selected(world: &mut World) {
    let quest = selected(world);
    if quest != 0 {
        show(world, quest);
    }
}

/// The removal (`0x5dec10`): only the selected quest's point goes (`0x5dec1a`), the selection stays.
pub(super) fn drop_quest(world: &mut World, quest: u32) {
    if quest != 0 && selected(world) == quest {
        take_down(world);
    }
}

/// `0x5deb60`: the template's point and title into the slot, or a wait on the template.
fn show(world: &mut World, quest: u32) {
    let (Some(log), Some(net)) = (
        world.get_resource::<QuestLog>(),
        world.get_resource::<NetCommands>(),
    ) else {
        return;
    };
    let Some(t) = log.template(quest, net) else {
        if let Some(mut marks) = world.get_resource_mut::<QuestLogMarks>() {
            marks.points.insert(quest);
        }
        return;
    };
    let (pos, option, title) = ([t.point_x, t.point_y], t.point_opt, t.title.clone());
    let map = world
        .get_resource::<benilla_world::world_map::CurrentMap>()
        .map_or(0, |m| m.0);
    if let Some(mut slots) = world.get_resource_mut::<PoiMarker>() {
        slots.set_quest(pos, option, &title, map);
    }
}

fn take_down(world: &mut World) {
    if let Some(mut slots) = world.get_resource_mut::<PoiMarker>() {
        slots.clear_quest();
    }
}

/// The selection word, 0 with no VM.
fn selected(world: &mut World) -> u32 {
    crate::ui_host::script::live::with_live_world(world, |script| script.quest_log_point_quest())
        .unwrap_or(0)
}
