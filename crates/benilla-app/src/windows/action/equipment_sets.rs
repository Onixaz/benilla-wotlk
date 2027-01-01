//! The equipment manager's wire: the server's list and replies into the VM, which owns the sets as
//! 12340's equipment manager does, and its saves, deletes and swaps, each sent inside its verb's
//! call. The action bar's set slots read the VM's list back through
//! [`PlayerActions::equipment_sets`].

use benilla_protocol::messages::{EquipmentSet, EquipmentSetUseSlot};
use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::{EquipmentSetRequest, EquipmentSetView, UiScript};
use bevy::prelude::*;

use super::PlayerActions;
use crate::net::NetHandlerApp;
use benilla_session::net::{ClientCommand, NetCommands};

pub(super) fn register(app: &mut App) {
    app.net_handler(SessionEventKind::EquipmentSetList, on_equipment_set_list)
        .net_handler(SessionEventKind::EquipmentSetSaved, on_equipment_set_saved)
        .net_handler(
            SessionEventKind::EquipmentSetUseResult,
            on_equipment_set_use_result,
        )
        .net_handler(SessionEventKind::LoggedOut, on_game_end)
        .net_handler(SessionEventKind::Disconnected, on_game_end);
}

/// Leaving the world frees the sets and clears the loaded flag (`0x52923a` -> `0x5ae1b0`), so the next character's list is never skipped against them (`0x5af490`).
fn on_game_end(In(ev): In<SessionEvent>, mut actions: ResMut<PlayerActions>) {
    if matches!(
        ev,
        SessionEvent::LoggedOut | SessionEvent::Disconnected { .. }
    ) {
        actions.equipment_sets.clear();
        actions.equipment_sets_listed = false;
    }
}

fn view(set: &EquipmentSet) -> EquipmentSetView {
    EquipmentSetView {
        guid: set.guid,
        id: set.id,
        name: set.name.clone(),
        icon: set.icon.clone(),
        items: set.items,
    }
}

fn wire(set: EquipmentSetView) -> EquipmentSet {
    EquipmentSet {
        guid: set.guid,
        id: set.id,
        name: set.name,
        icon: set.icon,
        items: set.items,
    }
}

/// The VM's list as the bar holds it.
fn held_sets(script: &UiScript) -> Vec<EquipmentSet> {
    script.equipment_sets().into_iter().map(wire).collect()
}

/// The bar's copy follows the VM's list.
fn sync_bar_to(sets: Vec<EquipmentSet>, actions: &mut PlayerActions) {
    if sets != actions.equipment_sets {
        actions.equipment_sets = sets;
        actions.dirty = true;
    }
}

/// [`sync_bar_to`] over the `World`.
fn sync_bar(world: &mut World, sets: Vec<EquipmentSet>) {
    if let Some(mut actions) = world.get_resource_mut::<PlayerActions>() {
        sync_bar_to(sets, &mut actions);
    }
}

/// `SMSG_EQUIPMENT_SET_LIST` (`0x5af490`); with no VM the bar takes the list as sent.
fn on_equipment_set_list(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::EquipmentSetList(sets) = ev else {
        return;
    };
    debug!("net: {} equipment set(s)", sets.len());
    if let Some(mut actions) = world.get_resource_mut::<PlayerActions>() {
        actions.equipment_sets_listed = true;
    }
    let views: Vec<EquipmentSetView> = sets.iter().map(view).collect();
    let held = crate::ui_host::script::live::with_live_world(world, move |script| {
        script.set_equipment_set_list(views);
        held_sets(script)
    });
    sync_bar(world, held.unwrap_or(sets));
}

/// `SMSG_EQUIPMENT_SET_SAVED` (`0x5af6c0`): the server's guid for a new set, 0 for a refused one.
fn on_equipment_set_saved(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::EquipmentSetSaved { id, guid } = ev else {
        return;
    };
    debug!("net: equipment set {id} saved as {guid:#x}");
    let held = crate::ui_host::script::live::with_live_world(world, |script| {
        script.equipment_set_saved(id, guid);
        held_sets(script)
    });
    if let Some(sets) = held {
        sync_bar(world, sets);
    }
}

/// `SMSG_EQUIPMENT_SET_USE_RESULT` (`0x5af710`): its events fire with the `World` lent, each at its step, then the bar's usable update.
fn on_equipment_set_use_result(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::EquipmentSetUseResult { result } = ev else {
        return;
    };
    debug!("net: equipment set swap result {result}");
    crate::ui_host::script::live::with_live_world(world, |script| {
        script.equipment_set_use_result(result)
    });
}

/// A new VM starts from the list the manager holds: the sets outlive a UI reload, cleared only as the game ends (`0x52923a` -> `0x5ae1b0`); the manager's other state still dies with the VM (#1735).
pub(crate) fn seed_equipment_sets_for_vm(world: &World, script: &mut UiScript) {
    let Some(actions) = world.get_resource::<PlayerActions>() else {
        return;
    };
    if actions.equipment_sets_listed {
        script.set_equipment_set_list(actions.equipment_sets.iter().map(view).collect());
    }
}

/// An equipment manager send inside its verb's call: the save (`0x5adfe1`), the delete (`0x5ae31e`) or the swap (`0x5addd0`); the bar's copy then follows `held`, the manager's list as the verb left it.
pub(crate) fn run_request(
    world: &mut World,
    request: EquipmentSetRequest,
    held: Vec<EquipmentSetView>,
) {
    let command = match request {
        EquipmentSetRequest::Save(set) => {
            debug!("ui_action: save equipment set {} ({})", set.id, set.name);
            ClientCommand::EquipmentSetSave(wire(set))
        }
        EquipmentSetRequest::Delete(guid) => ClientCommand::EquipmentSetDelete { guid },
        EquipmentSetRequest::Use(slots) => ClientCommand::EquipmentSetUse {
            slots: slots.map(|(item, bag, slot)| EquipmentSetUseSlot { item, bag, slot }),
        },
    };
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(command);
    }
    sync_bar(world, held.into_iter().map(wire).collect());
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// The game's end frees the sets and the loaded flag (`0x52923a` -> `0x5ae1b0`); any other packet leaves them.
    #[test]
    fn the_games_end_frees_the_sets() {
        let mut world = World::new();
        let held = PlayerActions {
            equipment_sets: vec![EquipmentSet {
                guid: 0x500,
                id: 0,
                name: "Tank".into(),
                icon: String::new(),
                items: [0; 19],
            }],
            equipment_sets_listed: true,
            ..Default::default()
        };
        world.insert_resource(held);
        let end = |world: &mut World, ev: SessionEvent| {
            world.run_system_once_with(on_game_end, ev).unwrap();
            let actions = world.resource::<PlayerActions>();
            (actions.equipment_sets.len(), actions.equipment_sets_listed)
        };
        let kept = end(
            &mut world,
            SessionEvent::EquipmentSetUseResult { result: 0 },
        );
        assert_eq!(kept, (1, true));
        assert_eq!(end(&mut world, SessionEvent::LoggedOut), (0, false));
    }
}
