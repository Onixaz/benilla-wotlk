# benilla's `bevy_light` fork — what differs from upstream

Upstream: [`bevyengine/bevy`](https://github.com/bevyengine/bevy), crate `bevy_light`, MIT OR
Apache-2.0, version `0.18.1`. Wired in through `[patch.crates-io]` in the workspace root.

## Why a fork exists

`check_dir_light_mesh_visibility` deferred marking `ViewVisibility` via a `commands.queue` closure
that constructed a fresh `world.query::<&mut ViewVisibility>()` every frame. In a long WoW session
with 4,000+ archetypes, building that throwaway `QueryState` scanned every archetype in
`apply_deferred` every frame just to mark ~50 shadow casters visible.

## Patch — `src/lib.rs`

In `check_dir_light_mesh_visibility`:
- Skip queueing the command when `defer_queue` has no entities.
- Inside the closure, mark each entity directly with `world.get_mut::<ViewVisibility>(entity)`
  instead of constructing a fresh `QueryState`.
