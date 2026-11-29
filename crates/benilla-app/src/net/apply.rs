//! The per-frame wire→ECS bridge systems: [`apply_net_updates`] drains the inbound
//! [`SessionEvent`] channel through the handler table, [`tag_self_player`] marks our own
//! streamed entity, and [`enter_world_on_self_create`] runs what its create starts. Nothing is
//! applied here: every packet's handler lives with its subsystem.

use bevy::prelude::*;

use super::{
    ClientCommand, Guid, NetCommands, NetEvents, SelfGuid, SelfPlayer, WorldEnterCascadeMessage,
};

#[cfg(test)]
mod seam_tests;
#[cfg(test)]
mod world_enter_tests;

// ── The per-frame bridge systems ─────────────────────────────────────────────────────────────────

/// Runs this frame's events through the handler table ([`super::handlers`]) in wire order, each
/// handler's commands applied before the next, before anything else in
/// [`benilla_world::schedule::WorldStage::Net`] runs.
pub(crate) fn apply_net_updates(world: &mut World) {
    let rx = world.resource::<NetEvents>().0.clone();
    super::handlers::dispatch_until_entry(world, &rx);
}

/// Tags our own streamed entity with [`SelfPlayer`] by matching [`Guid`] against [`SelfGuid`].
/// A pass of its own, not at spawn, so either arrival order of our guid and our create block works;
/// a cross-map worldport re-streams the avatar and it is tagged again.
pub(crate) fn tag_self_player(
    mut commands: Commands,
    self_guid: Res<SelfGuid>,
    untagged: Query<(Entity, &Guid), Without<SelfPlayer>>,
) {
    let Some(me) = self_guid.0 else {
        return;
    };
    for (entity, guid) in &untagged {
        if guid.0 == me {
            // Identity only: `MovementState` belongs to the body we steer (`player::embody`).
            commands.entity(entity).insert(SelfPlayer);
        }
    }
}

/// Our own player's create, as the reference handles it: the played-time ask, the active-mover
/// setter (sending `CMSG_SET_ACTIVE_MOVER`), then the world-enter cascade. `SMSG_LOGIN_VERIFY_WORLD` and
/// `SMSG_NEW_WORLD` purge the streamed world (`session::worldport`), so a login, a reconnect and
/// every cross-map worldport create us afresh and tag us again; a same-map teleport creates
/// nothing. The server has seated the player by then, so nothing sent here is dropped.
///
/// The cascade runs here only with the in-game UI up. In 12340 the UI init always comes first;
/// benilla loads it after the login burst, so at a fresh login the UI init's own tail runs the
/// cascade with the player seated (`0x52a980` ends by calling the world entry `0x528010` when there
/// is an active player), from the deferred entry load (`ui_script::lifecycle`). Running it here
/// would fire its replies' events (`UPDATE_PENDING_MAIL`, the calendar's and the dungeon finder's)
/// into no UI.
pub(crate) fn enter_world_on_self_create(
    created: Query<&Guid, Added<SelfPlayer>>,
    net: Res<NetCommands>,
    mut cascades: MessageWriter<WorldEnterCascadeMessage>,
    reload: Option<ResMut<crate::ui_script::ReloadEntry>>,
    mut clock: ResMut<super::PlayedClock>,
    entry_load: Option<Res<crate::ui_script::PendingEntryUiLoad>>,
    state: Option<Res<State<crate::char_select::ClientState>>>,
) {
    let ui_up = crate::ui_script::ingame_ui_up(entry_load, state);
    // A create's world entry runs outside any UI reload (`0xbd0790` clear).
    if !created.is_empty() {
        if let Some(mut reload) = reload {
            reload.0 = false;
        }
    }
    for guid in &created {
        if benilla_assets::trace::enabled() {
            benilla_assets::trace::line(
                "mvr",
                &format!("SET_ACTIVE_MOVER guid={:#x} (self create)", guid.0),
            );
        }
        // The player's constructor unseeds the played clock (`0x6e6dfe`), so it reads 0 until this
        // player's answer (`0x6cf443`), then seeds it with an unshown ask (`0x6e6e27`), ahead of
        // the mover.
        clock.0 = None;
        let _ = net.0.send(ClientCommand::PlayedTime { show: false });
        let _ = net.0.send(ClientCommand::SetActiveMover { guid: guid.0 });
        if ui_up {
            cascades.write(WorldEnterCascadeMessage);
        }
    }
}
