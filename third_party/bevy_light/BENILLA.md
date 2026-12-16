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

## Patch — `src/cascade.rs`

- Add `NoDirectionalLightCascades`, a per-camera opt-out from directional-light shadow cascades
  (and so from the per-view shadow-caster visibility pass and shadow views): a UI model frame
  draws no world shadows. `build_directional_light_cascades` skips a camera carrying it, and
  `update_directional_light_frusta` and `check_dir_light_mesh_visibility` drop its entries as
  they drop any view without cascades.
- An opted-out camera must share no render layer with a shadow-casting `DirectionalLight`:
  `bevy_pbr` 0.18.1 `prepare_lights` unwraps the view's cascade entry for every view the light's
  layers intersect. `build_directional_light_cascades` debug-asserts the two never share a layer.
