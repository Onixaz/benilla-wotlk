//! A `SystemState` held between an exclusive caller's calls. Building one matches each of its
//! queries against every archetype in the world, so a caller that runs once per entity per frame
//! pays that scan each time; held, each call updates the state with the archetypes added since.

use bevy::ecs::system::{SystemParam, SystemState};
use bevy::prelude::*;

/// `P`'s state, built on its first use.
#[derive(Resource)]
struct Held<P: SystemParam + 'static>(SystemState<P>);

/// Runs `f` with `P`'s held `SystemState` and the world, building the state on the first call.
pub fn with_held<P, R>(world: &mut World, f: impl FnOnce(&mut SystemState<P>, &mut World) -> R) -> R
where
    P: SystemParam + 'static,
    SystemState<P>: Send + Sync,
{
    if !world.contains_resource::<Held<P>>() {
        let state = SystemState::<P>::new(world);
        world.insert_resource(Held(state));
    }
    world.resource_scope(|world, mut held: Mut<Held<P>>| f(&mut held.0, world))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Component)]
    struct A;
    #[derive(Component)]
    struct B;

    /// A held query sees entities in archetypes made after it was built.
    #[test]
    fn a_held_query_takes_archetypes_made_after_it() {
        let mut world = World::new();
        world.spawn(A);
        let count = |world: &mut World| {
            with_held::<Query<&A>, _>(world, |state, world| state.get(world).iter().count())
        };
        assert_eq!(count(&mut world), 1);
        world.spawn((A, B));
        assert_eq!(count(&mut world), 2);
    }
}
