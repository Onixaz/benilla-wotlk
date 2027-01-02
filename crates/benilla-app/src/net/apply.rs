//! The per-frame wire→ECS bridge systems: [`apply_net_updates`] drains the inbound
//! [`SessionEvent`] channel through the handler table, and [`tag_self_player`] marks our own
//! streamed entity. Nothing is applied here: every packet's handler lives with its subsystem, and
//! our create's world entry runs in its step ([`super::enter_world_at_create`]).

use bevy::prelude::*;

use benilla_session::net::{Guid, NetEvents, SelfGuid, SelfPlayer};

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
    super::handlers::dispatch_queued(world, &rx);
}

/// Tags our own streamed entity with [`SelfPlayer`] by looking [`SelfGuid`] up in the
/// [`super::GuidIndex`].
/// A pass of its own, not at spawn, so either arrival order of our guid and our create block works;
/// a cross-map worldport re-streams the avatar and it is tagged again.
pub(crate) fn tag_self_player(
    mut commands: Commands,
    self_guid: Res<SelfGuid>,
    index: Res<benilla_session::net::GuidIndex>,
    untagged: Query<(), (With<Guid>, Without<SelfPlayer>)>,
) {
    let Some(&entity) = self_guid.0.and_then(|me| index.0.get(&me)) else {
        return;
    };
    if untagged.contains(entity) {
        // Identity only: `MovementState` belongs to the body we steer (`player::embody`).
        commands.entity(entity).insert(SelfPlayer);
    }
}
