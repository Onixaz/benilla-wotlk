//! Custom batched 2D renderer for the player UI (`PlayerUiCamera`): replaces per-run `Mesh2d` /
//! `UiQuadMaterial` entities with one streaming vertex buffer, one index buffer, one storage buffer
//! of per-run uniforms, and cached texture bind groups drawn as one `Transparent2d` command per
//! segment between the model frames, whose views draw in place between them
//! ([`benilla_world::inline_view`]).

use std::ops::Range;
use std::sync::Arc;

use bevy::core_pipeline::core_2d::{Transparent2d, CORE_2D_DEPTH_FORMAT};
use bevy::ecs::system::{lifetimeless::SRes, SystemParamItem};
use bevy::math::FloatOrd;
use bevy::mesh::VertexBufferLayout;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::extract_component::ExtractComponentPlugin;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_phase::{
    AddRenderCommand, DrawFunctions, PhaseItem, PhaseItemExtraIndex, RenderCommand,
    RenderCommandResult, SetItemPipeline, TrackedRenderPass, ViewSortedRenderPhases,
};
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, texture_2d, uniform_buffer,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::sync_world::MainEntity;
use bevy::render::texture::GpuImage;
use bevy::render::view::{ExtractedView, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Render, RenderApp, RenderSystems};

use benilla_world::inline_view::{InlineView, InlineViews};

use crate::ui_host::pass::PlayerUiCamera;

/// One UI quad vertex in `PlayerUiCamera` 2D world coordinates.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct UiVertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

/// Per-run GPU uniform matching `UiRunGpu` in `shaders/ui_pass.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct UiRunGpu {
    pub mask_rect: [f32; 4],
    pub uv_clamp: [f32; 4],
    pub flags: u32,
    pub alpha_ref: f32,
    pub pan: [f32; 2],
}

impl UiRunGpu {
    pub(crate) fn pack_flags(
        additive: bool,
        circular: bool,
        desaturate: bool,
        premultiplied: bool,
        gamma_texel: bool,
    ) -> u32 {
        u32::from(additive)
            | (u32::from(circular) << 1)
            | (u32::from(desaturate) << 2)
            | (u32::from(premultiplied) << 3)
            | (u32::from(gamma_texel) << 4)
    }
}

/// CPU-side metadata for one contiguous UI draw run. Strong `Handle<Image>`s keep textures resident
/// while drawn.
#[derive(Clone)]
pub(crate) struct UiRunDraw {
    pub index_start: u32,
    pub index_count: u32,
    pub texture: Handle<Image>,
    pub mask: Option<Handle<Image>>,
}

/// Topology and per-run draw metadata shared with the render world via `Arc` (untouched on
/// vertex-only colour patches and overlay pans).
#[derive(Clone, Default)]
pub(crate) struct UiDrawGeom {
    pub indices: Vec<u32>,
    pub gpu_runs: Vec<UiRunGpu>,
    pub draws: Vec<UiRunDraw>,
    /// The model frames in draw order, each between two segments of [`Self::draws`].
    pub slots: Vec<UiSlotDraw>,
}

impl UiDrawGeom {
    /// The draws of segment `k`: those after slot `k - 1` and before slot `k`.
    pub(crate) fn segment(&self, k: usize) -> std::ops::Range<u32> {
        let at = |i: usize| {
            self.slots
                .get(i)
                .map_or(self.draws.len() as u32, |s| s.after_draw)
        };
        let start = k.checked_sub(1).map_or(0, at);
        start..at(k).max(start)
    }
}

/// A model frame's place in the draw: its scene draws after the first `after_draw` runs
/// (`0x960240` -> `0x95fc30`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UiSlotDraw {
    pub after_draw: u32,
    pub slot: crate::ui_host::pass::ModelSlot,
}

/// Main-world published UI draw frame extracted into the render world.
#[derive(Resource, Clone, Default, ExtractResource)]
pub(crate) struct UiDrawFrame {
    pub vertices: Arc<Vec<UiVertex>>,
    pub geom: Arc<UiDrawGeom>,
    /// Bumped on any vertex change (full rebuild, overlay pan, or colour patch).
    pub vert_gen: u64,
    /// Bumped only when indices or per-run uniforms change (full rebuild or retire).
    pub geom_gen: u64,
}

impl UiDrawFrame {
    pub(crate) fn run_count(&self) -> usize {
        self.geom.draws.len()
    }
}

/// Registers the custom 2D UI render pipeline and `Transparent2d` draw command.
pub(crate) struct UiLanePlugin;

impl Plugin for UiLanePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<UiDrawFrame>().add_plugins((
            ExtractResourcePlugin::<UiDrawFrame>::default(),
            ExtractComponentPlugin::<PlayerUiCamera>::default(),
            ExtractComponentPlugin::<crate::ui_host::pass::ModelSlotView>::default(),
        ));
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<SpecializedRenderPipelines<UiPassPipeline>>()
            .init_resource::<UiPassMeta>()
            .add_render_command::<Transparent2d, (SetItemPipeline, DrawUiPass)>()
            .add_systems(
                Render,
                (
                    prepare_ui_buffers.in_set(RenderSystems::PrepareResources),
                    prepare_inline_views.in_set(RenderSystems::PrepareResources),
                    prepare_ui_bind_groups.in_set(RenderSystems::PrepareBindGroups),
                    queue_ui_pass.in_set(RenderSystems::Queue),
                ),
            );
    }

    fn finish(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app.init_resource::<UiPassPipeline>();
    }
}

#[derive(Resource)]
struct UiPassPipeline {
    view_layout: BindGroupLayoutDescriptor,
    tex_layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
}

impl FromWorld for UiPassPipeline {
    fn from_world(world: &mut World) -> Self {
        let view_layout = BindGroupLayoutDescriptor::new(
            "ui_pass_view_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::VERTEX_FRAGMENT,
                (
                    uniform_buffer::<ViewUniform>(true),
                    storage_buffer_read_only_sized(false, None),
                ),
            ),
        );
        let tex_layout = BindGroupLayoutDescriptor::new(
            "ui_pass_tex_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        );
        let shader = world
            .resource::<AssetServer>()
            .load("embedded://benilla_app/ui_host/shaders/ui_pass.wgsl");
        Self {
            view_layout,
            tex_layout,
            shader,
        }
    }
}

impl SpecializedRenderPipeline for UiPassPipeline {
    type Key = TextureFormat;

    fn specialize(&self, format: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("ui_pass_pipeline".into()),
            layout: vec![self.view_layout.clone(), self.tex_layout.clone()],
            vertex: VertexState {
                shader: self.shader.clone(),
                shader_defs: vec![],
                entry_point: Some("vertex".into()),
                buffers: vec![VertexBufferLayout {
                    array_stride: std::mem::size_of::<UiVertex>() as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: vec![
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 0,
                            shader_location: 0,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 8,
                            shader_location: 1,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 2,
                        },
                    ],
                }],
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs: vec![],
                entry_point: Some("fragment".into()),
                targets: vec![Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..default()
            },
            depth_stencil: Some(DepthStencilState {
                format: CORE_2D_DEPTH_FORMAT,
                depth_write_enabled: false,
                depth_compare: CompareFunction::Always,
                stencil: StencilState::default(),
                bias: DepthBiasState::default(),
            }),
            multisample: MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            push_constant_ranges: vec![],
            zero_initialize_workgroup_memory: false,
        }
    }
}

struct ResolvedUiDraw {
    indices: Range<u32>,
    run_idx: u32,
    tex_bg_idx: usize,
}

#[derive(Resource)]
struct UiPassMeta {
    vertices: RawBufferVec<UiVertex>,
    indices: RawBufferVec<u32>,
    runs: RawBufferVec<UiRunGpu>,
    uploaded_vert_gen: u64,
    uploaded_geom_gen: u64,
    view_bg: Option<BindGroup>,
    view_bg_ids: Option<(BufferId, BufferId)>,
    tex_bgs: Vec<BindGroup>,
    tex_bg_map: HashMap<(TextureViewId, TextureViewId), usize>,
    resolved: Vec<ResolvedUiDraw>,
}

impl Default for UiPassMeta {
    fn default() -> Self {
        Self {
            vertices: RawBufferVec::new(BufferUsages::VERTEX),
            indices: RawBufferVec::new(BufferUsages::INDEX),
            runs: RawBufferVec::new(BufferUsages::STORAGE),
            uploaded_vert_gen: 0,
            uploaded_geom_gen: 0,
            view_bg: None,
            view_bg_ids: None,
            tex_bgs: Vec::new(),
            tex_bg_map: HashMap::default(),
            resolved: Vec::new(),
        }
    }
}

fn prepare_ui_buffers(
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    frame: Res<UiDrawFrame>,
    mut meta: ResMut<UiPassMeta>,
) {
    let geom = &frame.geom;
    if geom.draws.is_empty() || geom.indices.is_empty() {
        return;
    }

    // Re-upload vertices on any change; indices and per-run uniforms only on full rebuilds.
    if meta.uploaded_vert_gen != frame.vert_gen || meta.vertices.buffer().is_none() {
        meta.vertices.clear();
        meta.vertices.extend(frame.vertices.iter().copied());
        meta.vertices.write_buffer(&device, &queue);
        meta.uploaded_vert_gen = frame.vert_gen;
    }
    if meta.uploaded_geom_gen != frame.geom_gen
        || meta.indices.buffer().is_none()
        || meta.runs.buffer().is_none()
    {
        meta.indices.clear();
        meta.indices.extend(geom.indices.iter().copied());
        meta.indices.write_buffer(&device, &queue);

        meta.runs.clear();
        meta.runs.extend(geom.gpu_runs.iter().copied());
        meta.runs.write_buffer(&device, &queue);

        meta.uploaded_geom_gen = frame.geom_gen;
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_ui_bind_groups(
    device: Res<RenderDevice>,
    pipeline: Res<UiPassPipeline>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    frame: Res<UiDrawFrame>,
    mut meta: ResMut<UiPassMeta>,
) {
    meta.resolved.clear();
    let geom = &frame.geom;
    if geom.draws.is_empty() || geom.indices.is_empty() {
        return;
    }

    let (Some(view_buf), Some(view_binding), Some(runs_buf)) = (
        view_uniforms.uniforms.buffer(),
        view_uniforms.uniforms.binding(),
        meta.runs.buffer(),
    ) else {
        return;
    };
    let view_ids = (view_buf.id(), runs_buf.id());
    if meta.view_bg_ids != Some(view_ids) || meta.view_bg.is_none() {
        meta.view_bg = Some(device.create_bind_group(
            "ui_pass_view_bg",
            &pipeline_cache.get_bind_group_layout(&pipeline.view_layout),
            &BindGroupEntries::sequential((view_binding, runs_buf.as_entire_binding())),
        ));
        meta.view_bg_ids = Some(view_ids);
    }

    // Bound cache size across long sessions / UI reloads.
    if meta.tex_bg_map.len() > 512 {
        meta.tex_bg_map.clear();
        meta.tex_bgs.clear();
    }
    let tex_layout = pipeline_cache.get_bind_group_layout(&pipeline.tex_layout);
    for (run_idx, draw) in geom.draws.iter().enumerate() {
        if draw.index_count == 0 {
            continue;
        }
        let Some(quad_gpu) = gpu_images.get(draw.texture.id()) else {
            continue;
        };
        let mask_gpu = draw
            .mask
            .as_ref()
            .and_then(|m| gpu_images.get(m.id()))
            .unwrap_or(quad_gpu);
        let key = (quad_gpu.texture_view.id(), mask_gpu.texture_view.id());
        let tex_bg_idx = match meta.tex_bg_map.get(&key) {
            Some(&idx) => idx,
            None => {
                let bg = device.create_bind_group(
                    "ui_pass_tex_bg",
                    &tex_layout,
                    &BindGroupEntries::sequential((
                        &quad_gpu.texture_view,
                        &quad_gpu.sampler,
                        &mask_gpu.texture_view,
                        &mask_gpu.sampler,
                    )),
                );
                let idx = meta.tex_bgs.len();
                meta.tex_bgs.push(bg);
                meta.tex_bg_map.insert(key, idx);
                idx
            }
        };
        meta.resolved.push(ResolvedUiDraw {
            indices: draw.index_start..(draw.index_start + draw.index_count),
            run_idx: run_idx as u32,
            tex_bg_idx,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn queue_ui_pass(
    draw_functions: Res<DrawFunctions<Transparent2d>>,
    pipeline: Res<UiPassPipeline>,
    mut pipelines: ResMut<SpecializedRenderPipelines<UiPassPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    frame: Res<UiDrawFrame>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent2d>>,
    views: Query<(Entity, &ExtractedView), With<PlayerUiCamera>>,
) {
    if frame.geom.draws.is_empty() || frame.geom.indices.is_empty() {
        return;
    }
    let draw_fn = draw_functions.read().id::<(SetItemPipeline, DrawUiPass)>();
    for (view_entity, view) in &views {
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let format = if view.hdr {
            ViewTarget::TEXTURE_FORMAT_HDR
        } else {
            TextureFormat::bevy_default()
        };
        let pipeline_id = pipelines.specialize(&pipeline_cache, &pipeline, format);
        // One item per segment that has draws, keyed by its index, so a model frame's view breaks
        // the pass after the segment before it ([`prepare_inline_views`]); the range names the
        // segment. An empty segment queues nothing, so its pass is skipped unless it draws ground.
        for segment in 0..=frame.geom.slots.len() {
            if !queues_segment(&frame.geom, segment) {
                continue;
            }
            phase.add(Transparent2d {
                sort_key: FloatOrd(segment as f32),
                entity: (view_entity, MainEntity::from(Entity::PLACEHOLDER)),
                pipeline: pipeline_id,
                draw_function: draw_fn,
                batch_range: segment as u32..segment as u32 + 1,
                extra_index: PhaseItemExtraIndex::None,
                extracted_index: 0,
                indexed: true,
            });
        }
    }
}

/// Whether segment `k` queues a UI phase item: an empty segment draws nothing and opens no pass.
pub(crate) fn queues_segment(geom: &UiDrawGeom, segment: usize) -> bool {
    !geom.segment(segment).is_empty()
}

/// The UI camera's model frames: each slot's view, drawn in place after the segment before it
/// (`0x960240` -> `0x95fc30`). A slot whose camera is not drawing this frame draws nothing.
fn prepare_inline_views(
    mut commands: Commands,
    frame: Res<UiDrawFrame>,
    slot_views: Query<(Entity, &crate::ui_host::pass::ModelSlotView), With<ExtractedView>>,
    ui_views: Query<Entity, (With<PlayerUiCamera>, With<ExtractedView>)>,
) {
    let views: Arc<Vec<InlineView>> = Arc::new(
        frame
            .geom
            .slots
            .iter()
            .enumerate()
            .filter_map(|(k, s)| {
                let view = slot_views
                    .iter()
                    .find_map(|(e, v)| (v.0 == s.slot).then_some(e))?;
                Some(InlineView {
                    after_key: k as f32,
                    view,
                })
            })
            .collect(),
    );
    for e in &ui_views {
        commands.entity(e).insert(InlineViews(views.clone()));
    }
}

struct DrawUiPass;

impl<P: PhaseItem> RenderCommand<P> for DrawUiPass {
    type Param = (SRes<UiPassMeta>, SRes<UiDrawFrame>);
    type ViewQuery = &'static ViewUniformOffset;
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        view_offset: &'w ViewUniformOffset,
        _entity: Option<()>,
        (meta, frame): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let meta = meta.into_inner();
        let runs = frame.geom.segment(item.batch_range().start as usize);
        let (Some(vbuf), Some(ibuf), Some(view_bg)) = (
            meta.vertices.buffer(),
            meta.indices.buffer(),
            meta.view_bg.as_ref(),
        ) else {
            return RenderCommandResult::Success;
        };
        pass.set_bind_group(0, view_bg, &[view_offset.offset]);
        pass.set_vertex_buffer(0, vbuf.slice(..));
        pass.set_index_buffer(ibuf.slice(..), IndexFormat::Uint32);
        let first = meta.resolved.partition_point(|d| d.run_idx < runs.start);
        let last = meta.resolved.partition_point(|d| d.run_idx < runs.end);
        let mut last_bg: Option<usize> = None;
        for draw in &meta.resolved[first..last] {
            if last_bg != Some(draw.tex_bg_idx) {
                pass.set_bind_group(1, &meta.tex_bgs[draw.tex_bg_idx], &[]);
                last_bg = Some(draw.tex_bg_idx);
            }
            pass.draw_indexed(draw.indices.clone(), 0, draw.run_idx..(draw.run_idx + 1));
        }
        RenderCommandResult::Success
    }
}
