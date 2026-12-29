# benilla's `bevy_render` fork — what differs from upstream, and how to check

Upstream: [`bevyengine/bevy`](https://github.com/bevyengine/bevy), crate `bevy_render`, MIT OR
Apache-2.0, version `0.18.1` — the version the workspace lock resolves to. Wired in through
`[patch.crates-io]` in the workspace root, the way `kira` and `lua-src` are. The crate is copied
from the cargo registry as published (`src/`, `Cargo.toml`, `README.md` and the two licence
files); the registry's `Cargo.toml.orig`, `Cargo.lock` and cargo metadata files are left out.

## Why a fork exists at all

The stock Video window's Triple Buffering row (`gxTripleBuffer`) changes how many frames the
swapchain holds in flight, and the reference applies it at `RestartGx`, with no client restart.
`bevy_render` reads a window's `desired_maximum_frame_latency` only when it first creates that
window's surface: `extract_windows` copies it into the `ExtractedWindow` once, and the reconfigure
path in `create_surfaces` runs only on a size or present-mode change. The surface data is private,
so no code outside the crate can reconfigure it. Bevy's `main` branch has the same shape.

## Patch — `src/view/window/mod.rs`

`ExtractedWindow` gains `frame_latency_changed`, set by `extract_windows` when the window's
`desired_maximum_frame_latency` differs from the extracted copy, which it then updates. The flag
joins `size_changed` and `present_mode_changed` in the three places they decide a reconfigure:
`prepare_windows`' keep-the-swapchain-texture test, `need_surface_configuration`, and the
reconfigure branch of `create_surfaces`, which now also writes the latency into the surface
configuration.

## Patch — `src/view/window/mod.rs`, `src/view/window/screenshot.rs`, `src/view/mod.rs`, `src/texture/texture_attachment.rs`: the plain view

A window's surface offers a second view of its texture with no sRGB conversion
(`ViewTarget::out_texture_plain_attachment`), and a screenshot's capture texture does too.
Upstream writes a window only through an sRGB view, for renderers that light in linear; 3.3.5a's
values are final bytes, so the UI lane's last pass had to decode them for the write to encode them
again. The sRGB view stays, for Bevy's own blits. A plain surface has the plain view by itself; an
sRGB one needs `DownlevelFlags::SURFACE_VIEW_FORMATS`, and without it the pass decodes as before.

## Patch — `src/render_resource/pipeline_cache.rs`

`create_pipeline_task` spawns each pipeline build onto the async-compute pool on macOS too, as it
does on every other native platform: the two `target_os = "macos"` lines are deleted from its
`cfg` pair. Upstream compiles inline on the render thread there, so a burst serialises naga's
WGSL→MSL translation into one frame: a Dalaran login on an M1 spent ~5 s of its loading screen on
the pipeline warm pass and still timed out. Async, the warm drains and the login clears in
8.5–9.0 s instead of 11.1–12.5 s. Upstream's exclusion rests on an unmeasured recollection
(bevyengine/bevy#10812); bevyengine/bevy#26151 proposes the same deletion.

## Patch — `src/diagnostic/internal.rs`

`DiagnosticsRecorder::finish_frame` lets at most 8 frames wait for their statistics. Past that a
frame goes unreported and its query sets serve the next one. Upstream makes new query sets for
every frame while none has come back, with no bound. An Apple GPU refuses the 33rd timestamp set
(`Cannot allocate sample buffer`), `wgpu` takes that for a lost device, and the next present
panics. The FPS journal registers the recorder in every build.

## Patch — `src/camera.rs`

`CameraPlugin` schedules `camera_system` nowhere: its `PostStartup` and `PostUpdate` runs are
deleted, with the imports only they used. The reference sets each camera where it makes or moves
it: the world camera's lens and view in the world update, right behind the camera's own update
(`0x5fe880` at `0x4fa812`), its viewport in the world render ahead of the scene (`0x681f60` at
`0x4f905a`), and in a model frame's draw its lens (`0x95fd9a` through the model's own camera,
`0x95fdbe` with none), then its viewport (`0x95feef`). One pass over every camera in `PostUpdate`
runs behind the first of these, whose readers would take last frame's lens, and ahead of the last.
`benilla-world`'s `camera_step` sets the same values in each camera's own step, and the step that
sizes the world camera's target, in the place of that viewport, stands in Bevy's
`CameraUpdateSystems` set, so what is ordered after the set runs after it. A program on this fork
that adds no such step draws no camera. `camera_system` itself is upstream's, kept for the tests:
`benilla-app`'s `drawn_frame::camera_check` runs it on copies of the drawing cameras at the end of
every rig frame and compares.

## Patch — `src/pipelined_rendering.rs`

`renderer_extract` takes the finished render app back as ever, and on a frame with an `AppExit`
keeps it in `RenderAppChannels` instead of handing it over, so the exit frame is not rendered and
no render frame runs beside `bevy_winit`'s teardown. Upstream starts that frame and then blocks in
`RenderAppChannels::drop`, with no timeout, as the windows go. Two waits on the render thread can
then never end: Metal's `nextDrawable`, whose timeout `wgpu-hal` turns off in `configure`, and a
non-Send render system (`create_surfaces` on macOS), queued for a main thread that serves nothing
in that drop. A `WOW_LIVE_FPS` run on an M1 sat at 0% CPU after its last saved-variables line.

## Patch — `src/view/mod.rs`

`ViewTarget::TEXTURE_FORMAT_HDR` is `TextureFormat::Rgba8Unorm` instead of `Rgba16Float`. Every
world and booth shader writes clamped gamma-encoded values (`Tonemapping::None`) and blends in
gamma-byte space, as 12340's 8-bit backbuffer does; a non-`Hdr` view would pick an sRGB target and
blend in linear. `Rgba8Unorm` keeps linear-arithmetic blending without hardware sRGB conversion,
saturates at `[0, 1]` in hardware, and halves 3D color-target and `FfxGlow` bandwidth. Every Bevy
render crate (`bevy_pbr`, `bevy_core_pipeline`, `bevy_sprite_render`, `bevy_gizmos_render`) reads
this constant. `CameraOutputMode::Skip` on the `FfxGlow` cameras ensures the one `srgb_to_linear`
decode writes directly into their float or sRGB output targets rather than quantizing linear
values into 8-bit `post_process_write`.

## Patch — `src/render_resource/uniform_buffer.rs`

`DynamicUniformBuffer::get_writer` collects what is written and, when the writer drops, uploads it
only if it differs from what the last writer left in the buffer; a new buffer or a `write_buffer`
forgets those bytes. Upstream maps a staging view of the whole buffer and submits it every frame,
though the fog and light-probe buffers hold the same bytes for as long as nothing sets them.

## Patch — `src/batching/gpu_preprocessing.rs`

`write_indirect_parameters_buffers` returns when no phase holds indirect parameters, and spawns no
task for a phase that holds none. Every benilla camera carries `NoIndirectDrawing`, so upstream
opens a task scope each frame to write empty buffers.

## How to check

`diff -ru <registry>/bevy_render-0.18.1/src third_party/bevy_render/src` shows these patches and
nothing else; every other file is byte-identical to the registry crate. `benilla-app`'s `video`
tests drive the window's latency through `gxTripleBuffer` and a `RestartGx`. The pipeline patch
shows on a login as `pipeline warm: N rigs drained` where it used to print `TIMED OUT`.
`benilla-app`'s `shutdown` tests exit on a non-Send render system, which hangs without the exit
patch. The recorder's limit shows when the GPU holds its results back: a second-long compute job,
then frames through `begin_frame`, `resolve` and `finish_frame`. On an M1 upstream loses the device
at frame 32; with the limit the frames go on and reporting resumes once the results land.
