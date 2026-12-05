# Vendored `bevy_pbr` 0.18.1

Patched from upstream `bevy_pbr` 0.18.1 to eliminate per-frame GPU resource churn and
unnecessary command-encoder splits on the render thread:

1. **`src/render/light.rs` (`prepare_lights`)**: Cache `point_light_depth_texture_view` and
   `directional_light_depth_texture_view` keyed by the underlying `TextureId` instead of calling
   `texture.create_view(...)` every frame on the same cached shadow texture. Keeping the
   `TextureView` identity stable lets downstream view bind groups (`MeshViewBindGroup` and
   `static_gx` view bindings) hit their caches instead of rebuilding every frame.
2. **`src/render/light.rs` (`ShadowPassNode::run`)**: Record shadow passes inline on
   `render_context.begin_tracked_render_pass(...)` instead of spawning an
   `add_command_buffer_generation_task` per shadow cascade. This avoids flushing the active
   command encoder, creating extra command buffers, and parking `RenderContext::finish` on the
   shadow worker thread.
3. **`src/render/mesh_view_bindings.rs` (`prepare_mesh_view_bind_groups`)**: Hash the view's
   `MeshPipelineViewLayoutKey` and all bound `BindGroupEntry` resources (`Buffer`, `TextureView`,
   `Sampler`, and array variants) per view entity. When the entity already has a
   `MeshViewBindGroup` and the hash is unchanged, skip recreating and replacing the 3 bind groups
   (which previously destroyed Metal argument buffers through `IOGPUMetalBuffer::dealloc` on the
   render thread every frame).
4. **`src/material.rs` (`check_entities_needing_specialization`)**: Iterate `needs_specialization`
   sequentially instead of `par_iter()`. With 11+ `MaterialPlugin<M>` types registered, fanning out
   a `ComputeTaskPool` parallel scope every frame for each material type (most holding 1–200
   entities with zero changes) was the #1 `ComputeTaskPool` hotspot and pulled the render thread
   into task-pool contention.
