//! Visibility-chain-only nodes: entities that carry hide-propagation to renderable descendants
//! but never render (rig anchors, joints, anim-host, tile and net-object roots, attachment
//! wrappers). The renderer's extraction reads every `ViewVisibility` row for a change, renderable
//! or not, and `Visibility` requires the component, so [`VisChainOnly::vis_chain_only`] removes it
//! after spawn and keeps `Visibility`.
//!
//! Trap: a later `.insert(Visibility::…)` re-adds `ViewVisibility`; flip a chain node through a
//! `Mut<Visibility>` write, or strip it again after the insert (as `transport.rs` does).

use bevy::camera::visibility::ViewVisibility;
use bevy::ecs::system::EntityCommands;

/// Chain onto the spawn of a never-rendering hierarchy node.
pub trait VisChainOnly {
    /// Keep `Visibility`, the hide chain; remove `ViewVisibility`, the draw flag.
    fn vis_chain_only(&mut self) -> &mut Self;
}

impl VisChainOnly for EntityCommands<'_> {
    fn vis_chain_only(&mut self) -> &mut Self {
        self.remove::<ViewVisibility>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::visibility::Visibility;
    use bevy::prelude::*;

    #[test]
    fn a_chain_only_node_keeps_inheritance_and_carries_no_draw_flag() {
        let mut world = World::new();
        let mut queue = bevy::ecs::world::CommandQueue::default();
        let mut commands = Commands::new(&mut queue, &world);
        let e = commands
            .spawn((Transform::IDENTITY, Visibility::default()))
            .vis_chain_only()
            .id();
        queue.apply(&mut world);
        assert!(world.get::<Visibility>(e).is_some());
        assert!(
            world.get::<ViewVisibility>(e).is_none(),
            "the require chain re-added ViewVisibility"
        );
    }
}
