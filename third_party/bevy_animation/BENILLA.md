# benilla's `bevy_animation` fork — what differs from upstream

Upstream: [`bevyengine/bevy`](https://github.com/bevyengine/bevy), crate `bevy_animation`, MIT OR
Apache-2.0, version `0.18.1`. Wired in through `[patch.crates-io]` in the workspace root.

## Why a fork exists

`advance_animations` iterated `animation_graph.graph.node_indices()` for every `AnimationPlayer`
and probed `active_animations.get_mut(&node_index)` for each node. A WoW character's
`AnimationGraph` has 150–300+ clip nodes while only 1–2 animations are active at a time, and
thousands of parked doodads have empty `active_animations`. In Dalaran (~500 streamed units + ~2,300
doodad hosts) this made `advance_animations` the #1 CPU hotspot in the process.

## Patch — `src/lib.rs`

In `advance_animations`:
- Early-return when `player.active_animations.is_empty()` before looking up the `AnimationGraph`.
- Iterate `active_animations.iter_mut()` directly and look up `animation_graph.get(node_index)`
  instead of scanning every node in the graph.

## Patch — `src/transition.rs`

In `advance_transitions` and `expire_completed_transitions`:
- Skip idle entities whose `transitions` list is empty (writing `main_animation.weight = 1.0` only
  when it is not already `1.0`), avoiding redundant mutable touches on steady-state units.
