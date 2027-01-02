//! The effect lane: the render-world half of the shared effect stream, drawn as [`Transparent3d`]
//! items in bevy_ui_render's shape. Queue sorts each draw at its anchor's view z plus its rung,
//! the material path's metric; prepare, after `PhaseSort`, rebases and uploads the vertices and
//! merges sort-adjacent items sharing a `RunKey`: the phase renderer advances by
//! `batch_range.len()`, so an opener spanning its followers absorbs them. Bevy's mesh batcher
//! leaves the items alone while their main entities own no mesh.

use std::ops::Range;

use bevy::asset::{AssetEvent, AssetId};
use bevy::core_pipeline::core_3d::{Transparent3d, CORE_3D_DEPTH_FORMAT};
use bevy::ecs::system::lifetimeless::{Read, SRes};
use bevy::ecs::system::SystemParamItem;
use bevy::image::BevyDefault as _;
use bevy::mesh::VertexBufferLayout;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_phase::{
    AddRenderCommand, DrawFunctions, PhaseItem, PhaseItemExtraIndex, RenderCommand,
    RenderCommandResult, SetItemPipeline, TrackedRenderPass, ViewSortedRenderPhases,
};
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, texture_2d, uniform_buffer,
};
use bevy::render::render_resource::{
    BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendComponent,
    BlendFactor, BlendOperation, BlendState, Buffer, BufferId, BufferUsages, ColorTargetState,
    ColorWrites, CompareFunction, DepthBiasState, DepthStencilState, DynamicUniformBuffer,
    FragmentState, IndexFormat, MultisampleState, PipelineCache, PrimitiveState, RawBufferVec,
    RenderPipelineDescriptor, SamplerBindingType, ShaderStages, SpecializedRenderPipeline,
    SpecializedRenderPipelines, StencilState, TextureFormat, TextureSampleType, VertexFormat,
    VertexState, VertexStepMode,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::sync_world::MainEntity;
use bevy::render::texture::GpuImage;
use bevy::render::view::{
    ExtractedView, Msaa, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms,
};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;

use crate::lighting::SharedLightBuffer;

use super::buffer::{
    EffectBlend, EffectDraw, EffectFog, EffectQuads, EffectTopology, EffectVertex, GpuParticle,
    GpuPool, Streak, StreakShape,
};

/// One GPU draw after the merge walk: an index (or particle-instance) range and the bind-group
/// identity its items share.
struct MergedDraw {
    index_range: Range<u32>,
    /// Per-instance vertex-id range (`0..6`, `6..12`, or `0..12`) when [`Self::particles`] is set.
    vert_range: Range<u32>,
    /// A GPU-expanded particle run: no vertex/index buffer, the particle storage group bound.
    particles: bool,
    /// GPU-expanded raindrops: [`Self::index_range`] counts instances of the streak buffer.
    streaks: bool,
    /// The ground map this draw lays down, its bind groups in place of the texture's.
    map: Option<u32>,
    texture: AssetId<Image>,
    light: Option<Buffer>,
    /// This draw's fog and clip row in [`EffectMeta::params`].
    params_offset: u32,
}

/// The lane's per-frame GPU state: vertices, indices, draws, merged draws and params rows.
#[derive(Resource)]
pub struct EffectMeta {
    vertices: RawBufferVec<EffectVertex>,
    /// The GPU expansion's pools, particles, sorted instance-order table and twinkle table.
    pools: RawBufferVec<GpuPool>,
    particles: RawBufferVec<GpuParticle>,
    particle_order: RawBufferVec<u32>,
    twinkle: RawBufferVec<[f32; 4]>,
    /// The GPU-expanded raindrops, one instance each, and their shape.
    streaks: RawBufferVec<Streak>,
    streak_shape: StreakShape,
    pub(super) maps: super::ground_map::GroundMaps,
    particle_bind_group: Option<BindGroup>,
    particle_bind_group_ids: Option<(BufferId, BufferId, BufferId, BufferId)>,
    indices: RawBufferVec<u32>,
    draws: Vec<EffectDraw>,
    merged: Vec<MergedDraw>,
    view_bind_group: Option<BindGroup>,
    params: DynamicUniformBuffer<EffectParams>,
    /// The canonical fog rows' dynamic offsets, in [`EffectFog::slot`] order.
    params_offsets: [u32; EffectFog::ALL.len()],
    /// The params buffer last written; a new one invalidates the bind-group cache.
    params_buffer: Option<BufferId>,
    /// Whether the currently uploaded `params` buffer carries any per-draw clip rows.
    params_has_clips: bool,
    /// The streak shape in the uploaded `params` rows.
    params_shape: StreakShape,
}

impl EffectMeta {
    /// A frame of `draws` alone.
    #[cfg(test)]
    pub(crate) fn of_draws(draws: Vec<EffectDraw>) -> Self {
        Self {
            draws,
            ..Self::default()
        }
    }

    /// Draw `i`'s key in its model's transparent order and its water-side bias; `None` for one
    /// that sorts on its own anchor.
    pub(crate) fn sort_of(&self, i: u32) -> Option<(&crate::model_render::EffectSort, f32)> {
        let draw = self.draws.get(i as usize)?;
        Some((draw.sort.as_ref()?, draw.bias))
    }
}

/// One per-draw uniform row: the fog policy, the target-pixel clip (`clip.z <= clip.x`: none) and
/// the frame's [`StreakShape`], `streak` being its half width and tail.
#[derive(Clone, Copy, bevy::render::render_resource::ShaderType)]
struct EffectParams {
    fog: Vec4,
    clip: Vec4,
    tilt: Vec4,
    streak: Vec4,
}

impl EffectParams {
    fn new(fog: Vec4, clip: Vec4, shape: &StreakShape) -> Self {
        Self {
            fog,
            clip,
            tilt: shape.tilt.into(),
            streak: Vec4::new(shape.half_width, shape.tail, 0.0, 0.0),
        }
    }
}

impl Default for EffectMeta {
    fn default() -> Self {
        Self {
            vertices: RawBufferVec::new(BufferUsages::VERTEX),
            pools: RawBufferVec::new(BufferUsages::STORAGE),
            particles: RawBufferVec::new(BufferUsages::STORAGE),
            particle_order: RawBufferVec::new(BufferUsages::STORAGE),
            twinkle: RawBufferVec::new(BufferUsages::STORAGE),
            streaks: RawBufferVec::new(BufferUsages::VERTEX),
            streak_shape: StreakShape::default(),
            maps: Default::default(),
            particle_bind_group: None,
            particle_bind_group_ids: None,
            indices: RawBufferVec::new(BufferUsages::INDEX),
            draws: Vec::new(),
            merged: Vec::new(),
            view_bind_group: None,
            params: DynamicUniformBuffer::default(),
            params_offsets: [0; EffectFog::ALL.len()],
            params_buffer: None,
            params_has_clips: false,
            params_shape: StreakShape::default(),
        }
    }
}

/// Clipped params rows per frame; a pane past it draws unclipped (a pet bar and two pings is ten).
const MAX_CLIP_ROWS: usize = 64;

impl EffectMeta {
    /// Write this frame's uniform rows and return the clipped rows' offsets by (fog slot, clip
    /// bits). The first rows are the fog policies in [`EffectFog::slot`] order
    /// ([`EffectFog::params_row`]).
    fn build_params(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
    ) -> HashMap<(u32, [u32; 4]), u32> {
        let any_clip = self.draws.iter().any(|d| d.clip.is_some());
        if !any_clip
            && !self.params_has_clips
            && self.params_shape == self.streak_shape
            && self.params_buffer.is_some()
        {
            return HashMap::default();
        }
        const NO_CLIP: Vec4 = Vec4::ZERO;
        let fog_rows = EffectFog::ALL.map(EffectFog::params_row);
        self.params.clear();
        let mut offsets = [0u32; EffectFog::ALL.len()];
        for (i, fog) in fog_rows.iter().enumerate() {
            offsets[i] = self
                .params
                .push(&EffectParams::new(*fog, NO_CLIP, &self.streak_shape));
        }
        self.params_offsets = offsets;
        let mut clip_rows: HashMap<(u32, [u32; 4]), u32> = HashMap::default();
        if any_clip {
            for i in 0..self.draws.len() {
                let (Some(clip), slot) = (self.draws[i].clip, self.draws[i].fog.slot()) else {
                    continue;
                };
                let key = (slot, clip.to_array().map(f32::to_bits));
                if clip_rows.contains_key(&key) || clip_rows.len() >= MAX_CLIP_ROWS {
                    continue;
                }
                let off = self.params.push(&EffectParams::new(
                    fog_rows[slot as usize],
                    clip,
                    &self.streak_shape,
                ));
                clip_rows.insert(key, off);
            }
        }
        self.params_has_clips = !clip_rows.is_empty();
        self.params_shape = self.streak_shape;
        self.params.write_buffer(device, queue);
        self.params_buffer = self.params.buffer().map(|b| b.id());
        clip_rows
    }
}

/// Bind groups per (texture, light buffer), cached until the image changes; the light key is
/// `None` for the world's buffer, which is never re-created.
#[derive(Resource, Default)]
pub struct EffectBindGroups {
    images: HashMap<(AssetId<Image>, Option<BufferId>), BindGroup>,
    /// The params buffer the cached groups bind.
    params_buffer: Option<BufferId>,
}

/// The lane's pipeline: layouts and shader, specialized per (blend, raster bias, msaa, hdr).
#[derive(Resource)]
pub struct EffectPipeline {
    view_layout: BindGroupLayoutDescriptor,
    pub(super) image_layout: BindGroupLayoutDescriptor,
    /// Group 2 of the GPU-expanded particle pipeline: pools, particles, twinkle table.
    particle_layout: BindGroupLayoutDescriptor,
    /// Group 2 of the ground-map pipeline: the map's height target.
    pub(super) map_layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
}

/// Group 1 of every effect pipeline: the texture and its sampler, the shared light and the
/// per-draw params. The light and the params reach the vertex stage too, which writes the fog
/// factors (`vertex_fog` in `wow_effect.wgsl`).
fn effect_image_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "effect_image_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                // The shared light and fog blob, sized at bind time; the WGSL struct pins it.
                storage_buffer_read_only_sized(false, None)
                    .visibility(ShaderStages::VERTEX_FRAGMENT),
                // The per-draw params row, by dynamic offset: the fog's curve and the streaks'
                // shape are the vertex stage's, the clip and the colour policy the fragment's.
                uniform_buffer::<EffectParams>(true).visibility(ShaderStages::VERTEX_FRAGMENT),
            ),
        ),
    )
}

pub fn init_effect_pipeline(mut commands: Commands, asset_server: Res<AssetServer>) {
    let view_layout = BindGroupLayoutDescriptor::new(
        "effect_view_layout",
        &BindGroupLayoutEntries::single(
            ShaderStages::VERTEX_FRAGMENT,
            uniform_buffer::<ViewUniform>(true),
        ),
    );
    let image_layout = effect_image_layout();
    let particle_layout = BindGroupLayoutDescriptor::new(
        "effect_particle_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX,
            (
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
            ),
        ),
    );
    let map_layout = BindGroupLayoutDescriptor::new(
        "effect_ground_map_layout",
        &BindGroupLayoutEntries::single(
            ShaderStages::FRAGMENT,
            texture_2d(TextureSampleType::Float { filterable: true }),
        ),
    );
    commands.insert_resource(EffectPipeline {
        view_layout,
        image_layout,
        particle_layout,
        map_layout,
        shader: asset_server.load("embedded://benilla_world/shaders/wow_effect.wgsl"),
    });
}

impl EffectDraw {
    /// Whether this draw writes depth; every draw of the lane tests it.
    pub fn writes_depth(&self) -> bool {
        blend_state(self.blend).1
    }
}

/// A blend's pipeline state: the colour target's blend, depth write, and its shader defs.
fn blend_state(blend: EffectBlend) -> (Option<BlendState>, bool, &'static [&'static str]) {
    match blend {
        EffectBlend::Add => (
            Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            false,
            &["BLEND_ADD"],
        ),
        EffectBlend::Alpha => (Some(BlendState::ALPHA_BLENDING), false, &["BLEND_ALPHA"]),
        EffectBlend::AlphaDepthWrite => (Some(BlendState::ALPHA_BLENDING), true, &["BLEND_ALPHA"]),
        // `(DESTCOLOR, ONE)`; the shader's Mod2x arm writes the plain `(rgb, 1)` it needs.
        EffectBlend::ModAdd => (
            Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::Dst,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent {
                    src_factor: BlendFactor::Zero,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
            }),
            false,
            &["BLEND_MOD2X"],
        ),
        EffectBlend::Opaque => (None, true, &["BLEND_OPAQUE"]),
        // EGxBlend 1: Opaque's state, its alpha test in the shader (wgpu has no `glAlphaFunc`).
        EffectBlend::AlphaKey => (None, true, &["BLEND_ALPHAKEY"]),
        EffectBlend::Multiply | EffectBlend::Shadow => (
            Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::Dst,
                    dst_factor: BlendFactor::OneMinusSrcAlpha,
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent::OVER,
            }),
            false,
            if blend == EffectBlend::Shadow {
                &["BLEND_SHADOW"]
            } else {
                &["BLEND_MULTIPLY"]
            },
        ),
        // The M2 pair: `(DST_COLOR, ZERO)` and `(DST_COLOR, SRC_COLOR)` over the shader's plain
        // `(rgb, 1)`, its alpha test under `EFFECT_MOD_KEY`; the target's alpha is kept.
        EffectBlend::ModKeyed | EffectBlend::Mod2xKeyed => (
            Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::Dst,
                    dst_factor: if blend == EffectBlend::ModKeyed {
                        BlendFactor::Zero
                    } else {
                        BlendFactor::Src
                    },
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent {
                    src_factor: BlendFactor::Zero,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
            }),
            false,
            &["BLEND_MOD2X", "EFFECT_MOD_KEY"],
        ),
        EffectBlend::Mod2x => (
            Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::Dst,
                    dst_factor: BlendFactor::Src,
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent {
                    src_factor: BlendFactor::Zero,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
            }),
            false,
            &["BLEND_MOD2X"],
        ),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectPipelineKey {
    samples: u32,
    hdr: bool,
    blend: EffectBlend,
    /// The rasterizer depth-bias constant, 0 for free-floating geometry; nonzero also selects
    /// `DECAL_WORLD_CLIP`, absolute verts through the mesh path's `clip_from_world`.
    raster_bias: i32,
    /// The depth-bias slope scale as bits: `f32` is not `Hash`.
    raster_slope_bits: u32,
    /// The fragment multiplies by the scene's light (`EFFECT_LIT`).
    lit: bool,
    /// GPU-expanded particles (`EFFECT_PARTICLES`): corners from the storage group, no vertices.
    particles: bool,
    /// A ground map laid over the terrain (`EFFECT_GROUND_MAP`).
    ground_map: bool,
    /// GPU-expanded raindrops (`EFFECT_STREAKS`): a [`Streak`] per instance, no vertices.
    streaks: bool,
}

impl SpecializedRenderPipeline for EffectPipeline {
    type Key = EffectPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let vertex_layout = VertexBufferLayout::from_vertex_formats(
            VertexStepMode::Vertex,
            vec![
                // position: camera-relative, absolute for decals
                VertexFormat::Float32x3,
                // uv
                VertexFormat::Float32x2,
                // color: raw authored gamma RGBA
                VertexFormat::Float32x4,
            ],
        );
        let streak_layout = VertexBufferLayout::from_vertex_formats(
            VertexStepMode::Instance,
            // The drop's position and velocity, in world space.
            vec![VertexFormat::Float32x3, VertexFormat::Float32x3],
        );
        let (blend, depth_write, blend_defs) = blend_state(key.blend);
        let mut shader_defs: Vec<bevy::shader::ShaderDefVal> =
            blend_defs.iter().map(|&d| d.into()).collect();
        if key.particles {
            shader_defs.push("EFFECT_PARTICLES".into());
        }
        if key.ground_map {
            shader_defs.push("EFFECT_GROUND_MAP".into());
        }
        if key.streaks {
            shader_defs.push("EFFECT_STREAKS".into());
        }
        // Coplanar draws: absolute verts through the world meshes' own `clip_from_world`, so the
        // bias settles against the same rounding; `prepare_effects` skips their rebase to match.
        if key.raster_bias != 0 {
            shader_defs.push("DECAL_WORLD_CLIP".into());
        }
        if key.lit {
            shader_defs.push("EFFECT_LIT".into());
        }
        // `$WOW_PARTICLE_FLAT`: solid magenta, no fragment inputs.
        static PARTICLE_FLAT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *PARTICLE_FLAT.get_or_init(|| std::env::var_os("WOW_PARTICLE_FLAT").is_some()) {
            shader_defs.push("WOW_PARTICLE_FLAT".into());
        }
        // `$WOW_PARTICLE_NODEPTH`: depth compare `Always`, to tell occluded from never drawn.
        static PARTICLE_NODEPTH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let depth_compare = if *PARTICLE_NODEPTH
            .get_or_init(|| std::env::var_os("WOW_PARTICLE_NODEPTH").is_some())
        {
            CompareFunction::Always
        } else {
            CompareFunction::GreaterEqual
        };
        RenderPipelineDescriptor {
            label: Some("wow_effect_pipeline".into()),
            layout: if key.particles {
                vec![
                    self.view_layout.clone(),
                    self.image_layout.clone(),
                    self.particle_layout.clone(),
                ]
            } else if key.ground_map {
                vec![
                    self.view_layout.clone(),
                    self.image_layout.clone(),
                    self.map_layout.clone(),
                ]
            } else {
                vec![self.view_layout.clone(), self.image_layout.clone()]
            },
            vertex: VertexState {
                shader: self.shader.clone(),
                shader_defs: shader_defs.clone(),
                buffers: if key.particles {
                    Vec::new()
                } else if key.streaks {
                    vec![streak_layout]
                } else {
                    vec![vertex_layout]
                },
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState {
                    format: if key.hdr {
                        ViewTarget::TEXTURE_FORMAT_HDR
                    } else {
                        TextureFormat::bevy_default()
                    },
                    blend,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            primitive: PrimitiveState {
                cull_mode: None, // billboards, trails, decals: never backface-cull
                ..default()
            },
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: depth_write,
                depth_compare,
                stencil: StencilState::default(),
                bias: DepthBiasState {
                    constant: key.raster_bias,
                    slope_scale: f32::from_bits(key.raster_slope_bits),
                    clamp: 0.0,
                },
            }),
            multisample: MultisampleState {
                count: key.samples,
                ..default()
            },
            ..default()
        }
    }
}

/// Drop the cached bind groups of images that changed this frame.
fn extract_effects(
    mut bind_groups: ResMut<EffectBindGroups>,
    mut image_events: Extract<MessageReader<AssetEvent<Image>>>,
) {
    for event in image_events.read() {
        match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::Removed { id }
            | AssetEvent::Unused { id } => {
                bind_groups.images.retain(|(image, _), _| image != id);
            }
            AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }
}

/// Take the frame's draws, vertices, pools and particles from the main world by swap, not copy:
/// the main world's `begin_effect_frame` clears what it gets back, so the render world's spent
/// buffers return as its next frame's capacity.
fn swap_effect_streams(
    mut meta: ResMut<EffectMeta>,
    mut main_world: ResMut<bevy::render::MainWorld>,
) {
    let Some(mut quads) = main_world.get_resource_mut::<EffectQuads>() else {
        return;
    };
    let quads = quads.bypass_change_detection();
    meta.draws.clear();
    std::mem::swap(&mut meta.draws, &mut quads.draws);
    meta.vertices.clear();
    std::mem::swap(meta.vertices.values_mut(), &mut quads.verts);
    meta.pools.clear();
    std::mem::swap(meta.pools.values_mut(), &mut quads.pools);
    meta.particles.clear();
    std::mem::swap(meta.particles.values_mut(), &mut quads.particles);
    meta.streaks.clear();
    std::mem::swap(meta.streaks.values_mut(), &mut quads.streaks);
    meta.streak_shape = quads.streak_shape;
    meta.maps.fill(&mut quads.maps, &mut quads.map_verts);
}

/// `$WOW_EFFECT_TRACE`'s name for a surface-decal draw, keyed on its sort rung, the one field
/// unique per decal lane; `None` for everything else.
fn decal_lane(bias: f32) -> Option<&'static str> {
    use crate::sky_order::Rung;
    match bias {
        b if b == Rung::RING => Some("ring"),
        b if b == Rung::SHADOW_SORT => Some("shadow"),
        b if b == Rung::FOOTPRINT => Some("footprint"),
        b if b == Rung::RETICLE => Some("reticle"),
        b if b == Rung::GROUND_FX => Some("ground-fx"),
        b if b == Rung::DRIFT_CLOUD => Some("drift-cloud"),
        _ => None,
    }
}

/// Add one [`Transparent3d`] item per draw record to the matching camera's phase.
fn queue_effects(
    effect_pipeline: Res<EffectPipeline>,
    mut pipelines: ResMut<SpecializedRenderPipelines<EffectPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    draw_functions: Res<DrawFunctions<Transparent3d>>,
    meta: Res<EffectMeta>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    views: Query<(&ExtractedView, &Msaa)>,
) {
    if meta.draws.is_empty() {
        return;
    }
    let draw_function = draw_functions.read().id::<DrawEffects>();
    for (view, msaa) in &views {
        // Views without a transparent phase (shadow, prepass) fall out here.
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let rangefinder = view.rangefinder3d();
        let mut last_pipe: Option<(
            EffectPipelineKey,
            bevy::render::render_resource::CachedRenderPipelineId,
        )> = None;
        for (i, draw) in meta.draws.iter().enumerate() {
            if view.retained_view_entity.main_entity != MainEntity::from(draw.cam) {
                continue;
            }
            let key = EffectPipelineKey {
                samples: msaa.samples(),
                hdr: view.hdr,
                blend: draw.blend,
                raster_bias: draw.raster_bias,
                raster_slope_bits: draw.raster_slope.to_bits(),
                lit: draw.lit,
                particles: draw.topology == EffectTopology::Particles,
                ground_map: draw.topology == EffectTopology::GroundMap,
                streaks: draw.topology == EffectTopology::Streaks,
            };
            let pipeline = match last_pipe {
                Some((k, id)) if k == key => id,
                _ => {
                    let id = pipelines.specialize(&pipeline_cache, &effect_pipeline, key);
                    last_pipe = Some((key, id));
                    id
                }
            };
            phase.add(Transparent3d {
                // The material path's metric: the sort point's view z plus the rung.
                distance: rangefinder.distance(&draw.anchor) + draw.bias,
                pipeline,
                entity: (Entity::PLACEHOLDER, MainEntity::from(draw.main_entity)),
                draw_function,
                // The draw index, until the prepare walk rewrites it to a merged draw and span.
                batch_range: (i as u32)..(i as u32 + 1),
                extra_index: PhaseItemExtraIndex::None,
                indexed: true,
            });
        }
    }
}

/// What adjacent items must share to merge: pipeline, texture, light buffer, params row and
/// (for GPU-expanded particles) the per-instance vertex-id span (`0..6`, `6..12`, or `0..12`).
type RunKey = (
    bevy::render::render_resource::CachedRenderPipelineId,
    AssetId<Image>,
    Option<BufferId>,
    u32,
    (u32, u32),
    Option<u32>,
);

/// The last frame's `[effect items, merged draws]`, which `FPS_PROBE` prints as `fx=`.
pub static EFFECT_DRAW_STATS: [std::sync::atomic::AtomicU32; 2] = [
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
];

/// After `PhaseSort`: rebase and upload the vertices, then build the index stream in sorted
/// order, merging adjacent compatible items.
fn prepare_effects(
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    draw_functions: Res<DrawFunctions<Transparent3d>>,
    mut meta: ResMut<EffectMeta>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    views: Query<&ExtractedView>,
) {
    let meta = &mut *meta;
    // Subtract the exact value `ViewUniform.world_position` is built from, so the shader's
    // reconstruction matches bitwise; only the upload copy moves.
    let mut cams: HashMap<MainEntity, Vec3> = HashMap::default();
    for view in &views {
        cams.insert(
            view.retained_view_entity.main_entity,
            view.world_from_view.translation(),
        );
    }
    for draw in &meta.draws {
        // Coplanar draws stay absolute: `DECAL_WORLD_CLIP` keys on the same `raster_bias != 0`.
        if draw.raster_bias != 0 {
            continue;
        }
        // So does a draw its producer already wrote camera-relative, and a GPU-expanded one,
        // whose shader subtracts the same `ViewUniform.world_position`.
        if draw.cam_relative
            || matches!(
                draw.topology,
                EffectTopology::Particles | EffectTopology::Streaks
            )
        {
            continue;
        }
        let Some(cam) = cams.get(&MainEntity::from(draw.cam)) else {
            continue;
        };
        let offset = cam.to_array();
        for v in &mut meta.vertices.values_mut()[draw.range.start as usize..draw.range.end as usize]
        {
            v.pos[0] -= offset[0];
            v.pos[1] -= offset[1];
            v.pos[2] -= offset[2];
        }
    }
    if !meta.vertices.is_empty() {
        meta.vertices.write_buffer(&device, &queue);
    }
    if !meta.streaks.is_empty() {
        meta.streaks.write_buffer(&device, &queue);
    }
    // Storage bindings take no empty buffer: an idle frame binds one zeroed row.
    let had_pools = !meta.pools.is_empty();
    let had_particles = !meta.particles.is_empty();
    if !had_pools {
        meta.pools.push(GpuPool::default());
    }
    if !had_particles {
        meta.particles.push(GpuParticle::default());
    }
    if meta.twinkle.is_empty() {
        for chunk in super::quads::twinkle_table().as_chunks::<4>().0 {
            meta.twinkle.push(*chunk);
        }
        meta.twinkle.write_buffer(&device, &queue);
    }
    if had_pools || meta.pools.buffer().is_none() {
        meta.pools.write_buffer(&device, &queue);
    }
    if had_particles || meta.particles.buffer().is_none() {
        meta.particles.write_buffer(&device, &queue);
    }

    // The merge walk, over each live view's sorted items, never the raw phase map (an unswept
    // entry carries a dead frame's indices): a run of items sharing a [`RunKey`] becomes one
    // merged draw, and its opener's `batch_range` is rewritten to `merged .. merged + run_len`.
    let effect_fn = draw_functions.read().id::<DrawEffects>();
    // `$WOW_EFFECT_TRACE`: each surface-decal item's phase index, sort distance and index
    // range, then the frame's totals.
    let trace = effect_trace();
    let mut trace_lines: Vec<String> = Vec::new();
    // Rebuilt when any clipped draw is present (or clearing last frame's clips).
    let clip_rows = meta.build_params(&device, &queue);
    meta.indices.clear();
    meta.particle_order.clear();
    meta.merged.clear();
    let mut n_items = 0u32;
    let mut walked: Vec<bevy::render::view::RetainedViewEntity> = Vec::new();
    for view in &views {
        // Prepass/shadow views share a camera; only the first walk of a phase counts.
        if walked.contains(&view.retained_view_entity) {
            continue;
        }
        walked.push(view.retained_view_entity);
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let mut open: Option<(usize, u32, RunKey)> = None;
        let close = |items: &mut Vec<Transparent3d>,
                     open: &mut Option<(usize, u32, RunKey)>,
                     merged_len: usize| {
            if let Some((item_idx, run_len, _)) = open.take() {
                let m = merged_len as u32 - 1;
                items[item_idx].batch_range = m..m + run_len;
            }
        };
        for i in 0..phase.items.len() {
            let item = &phase.items[i];
            if item.draw_function != effect_fn {
                close(&mut phase.items, &mut open, meta.merged.len());
                continue;
            }
            let (pipeline, draw_idx) = (item.pipeline, item.batch_range.start as usize);
            // `batch_range` is a draw index only while bevy's batcher leaves the item alone, which
            // it does while the main entity owns no mesh; otherwise skip the item, never panic.
            let Some(draw) = meta.draws.get(draw_idx) else {
                close(&mut phase.items, &mut open, meta.merged.len());
                phase.items[i].batch_range = 0..0;
                continue;
            };
            n_items += 1;
            let (run_start, run_end) = match draw.topology {
                EffectTopology::Quads => {
                    let start = meta.indices.len() as u32;
                    let idx_vec = meta.indices.values_mut();
                    let quad_count = (draw.range.end - draw.range.start) as usize / 4;
                    idx_vec.reserve(quad_count * 6);
                    let mut b = draw.range.start;
                    while b < draw.range.end {
                        idx_vec.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
                        b += 4;
                    }
                    (start, idx_vec.len() as u32)
                }
                EffectTopology::Tris | EffectTopology::GroundMap => {
                    let start = meta.indices.len() as u32;
                    let idx_vec = meta.indices.values_mut();
                    idx_vec.extend(draw.range.clone());
                    (start, idx_vec.len() as u32)
                }
                // One u32 per particle in sorted draw order, drawn instanced without an index buffer.
                EffectTopology::Particles => {
                    let start = meta.particle_order.len() as u32;
                    let order_vec = meta.particle_order.values_mut();
                    order_vec.extend(draw.range.clone());
                    (start, order_vec.len() as u32)
                }
                // The drops themselves, in the order they were pushed.
                EffectTopology::Streaks => (draw.range.start, draw.range.end),
            };
            if let (true, Some(lane)) = (trace, decal_lane(draw.bias)) {
                trace_lines.push(format!(
                    "  item {i}: {lane} anchor {:.1?}, dist {:.1}, verts {}, indices \
                     {run_start}..{run_end}, tex {:?}",
                    draw.anchor,
                    item.distance,
                    draw.range.len(),
                    draw.texture,
                ));
            }
            let params_offset = match draw.clip {
                None => meta.params_offsets[draw.fog.slot() as usize],
                // A clipped draw past the row budget degrades to its unclipped row.
                Some(clip) => *clip_rows
                    .get(&(draw.fog.slot(), clip.to_array().map(f32::to_bits)))
                    .unwrap_or(&meta.params_offsets[draw.fog.slot() as usize]),
            };
            let map = (draw.topology == EffectTopology::GroundMap).then_some(draw.map);
            let key: RunKey = (
                pipeline,
                draw.texture,
                draw.light.as_ref().map(|b| b.id()),
                params_offset,
                (draw.particle_verts.start, draw.particle_verts.end),
                map,
            );
            match &mut open {
                // Two runs of drops need not lie side by side in the buffer.
                Some((_, run_len, open_key))
                    if *open_key == key && draw.topology != EffectTopology::Streaks =>
                {
                    meta.merged
                        .last_mut()
                        .expect("open run has a merged record")
                        .index_range
                        .end = run_end;
                    *run_len += 1;
                }
                _ => {
                    close(&mut phase.items, &mut open, meta.merged.len());
                    meta.merged.push(MergedDraw {
                        index_range: run_start..run_end,
                        vert_range: draw.particle_verts.clone(),
                        particles: draw.topology == EffectTopology::Particles,
                        streaks: draw.topology == EffectTopology::Streaks,
                        map,
                        texture: draw.texture,
                        light: draw.light.clone(),
                        params_offset,
                    });
                    open = Some((i, 1, key));
                }
            }
        }
        close(&mut phase.items, &mut open, meta.merged.len());
    }
    EFFECT_DRAW_STATS[0].store(n_items, std::sync::atomic::Ordering::Relaxed);
    EFFECT_DRAW_STATS[1].store(
        meta.merged.len() as u32,
        std::sync::atomic::Ordering::Relaxed,
    );
    if trace {
        info!(
            "effect trace: {} draws, {} merged, {} indices, {} particle instances; shadow items:\n{}",
            meta.draws.len(),
            meta.merged.len(),
            meta.indices.len(),
            meta.particle_order.len(),
            trace_lines.join("\n")
        );
    }
    if !meta.indices.is_empty() {
        meta.indices.write_buffer(&device, &queue);
    }
    let had_order = !meta.particle_order.is_empty();
    if !had_order {
        meta.particle_order.push(0);
    }
    if had_order || meta.particle_order.buffer().is_none() {
        meta.particle_order.write_buffer(&device, &queue);
    }
}

/// Build the view bind group and any missing per-texture groups for this frame's draws.
fn prepare_effect_bind_groups(
    device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<EffectPipeline>,
    view_uniforms: Res<ViewUniforms>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    light: Option<Res<SharedLightBuffer>>,
    mut meta: ResMut<EffectMeta>,
    mut bind_groups: ResMut<EffectBindGroups>,
    mut last_view_buf: Local<Option<BufferId>>,
) {
    let meta = &mut *meta;
    let (Some(view_buf), Some(view_binding)) = (
        view_uniforms.uniforms.buffer(),
        view_uniforms.uniforms.binding(),
    ) else {
        return;
    };
    if *last_view_buf != Some(view_buf.id()) || meta.view_bind_group.is_none() {
        *last_view_buf = Some(view_buf.id());
        meta.view_bind_group = Some(device.create_bind_group(
            "effect_view_bind_group",
            &pipeline_cache.get_bind_group_layout(&pipeline.view_layout),
            &BindGroupEntries::single(view_binding),
        ));
    }
    if let (Some(pools), Some(particles), Some(twinkle), Some(order)) = (
        meta.pools.buffer(),
        meta.particles.buffer(),
        meta.twinkle.buffer(),
        meta.particle_order.buffer(),
    ) {
        let ids = (pools.id(), particles.id(), twinkle.id(), order.id());
        if meta.particle_bind_group_ids != Some(ids) {
            let group = device.create_bind_group(
                "effect_particle_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.particle_layout),
                &BindGroupEntries::sequential((
                    pools.as_entire_binding(),
                    particles.as_entire_binding(),
                    twinkle.as_entire_binding(),
                    order.as_entire_binding(),
                )),
            );
            meta.particle_bind_group = Some(group);
            meta.particle_bind_group_ids = Some(ids);
        }
    }
    let Some(light) = light else { return };
    let Some(params_binding) = meta.params.binding() else {
        return;
    };
    // The cached groups bind into the params buffer: a re-created one invalidates them all.
    if bind_groups.params_buffer != meta.params_buffer {
        bind_groups.images.clear();
        bind_groups.params_buffer = meta.params_buffer;
    }
    meta.maps.prepare_groups(
        &device,
        &pipeline_cache,
        &pipeline,
        &light.0,
        &params_binding,
        meta.params_buffer,
    );
    for draw in &meta.draws {
        let key = (draw.texture, draw.light.as_ref().map(|b| b.id()));
        if bind_groups.images.contains_key(&key) {
            continue;
        }
        // Not on the GPU yet: the draw is skipped this frame.
        let Some(image) = gpu_images.get(draw.texture) else {
            continue;
        };
        if effect_trace() {
            info!(
                "effect bind: new group for tex {:?} ({}x{})",
                draw.texture, image.size.width, image.size.height
            );
        }
        let light_buf = draw.light.as_ref().unwrap_or(&light.0);
        bind_groups.images.insert(
            key,
            device.create_bind_group(
                "effect_image_bind_group",
                &pipeline_cache.get_bind_group_layout(&pipeline.image_layout),
                &BindGroupEntries::sequential((
                    &image.texture_view,
                    &image.sampler,
                    light_buf.as_entire_binding(),
                    params_binding.clone(),
                )),
            ),
        );
    }
}

pub type DrawEffects = (SetItemPipeline, SetEffectViewBindGroup<0>, DrawEffectBatch);

pub struct SetEffectViewBindGroup<const I: usize>;
impl<P: PhaseItem, const I: usize> RenderCommand<P> for SetEffectViewBindGroup<I> {
    type Param = SRes<EffectMeta>;
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        view_uniform: &'w ViewUniformOffset,
        _entity: Option<()>,
        meta: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(view_bind_group) = meta.into_inner().view_bind_group.as_ref() else {
            return RenderCommandResult::Failure("effect view bind group not available");
        };
        pass.set_bind_group(I, view_bind_group, &[view_uniform.offset]);
        RenderCommandResult::Success
    }
}

pub struct DrawEffectBatch;
impl<P: PhaseItem> RenderCommand<P> for DrawEffectBatch {
    type Param = (SRes<EffectMeta>, SRes<EffectBindGroups>);
    type ViewQuery = ();
    type ItemQuery = ();

    #[inline]
    fn render<'w>(
        item: &P,
        _view: (),
        _entity: Option<()>,
        (meta, bind_groups): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let meta = meta.into_inner();
        // `batch_range.start` is the merged-draw index; its length is the renderer's advance.
        let Some(draw) = meta.merged.get(item.batch_range().start as usize) else {
            return RenderCommandResult::Skip;
        };
        if let Some(map) = draw.map {
            let Some([color, height]) = meta.maps.groups(map) else {
                return RenderCommandResult::Skip;
            };
            let (Some(indices), Some(vertices)) = (meta.indices.buffer(), meta.vertices.buffer())
            else {
                return RenderCommandResult::Skip;
            };
            pass.set_bind_group(1, color, &[draw.params_offset]);
            pass.set_bind_group(2, height, &[]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
            pass.draw_indexed(draw.index_range.clone(), 0, 0..1);
            return RenderCommandResult::Success;
        }
        // Image not on the GPU yet: withheld.
        let key = (draw.texture, draw.light.as_ref().map(|b| b.id()));
        let Some(image_bind_group) = bind_groups.into_inner().images.get(&key) else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(1, image_bind_group, &[draw.params_offset]);
        if draw.particles {
            // GPU-expanded: corners from the storage group, instanced over sorted particle ids.
            let Some(group) = meta.particle_bind_group.as_ref() else {
                return RenderCommandResult::Skip;
            };
            if draw.vert_range.is_empty() || draw.index_range.is_empty() {
                return RenderCommandResult::Success;
            }
            pass.set_bind_group(2, group, &[]);
            if effect_trace() {
                info!(
                    "effect draw: merged {} particles verts {:?} instances {:?}",
                    item.batch_range().start,
                    draw.vert_range,
                    draw.index_range
                );
            }
            pass.draw(draw.vert_range.clone(), draw.index_range.clone());
            return RenderCommandResult::Success;
        }
        if draw.streaks {
            let Some(streaks) = meta.streaks.buffer() else {
                return RenderCommandResult::Skip;
            };
            pass.set_vertex_buffer(0, streaks.slice(..));
            pass.draw(0..3, draw.index_range.clone());
            return RenderCommandResult::Success;
        }
        let Some(indices) = meta.indices.buffer() else {
            return RenderCommandResult::Failure("effect lane buffers not available");
        };
        let Some(vertices) = meta.vertices.buffer() else {
            return RenderCommandResult::Failure("effect lane buffers not available");
        };
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
        // `$WOW_EFFECT_TRACE`: what `draw_indexed` actually ran.
        if effect_trace() {
            info!(
                "effect draw: merged {} indices {:?}",
                item.batch_range().start,
                draw.index_range
            );
        }
        pass.draw_indexed(draw.index_range.clone(), 0, 0..1);
        RenderCommandResult::Success
    }
}

/// Registers the render-world half; [`EffectQuads`] and its writers belong to the family plugins.
pub struct EffectLanePlugin;

impl Plugin for EffectLanePlugin {
    fn build(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<EffectMeta>()
            .init_resource::<EffectBindGroups>()
            .init_resource::<SpecializedRenderPipelines<EffectPipeline>>()
            .add_render_command::<Transparent3d, DrawEffects>()
            .add_systems(
                RenderStartup,
                (init_effect_pipeline, super::ground_map::init_pipeline),
            )
            .add_systems(
                ExtractSchedule,
                (extract_effects, swap_effect_streams).chain(),
            )
            .add_systems(
                Render,
                (
                    queue_effects.in_set(RenderSystems::Queue),
                    // After `PhaseSort`: the merge walk needs the final item order.
                    prepare_effects.in_set(RenderSystems::PrepareResources),
                    super::ground_map::draw_ground_maps
                        .in_set(RenderSystems::PrepareBindGroups)
                        .before(prepare_effect_bind_groups),
                    prepare_effect_bind_groups.in_set(RenderSystems::PrepareBindGroups),
                ),
            );
    }
}

/// `$WOW_EFFECT_TRACE`: the lane's per-item, per-bind and per-draw trace, read once.
fn effect_trace() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("WOW_EFFECT_TRACE").is_some())
}

#[cfg(test)]
mod tests {
    use bevy::math::{Mat3, Mat4, Vec3, Vec4};
    use bevy::render::render_resource::{
        BindGroupLayoutDescriptor, CompareFunction, SpecializedRenderPipeline,
    };

    use super::{EffectPipeline, EffectPipelineKey};
    use crate::particles::buffer::{EffectBlend, EffectFog};

    /// The lane has no draw that skips the depth test; the weapon swing trail's state tests depth
    /// and does not write it (`0x7e4e5e`-`0x7e4e67`).
    #[test]
    fn an_alpha_draw_tests_depth_and_does_not_write_it() {
        let layout = || BindGroupLayoutDescriptor::new("test", &[]);
        let pipeline = EffectPipeline {
            view_layout: layout(),
            image_layout: layout(),
            particle_layout: layout(),
            map_layout: layout(),
            shader: Default::default(),
        };
        let state = pipeline
            .specialize(EffectPipelineKey {
                samples: 1,
                hdr: false,
                blend: EffectBlend::Alpha,
                raster_bias: 0,
                raster_slope_bits: 0,
                lit: false,
                particles: false,
                ground_map: false,
                streaks: false,
            })
            .depth_stencil
            .expect("a depth state");
        // Reverse-Z: greater or equal is 12340's less or equal.
        assert_eq!(state.depth_compare, CompareFunction::GreaterEqual);
        assert!(!state.depth_write_enabled);
    }

    /// One constant-bias unit at a `Depth32Float` depth: `2^(e−23)`, the step at its exponent.
    fn bias_unit(depth: f32) -> f32 {
        f32::from_bits(depth.to_bits() + 1) - depth
    }

    /// The world meshes' and `DECAL_WORLD_CLIP`'s route: `clip_from_world × p`.
    fn depth_world(clip_from_world: &Mat4, p: Vec3) -> f32 {
        let c = *clip_from_world * p.extend(1.0);
        c.z / c.w
    }

    /// The cam-relative route: prepare's rebase, then rotation + `clip_from_view`.
    fn depth_cam_relative(
        view_from_world: &Mat4,
        clip_from_view: &Mat4,
        p: Vec3,
        cam: Vec3,
    ) -> f32 {
        let view_pos = Mat3::from_mat4(*view_from_world) * (p - cam);
        let c = *clip_from_view * view_pos.extend(1.0);
        c.z / c.w
    }

    /// At WoW-scale coordinates the cam-relative route misses the world-mesh depth by the order of
    /// a 4096-unit bias up close, while the same matrix matches bitwise: a decal rides its
    /// receiver's matrix.
    #[test]
    fn decal_depth_ties_only_through_the_mesh_matrix() {
        // A floor vertex at Kalimdor-scale coordinates (bevy = (−wow.y, wow.z, −wow.x)).
        let ground = Vec3::new(3807.13, 7.42, 7093.87);
        let clip_from_view =
            Mat4::perspective_infinite_reverse_rh(std::f32::consts::FRAC_PI_4, 16.0 / 9.0, 0.1);
        let dir = Vec3::new(0.35, 0.55, 0.76).normalize();
        let mut worst_route_over_bias = 0.0_f32;
        for step in 0..80 {
            // The zoom sweep: camera 1.5..41 yd out along a fixed off-axis orbit offset.
            let d = 1.5 + step as f32 * 0.5;
            let cam = ground + dir * d;
            // Bevy's own construction (`ExtractedView`), the rounding the mesh shaders see.
            let world_from_view = Mat4::look_at_rh(cam, ground, Vec3::Y).inverse();
            let view_from_world = world_from_view.inverse();
            let clip_from_world = clip_from_view * view_from_world;
            let mesh = depth_world(&clip_from_world, ground);
            let bias = 4096.0 * bias_unit(mesh);
            // Same matrix, same input: bitwise the same depth.
            assert_eq!(depth_world(&clip_from_world, ground), mesh);
            let route =
                (depth_cam_relative(&view_from_world, &clip_from_view, ground, cam) - mesh).abs();
            worst_route_over_bias = worst_route_over_bias.max(route / bias);
        }
        // 0.93× at d = 1.5 on this sweep; the bound leaves headroom for platform rounding.
        assert!(
            worst_route_over_bias > 0.5,
            "cam-relative route divergence stayed far inside the bias \
             (worst {worst_route_over_bias:.2}× across the sweep) — a decal would not need its \
             receiver's matrix"
        );
    }

    /// 12340 draws M2 blend 5 and 6 particles (loader switch `0x833e21`) and ribbons (table
    /// `0xa45570`) as device blends 4 `(DST_COLOR, ZERO)` and 5 `(DST_COLOR, SRC_COLOR)`, with no
    /// depth write: stock `UnstableAffliction_Impact_Chest.m2` emitter 1 and
    /// `ShadowWordDominate_Chest.m2`'s trails, through the conversion the emitter and trail
    /// commits take (`def.blend.into()`) to the pipeline's state.
    #[test]
    fn mod_particles_and_trails_multiply_what_is_behind() {
        use super::blend_state;
        use crate::particles::buffer::EffectBlend;
        use bevy::render::render_resource::{
            BlendComponent, BlendFactor, BlendOperation, BlendState,
        };
        let data = benilla_formats::wow_data_or_skip!();
        let chain = benilla_formats::open_chain(&data).expect("open chain");
        let read = |path: &str| {
            benilla_formats::read_m2(&chain, path).unwrap_or_else(|e| panic!("{path}: {e:#}"))
        };
        let emitter = benilla_formats::parse_m2_particle_emitters(&read(
            "SPELLS\\UnstableAffliction_Impact_Chest.m2",
        ))
        .expect("parse emitters")[1]
            .blend;
        let trail =
            benilla_formats::parse_m2_ribbon_emitters(&read("SPELLS\\ShadowWordDominate_Chest.m2"))
                .expect("parse ribbons")[0]
                .blend;
        let keep_alpha = BlendComponent {
            src_factor: BlendFactor::Zero,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        for (blend, dst_factor) in [(emitter, BlendFactor::Zero), (trail, BlendFactor::Src)] {
            let (state, depth_write, defs) = blend_state(EffectBlend::from(blend));
            assert_eq!(
                state,
                Some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::Dst,
                        dst_factor,
                        operation: BlendOperation::Add,
                    },
                    alpha: keep_alpha,
                }),
                "{blend:?}"
            );
            assert!(!depth_write, "{blend:?} writes no depth");
            assert_eq!(defs, ["BLEND_MOD2X", "EFFECT_MOD_KEY"], "{blend:?}");
        }
    }

    /// The alpha reaches a Mod or Mod2x particle or trail only through the alpha test at 1/255
    /// (`0x81ff88`, `0x873ee0`), `GL_GEQUAL` (`0x69cfa4`): the colour goes out whole, `(rgb, 1)`.
    #[test]
    fn a_mod_particle_reads_alpha_only_in_its_test() {
        let shader = include_str!("../shaders/wow_effect.wgsl").replace('\r', "");
        let at = shader.find("#ifdef EFFECT_MOD_KEY\n").expect("the key");
        let key = &shader[at..at + shader[at..].find("#endif").expect("closed")];
        assert!(
            key.contains("if (c.a < MOD_KEY_REF) {\n        discard;"),
            "{key}"
        );
        let at = shader.find("const MOD_KEY_REF: f32 = ").expect("the ref");
        let value = &shader[at..][..shader[at..].find(';').expect("closed")];
        let value: f32 = value.rsplit(' ').next().unwrap().parse().expect("a float");
        assert!(0.5 / 255.0 < value && value <= 1.0 / 255.0, "{value}");
        let at = shader
            .find("#ifdef BLEND_MOD2X\n    return")
            .expect("the output");
        assert!(shader[at..].starts_with("#ifdef BLEND_MOD2X\n    return vec4<f32>(rgb, 1.0);"));
    }

    /// The blob shadow's shader has its own arm, which lerps from white to the disc by the vertex
    /// alpha alone and adds the inverted ramp, saturated (`0x7e3f43`-`0x7e3f88`).
    #[test]
    fn the_blob_shadow_adds_its_inverted_ramp() {
        let shader = include_str!("../shaders/wow_effect.wgsl");
        for line in [
            "return vec4<f32>(shadow_shade(disc, in.color.r, in.color.a), 1.0);",
            "let ramp = clamp(0.5 * min(x, 12.0 - x), 0.0, 1.0);",
            "return min(mix(vec3<f32>(1.0), disc, alpha) + (1.0 - ramp), vec3<f32>(1.0));",
        ] {
            assert!(shader.contains(line), "wow_effect.wgsl must hold `{line}`");
        }
    }

    /// CPU-baked decal verts and GPU-transformed receiver verts differ by a few ulps of the world
    /// coordinate, which a sloped receiver takes onto its normal as depth. Sized at 3 ulps on the
    /// Stormwind gate ramp across zoom and slope: above an 8192-unit bias, under half of
    /// `Rung::DECAL_RASTER`. One bake path, so one number serves every ground decal.
    #[test]
    fn raised_bias_dominates_the_bake_residual() {
        use crate::sky_order::Rung;
        // The Stormwind gate ramp, wow (−8843.41, 642.68, 95.92) in bevy axes.
        let ground = Vec3::new(-642.68, 95.92, 8843.41);
        let clip_from_view =
            Mat4::perspective_infinite_reverse_rh(std::f32::consts::FRAC_PI_4, 16.0 / 9.0, 0.1);
        let ulp = |v: f32| f32::from_bits(v.to_bits() + 1) - v;
        // 3 ulps per world axis, signs free: the worst normal offset is the absolute sum.
        let worst_normal_offset = |n: Vec3| {
            3.0 * (n.x.abs() * ulp(ground.x)
                + n.y.abs() * ulp(ground.y)
                + n.z.abs() * ulp(ground.z))
        };
        let cam_dir = Vec3::new(0.35, 0.55, 0.76).normalize();
        let mut worst_over_old = 0.0_f32;
        let mut worst_over_retired_ring = 0.0_f32;
        let mut worst_over_new = 0.0_f32;
        // Receiver grades from level street to a steep ramp, tilted along 8 azimuths.
        for slope in [0.0_f32, 0.08, 0.2, 0.35] {
            for az in 0..8 {
                let a = az as f32 * std::f32::consts::FRAC_PI_4;
                let tilt = Vec3::new(a.cos(), 0.0, a.sin());
                let normal = (Vec3::Y - tilt * slope).normalize();
                let delta_n = worst_normal_offset(normal);
                for step in 0..80 {
                    let d = 1.0 + step as f32 * 0.5;
                    let cam = ground + cam_dir * d;
                    let world_from_view = Mat4::look_at_rh(cam, ground, Vec3::Y).inverse();
                    let view_from_world = world_from_view.inverse();
                    let clip_from_world = clip_from_view * view_from_world;
                    let depth = depth_world(&clip_from_world, ground);
                    // The offset's window-depth cost, differenced in f64 to keep f32 noise out.
                    let m = clip_from_world.as_dmat4();
                    let z_at = |p: bevy::math::DVec3| {
                        let c = m * p.extend(1.0);
                        c.z / c.w
                    };
                    let p = ground.as_dvec3();
                    let eps = 0.05;
                    let grad = (z_at(p + normal.as_dvec3() * eps) - z_at(p)).abs() / eps;
                    let conflict = delta_n as f64 * grad;
                    let unit = bias_unit(depth) as f64;
                    worst_over_old = worst_over_old.max((conflict / (4096.0 * unit)) as f32);
                    worst_over_retired_ring =
                        worst_over_retired_ring.max((conflict / (8192.0 * unit)) as f32);
                    worst_over_new =
                        worst_over_new.max((conflict / (Rung::DECAL_RASTER as f64 * unit)) as f32);
                }
            }
        }
        eprintln!(
            "bake residual worst: {worst_over_old:.3}x the old 4096 margin, \
             {worst_over_retired_ring:.3}x the retired 8192 ring bias, \
             {worst_over_new:.3}x Rung::DECAL_RASTER"
        );
        assert!(
            worst_over_old > 0.5,
            "the 3-ulp residual stayed far inside the old 4096 margin \
             (worst {worst_over_old:.2}×) — the resize's premise would be unfounded"
        );
        assert!(
            worst_over_retired_ring > 1.0,
            "the 3-ulp residual fits inside the retired +8192 (worst {worst_over_retired_ring:.2}×) \
             — then the ring and reticle were NOT under-biased and their raise wants re-arguing"
        );
        assert!(
            worst_over_new < 0.5,
            "Rung::DECAL_RASTER leaves under 2× headroom against the 3-ulp residual \
             (worst {worst_over_new:.2}×) — raise it"
        );
    }

    /// A shipped `wow_effect.wgsl` function's parameter names and body.
    fn effect_fn(src: &str, name: &str) -> (Vec<String>, String) {
        let at = src.find(&format!("fn {name}(")).expect("the function");
        let open = at + name.len() + 4;
        let close = open + src[open..].find(')').expect("the parameters");
        let params = src[open..close]
            .split(',')
            .map(|p| p.split(':').next().unwrap().trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        let start = close + src[close..].find("{\n").expect("the body") + 2;
        let body = src[start..start + src[start..].find("\n}").expect("closed")].to_string();
        (params, body)
    }

    /// `text` with each of `names` prefixed `c_`, member accesses left alone.
    fn prefixed(text: &str, names: &[&str]) -> String {
        let mut out = String::new();
        let mut word = String::new();
        let mut prev = ' ';
        let flush = |word: &mut String, out: &mut String, prev: char| {
            if prev != '.' && names.contains(&word.as_str()) {
                out.push_str("c_");
            }
            out.push_str(word);
            word.clear();
        };
        for ch in text.chars() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                if word.is_empty() {
                    prev = out.chars().last().unwrap_or(' ');
                }
                word.push(ch);
            } else {
                flush(&mut word, &mut out, prev);
                out.push(ch);
            }
        }
        flush(&mut word, &mut out, prev);
        out
    }

    /// Whether the shipped `effect_fog` returns `want` (to 1e-6) for one draw's params row at
    /// planar eye-Z `eye_z`, under a scene fog of `span` and `rate`: naga folds both functions'
    /// statements as constants at parse time, `effect_fog`'s call into `fog_curve` bound to the
    /// latter's renamed parameters.
    fn effect_fog_is(row: Vec4, eye_z: f32, span: [f32; 2], rate: f32, want: f32) -> bool {
        let src = include_str!("../shaders/wow_effect.wgsl").replace('\r', "");
        let (outer_params, outer) = effect_fn(&src, "effect_fog");
        assert_eq!(outer_params, ["fog", "eye_z"]);
        let (inner_params, inner) = effect_fn(&src, "fog_curve");
        let call = "    return fog_curve(";
        let (outer, args) = outer
            .split_once(call)
            .expect("effect_fog returns fog_curve");
        let args = args.strip_suffix(");").expect("one call");
        let mut m = format!(
            "const fog = vec4<f32>({:?}, {:?}, {:?}, {:?});\nconst eye_z = {eye_z:?};\n",
            row.x, row.y, row.z, row.w
        );
        m += &outer
            .replace("let ", "const ")
            .replace("wow_light.point_count.z", &format!("{rate:?}"));
        for (name, arg) in inner_params.iter().zip(args.split(", ")) {
            let arg = arg.replace(
                "wow_light.fog_params.xy",
                &format!("vec2<f32>({:?}, {:?})", span[0], span[1]),
            );
            m += &format!("const c_{name} = {arg};\n");
        }
        let locals: Vec<String> = inner
            .lines()
            .filter_map(|l| l.trim().strip_prefix("let "))
            .map(|l| l.split(' ').next().unwrap().to_string())
            .collect();
        let names: Vec<&str> = inner_params
            .iter()
            .chain(&locals)
            .map(String::as_str)
            .collect();
        m += &prefixed(&inner, &names)
            .replace("let ", "const ")
            .replace("return ", "const got = ");
        m += "\n";
        assert!(!m.contains("wow_light"), "a binding left unbound:\n{m}");
        let holds = |test: String| {
            wgpu::naga::front::wgsl::parse_str(&format!("{m}const_assert {test};\n")).is_ok()
        };
        let yes = holds(format!("abs(got - {want:?}) < 1e-6"));
        let no = holds(format!("!(abs(got - {want:?}) < 1e-6)"));
        assert!(yes != no, "not a constant any more:\n{m}");
        yes
    }

    /// An M2 effect fogs by its model's curve, the scene rate included, as `CDiffuse_T1` and
    /// `Color_T1` raise c30's linear factor to c30.z, which the M2 material state sets from the
    /// model's light (`0x81fb10` → `0x873210`, `[light+0xb4]`): every policy the particle, ribbon
    /// and ground-effect families draw with. The drift cloud, drawn with no effect bound
    /// (`0x79ca70`), stays linear, as does any rate at 1 or unset.
    #[test]
    fn an_m2_effect_fogs_by_its_models_rate_and_the_drift_cloud_linearly() {
        use benilla_formats::ParticleBlend;
        let m2 = [
            (
                "a particle or ribbon",
                EffectFog::for_blend(0, ParticleBlend::Alpha),
            ),
            (
                "an additive particle",
                EffectFog::for_blend(0, ParticleBlend::Add),
            ),
            (
                "an opaque particle",
                EffectFog::for_blend(0, ParticleBlend::Opaque),
            ),
            ("a ground effect", EffectFog::from_model_policy(0)),
            ("an additive ground effect", EffectFog::from_model_policy(1)),
            ("a Mod ground effect", EffectFog::from_model_policy(2)),
            ("a Mod2x ground effect", EffectFog::from_model_policy(3)),
        ];
        // 200 yd into a 100..300 yd fog: linear 0.5.
        let (span, z) = ([100.0, 300.0], 200.0);
        for (what, fog) in m2 {
            assert_eq!(EffectFog::ALL[fog.slot() as usize], fog, "{what}: its row");
            let row = fog.params_row();
            assert!(row.x > 0.5, "{what}: fogged");
            for (rate, want) in [(2.0, 0.25), (0.5, 0.5_f32.sqrt()), (1.0, 0.5), (0.0, 0.5)] {
                assert!(
                    effect_fog_is(row, z, span, rate, want),
                    "{what} at rate {rate}: not {want}"
                );
            }
            // The curve clamps before it raises: wholly fogged past the end, clear before the start.
            assert!(
                effect_fog_is(row, 350.0, span, 2.0, 0.0),
                "{what}: past the end"
            );
            assert!(
                effect_fog_is(row, 50.0, span, 2.0, 1.0),
                "{what}: before the start"
            );
        }
        let drift = EffectFog::FixedScene;
        assert_eq!(EffectFog::ALL[drift.slot() as usize], drift);
        assert_eq!(
            drift.params_row().x,
            EffectFog::Scene.params_row().x,
            "the scene colour"
        );
        for rate in [2.0, 0.5, 1.0] {
            assert!(
                effect_fog_is(drift.params_row(), z, span, rate, 0.5),
                "drift at {rate}"
            );
        }
    }

    /// Every vertex stage reads the shared light and the per-draw params for the fog factors, so
    /// group 1 shows them to the vertex stage as well as the fragment's: a binding the layout
    /// hides from a stage that reads it fails the pipeline.
    #[test]
    fn the_effect_vertex_stage_sees_the_light_and_the_params() {
        use bevy::render::render_resource::ShaderStages;
        let layout = super::effect_image_layout();
        let src = include_str!("../shaders/wow_effect.wgsl").replace('\r', "");
        for (binding, name) in [(2, "wow_light"), (3, "wow_params")] {
            let entry = layout
                .entries
                .iter()
                .find(|e| e.binding == binding)
                .expect("the binding");
            assert!(
                entry
                    .visibility
                    .contains(ShaderStages::VERTEX | ShaderStages::FRAGMENT),
                "{name}: {:?}",
                entry.visibility
            );
            assert!(src.contains(&format!("@group(1) @binding({binding}) var")));
            assert!(src.contains(&format!("{name}: ")));
        }
        assert!(src.contains("out.fog = vertex_fog(wow_params.fog, out.view_z);"));
        // The texture and its sampler stay the fragment's.
        for binding in [0, 1] {
            let entry = layout
                .entries
                .iter()
                .find(|e| e.binding == binding)
                .unwrap();
            assert_eq!(entry.visibility, ShaderStages::FRAGMENT);
        }
    }

    /// Both of the lane's fogged fragments, the plain one and the ground map's, take the draw's
    /// curve, and neither keeps a factor of its own: the scene fog's factor is the vertex stage's
    /// `effect_fog` (`vertex_fog`'s x), rain's its `rain_fog` (y), each interpolated.
    #[test]
    fn every_effect_fragment_fogs_through_the_draws_curve() {
        let src = include_str!("../shaders/wow_effect.wgsl").replace('\r', "");
        let vertex_fog = &src[src.find("fn vertex_fog(").expect("vertex_fog")..];
        assert!(vertex_fog.starts_with(
            "fn vertex_fog(fog: vec4<f32>, eye_z: f32) -> vec2<f32> {\n    \
             return vec2<f32>(effect_fog(fog, eye_z), rain_fog(fog, eye_z));\n}"
        ));
        let fragment = &src[src.find("fn fragment(").expect("the fragment")..];
        let map = &fragment[fragment
            .find("#ifdef EFFECT_GROUND_MAP")
            .expect("the map path")..];
        let map = &map[..map.find("#else").expect("its end")];
        let call = "let factor = in.fog.x;";
        assert_eq!(map.matches(call).count(), 1, "the ground map's fog");
        assert_eq!(fragment.matches(call).count(), 2, "the plain path's fog");
        // Rain's forced fog, over its own span, takes the other factor.
        assert_eq!(fragment.matches("let factor = ").count(), 3);
        assert_eq!(fragment.matches("let factor = in.fog.y;").count(), 1);
        for curve in ["effect_fog(", "rain_fog(", "fog_curve(", "- in.view_z"] {
            assert!(
                !fragment.contains(curve),
                "the fragment fogs by `{curve}` again"
            );
        }
    }
}
