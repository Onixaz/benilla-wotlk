//! The render-world half of the retained pass: extraction of the published set, per-region GPU
//! assembly against the shared texture pool, the pipelines, and the draw node before the main
//! opaque pass. Texture dims and formats exist only here (BLP images are `RENDER_WORLD`-only), so
//! a region draws once every member's `GpuImage` is resident.

use bevy::camera::primitives::Aabb;
use bevy::ecs::query::QueryItem;
use bevy::image::Image;
use bevy::mesh::VertexBufferLayout;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::mesh::allocator::MeshAllocator;
use bevy::render::mesh::RenderMesh;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_graph::{
    NodeRunError, RenderGraphContext, RenderGraphExt, RenderLabel, ViewNode, ViewNodeRunner,
};
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, texture_2d_array, uniform_buffer, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::view::{
    ExtractedView, Msaa, ViewDepthTexture, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms,
};
use bevy::render::{Render, RenderSystems};
use bevy::shader::ShaderDefVal;
use std::ops::Range;

use bevy::core_pipeline::core_3d::graph::{Core3d, Node3d};
use bevy::core_pipeline::core_3d::{AlphaMask3d, Opaque3d, Transparent3d, CORE_3D_DEPTH_FORMAT};
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_phase::{
    TrackedRenderPass, ViewBinnedRenderPhases, ViewSortedRenderPhases,
};

/// One baked item's draw facts, in bake order: the vertex word's low bits index its record.
#[derive(Clone)]
pub(crate) struct GxItemDraw {
    pub index_range: Range<u32>,
    pub texture: Option<AssetId<Image>>,
    pub cutout: bool,
    pub two_sided: bool,
    #[allow(dead_code)] // bake-side bookkeeping; the node draws by index range alone
    pub vertex_range: Range<u32>,
    /// The selection key (a WMO group or a prop referrer set); `None` on cell items.
    pub group: Option<u16>,
    /// The authored batch order (the coplanar-MOBA clip-z nudge; 0 on cell items).
    pub order: u16,
    /// The MOMT SIDN night-glow colour (gamma bytes; zero on cell items).
    pub sidn: [u8; 3],
    /// The MOHD ambient of a WMO item under the unified law (MOHD `0x2`).
    pub unified: Option<[u8; 3]>,
    /// Record column w bits 1..=13: an interior prop's probe slot, a WMO item's group-lamp slot
    /// ([`crate::lighting::group_lamps`]); 0 elsewhere.
    pub slot: u16,
    /// The class the item enters the shadow maps as: a WMO group's only when the group is exterior
    /// (`MOGP & 0x48`, `0x7bc890`), a cell or prop item unless its batch never casts
    /// ([`benilla_formats::ShadowCast`]).
    pub casts: Option<Scenery>,
}

/// One baked cell or region, published by the main-world flush.
#[derive(Clone)]
pub(crate) struct GxCellDraw {
    pub mesh: Handle<Mesh>,
    /// The recentring origin: shader world = vertex + origin.
    pub origin: Vec3,
    /// Mesh-local bound (recentred); world bound = origin + this.
    pub aabb: Aabb,
    pub draws: Vec<GxItemDraw>,
    /// The exile kill bitmap, bit i dropping item i; all-zero on regions.
    pub killed: Vec<u64>,
    /// Bumped on every bitmap change; the render side re-syncs the kill column on a new one.
    pub killed_rev: u32,
    /// Mesh-local bounds per selection key (group or referrer set) for the cull; empty on cells.
    pub groups: Vec<(u16, Aabb)>,
    /// A prop region's distinct referrer sets, indexed like `groups`.
    pub sets: Vec<std::sync::Arc<[u16]>>,
}

/// Marks the world camera, the one view the pass draws into, so no portrait-booth view gets
/// world cells.
#[derive(Component, Clone, Copy, Default, ExtractComponent)]
pub(crate) struct StaticGxView;

/// Mark the world camera, again whenever it respawns.
fn mark_world_camera(
    mut commands: Commands,
    cam: Query<Entity, (With<crate::view::WorldCamera>, Without<StaticGxView>)>,
) {
    for e in &cam {
        commands.entity(e).insert(StaticGxView);
    }
}

/// One entry of the doodad-phase draw list: ADT-doodad cells and WMO-prop regions are one phase
/// in the 1.12 order (the M2 scene, after the WMOs), so they sort near-first together.
#[derive(Clone, PartialEq)]
pub(crate) enum GxDoodadVis {
    Cell((i32, i32)),
    Prop(Entity, GxSel),
}

/// One region's verdicts this frame, indexed by group (WMO) or referrer set (props).
#[derive(Clone, Default, PartialEq)]
pub(crate) struct GxSel {
    /// Drawn this frame: PVS ∧ frustum ∧ farclip ∧ the exterior window gate.
    pub drawn: Vec<bool>,
    /// On the interior fog lane: the client's per-group, from the portal flood
    /// ([`crate::wmo_portal::GroupPvs::interior_fog`]).
    pub fog: Vec<bool>,
}

/// The published half the render world clones each frame. Regions sit behind `Arc`, so the clones
/// are refcount bumps and the kill scan, the one writer, copies a region on write.
#[derive(Clone, Default, Resource, ExtractResource)]
pub(crate) struct GxWorld {
    pub cells: HashMap<(i32, i32), std::sync::Arc<GxCellDraw>>,
    /// This frame's doodad-phase draw list, near-first across cells and prop regions.
    pub visible: Vec<GxDoodadVis>,
    pub wmos: HashMap<Entity, std::sync::Arc<GxCellDraw>>,
    /// The prop regions, keyed like `wmos` but apart, so a prop arrival never re-bakes a building.
    pub props: HashMap<Entity, std::sync::Arc<GxCellDraw>>,
    /// This frame's per-group admission per WMO region; the node draws only admitted runs.
    pub visible_wmos: Vec<(Entity, GxSel)>,
    /// The active `farclip` in yards, for choosing wall-free opaque pipelines (`GX_FAR_WALL`).
    pub farclip: f32,
}

use super::pool::GxTexturePool;
use crate::ext_shadow::Scenery;

/// Record column w, bit 14: the item's interior fog lane, read by `static_gx.wgsl`. Bit 0 is the
/// kill bit and bits 1..=13 the probe slot (a WMO item: its group-lamp slot).
pub(crate) const RECORD_FOG_BIT: u32 = 1 << 14;

/// A record's column w but its fog bit ([`RECORD_FOG_BIT`]): the kill bit, then an interior prop's
/// probe slot or a WMO item's group-lamp slot in bits 1..=13, which `static_gx.wgsl` reads back.
pub(crate) fn record_flags(kill: u32, slot: u16) -> u32 {
    kill | (u32::from(slot) << 1)
}

/// One coalesced draw run of adjacent live items sharing bind-group slot, pipeline bucket and
/// selection key; a killed item is never in one.
struct GxRun {
    /// Index into the region's `bind_groups`, not a pool class.
    slot: usize,
    cutout: bool,
    two_sided: bool,
    index_range: Range<u32>,
    /// The run's selection key; `None` for a cell run, which always draws.
    group: Option<u16>,
    /// The items enter the shadow maps ([`GxItemDraw::casts`]).
    casts: Option<Scenery>,
}

/// A region's assembled GPU state, cached until its bake (mesh handle) changes.
struct GxCellGpu {
    mesh: AssetId<Mesh>,
    /// One bind group per pool class the region's items touch: (pool class, bind group).
    bind_groups: Vec<(u16, BindGroup)>,
    record_table: Buffer,
    #[allow(dead_code)] // held alive for the bind groups that reference it
    cell_uniform: Buffer,
    /// Per item, its index into `bind_groups`, kept for kill-driven run rebuilds.
    item_slot: Vec<u16>,
    runs: Vec<GxRun>,
    /// CPU copy of the record table, which the kill and fog syncs rewrite and re-upload.
    records: Vec<[u32; 4]>,
    killed_applied: u32,
    /// The [`GxSel::fog`] the records were last written from; empty until the first sync.
    fog_applied: Vec<bool>,
    /// The pool slots this region's items hold, one entry per textured item, given back when
    /// the region leaves the cache.
    held: Vec<(u16, u16)>,
}

#[derive(Resource, Default)]
struct GxGpuCache {
    cells: HashMap<(i32, i32), GxCellGpu>,
    wmos: HashMap<Entity, GxCellGpu>,
    props: HashMap<Entity, GxCellGpu>,
}

impl GxGpuCache {
    /// Drop the entries `keep` rejects, giving their pool slots back.
    fn retain(
        &mut self,
        pool: &mut GxTexturePool,
        mut keep: impl FnMut(GxRegion, &GxCellGpu) -> bool,
    ) {
        let mut release = |kept: bool, gpu: &GxCellGpu| {
            if !kept {
                gpu.held.iter().for_each(|&s| pool.release(s));
            }
            kept
        };
        self.cells
            .retain(|&c, gpu| release(keep(GxRegion::Cell(c), gpu), gpu));
        self.wmos
            .retain(|&e, gpu| release(keep(GxRegion::Wmo(e), gpu), gpu));
        self.props
            .retain(|&e, gpu| release(keep(GxRegion::Prop(e), gpu), gpu));
    }
}

/// A cached region's key, for [`GxGpuCache::retain`].
#[derive(Clone, Copy)]
enum GxRegion {
    Cell((i32, i32)),
    Wmo(Entity),
    Prop(Entity),
}

#[derive(Resource)]
struct GxPipelines {
    view_layout: BindGroupLayoutDescriptor,
    cell_layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    sampler_clamp: Sampler,
    /// The texture-policy generation the samplers were built at.
    policy_generation: u32,
    /// Keyed `(cutout, two_sided, far_wall)`, re-specialized if the world view's (samples, format)
    /// changes. Opaque runs wholly inside `farclip` use `far_wall = false` (no `discard`, keeping
    /// tile-GPU hidden-surface removal).
    pipelines: HashMap<(bool, bool, bool), CachedRenderPipelineId>,
    specialized_for: Option<(u32, TextureFormat)>,
    /// The shadow-map caster pass's group 0, the cascade's view uniform alone.
    shadow_view_layout: BindGroupLayoutDescriptor,
    /// The caster pipelines, keyed by cutout; queued once, since a depth map has no view key.
    shadow_pipelines: HashMap<bool, CachedRenderPipelineId>,
}

fn init_pipelines(mut commands: Commands, render_device: Res<RenderDevice>) {
    // Bevy's mesh view numbering for the view, the lights and the directional shadow maps, which
    // the shadow-map receive (`wow_shadow.wgsl`) reads as on the entity path.
    let view_layout = BindGroupLayoutDescriptor::new(
        "static_gx_view_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::VERTEX_FRAGMENT,
            (
                (0, uniform_buffer::<ViewUniform>(true)),
                (1, uniform_buffer::<bevy::pbr::GpuLights>(true)),
                (5, texture_2d_array(TextureSampleType::Depth)),
                (6, sampler(SamplerBindingType::Comparison)),
                (32, storage_buffer_read_only_sized(false, None)),
            ),
        ),
    );
    let cell_layout = BindGroupLayoutDescriptor::new(
        "static_gx_cell_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (
                // origin (xyz) + pad
                uniform_buffer_sized(false, Some(std::num::NonZero::new(16).unwrap())),
                // the per-item record table
                storage_buffer_read_only_sized(false, None),
                texture_2d_array(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let shadow_view_layout = BindGroupLayoutDescriptor::new(
        "static_gx_shadow_view_layout",
        &BindGroupLayoutEntries::single(
            ShaderStages::VERTEX_FRAGMENT,
            uniform_buffer::<ViewUniform>(true),
        ),
    );
    let (sampler, sampler_clamp) = policy_samplers(&render_device);
    commands.insert_resource(GxPipelines {
        view_layout,
        cell_layout,
        sampler,
        sampler_clamp,
        policy_generation: benilla_assets::tex_filter_generation(),
        pipelines: HashMap::default(),
        specialized_for: None,
        shadow_view_layout,
        shadow_pipelines: HashMap::default(),
    });
}

/// Repeat and clamp samplers, picked by the vertex word's wrap bits since a shared array has no
/// per-layer address mode, under the live texture policy (`benilla_assets::tex_filter`). A
/// mixed-wrap batch takes the repeat sampler and the shader clamps its clamped axis a half texel
/// in; the reference clamps that axis in the sampler.
fn policy_samplers(render_device: &RenderDevice) -> (Sampler, Sampler) {
    let filter = benilla_assets::tex_filter();
    let make = |label: &'static str, mode: AddressMode| {
        render_device.create_sampler(&SamplerDescriptor {
            label: Some(label),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            mipmap_filter: filter.gpu_mipmap_filter(),
            address_mode_u: mode,
            address_mode_v: mode,
            anisotropy_clamp: filter.anisotropy_clamp(),
            lod_min_clamp: filter.lod_min_clamp(),
            ..Default::default()
        })
    };
    (
        make("static_gx_repeat", AddressMode::Repeat),
        make("static_gx_clamp", AddressMode::ClampToEdge),
    )
}

/// The world view's pipeline-key inputs.
type GxViewKey = (
    &'static ExtractedView,
    &'static Msaa,
    &'static ViewTarget,
    &'static StaticGxView,
);

/// The bake's interleaved vertex layout, in the attribute-id order Bevy interleaves by: position,
/// normal, uv, colour, then the word and anchor (988_101, 988_102). Keep in sync with `bake_cell`
/// and `static_gx.wgsl`.
fn vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        array_stride: 64,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![
            VertexAttribute {
                format: VertexFormat::Float32x3,
                offset: 0,
                shader_location: 0,
            },
            VertexAttribute {
                format: VertexFormat::Float32x3,
                offset: 12,
                shader_location: 1,
            },
            VertexAttribute {
                format: VertexFormat::Float32x2,
                offset: 24,
                shader_location: 2,
            },
            VertexAttribute {
                format: VertexFormat::Float32x4,
                offset: 32,
                shader_location: 5,
            },
            VertexAttribute {
                format: VertexFormat::Uint32,
                offset: 48,
                shader_location: 3,
            },
            VertexAttribute {
                format: VertexFormat::Float32x3,
                offset: 52,
                shader_location: 4,
            },
        ],
    }
}

/// Specialize the four pipelines for the world view, and assemble visible regions' GPU state.
fn prepare_static_gx(
    gx: Res<GxWorld>,
    mut cache: ResMut<GxGpuCache>,
    mut pool: ResMut<GxTexturePool>,
    mut pipes: ResMut<GxPipelines>,
    pipeline_cache: Res<PipelineCache>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    asset_server: Res<AssetServer>,
    images: Res<RenderAssets<GpuImage>>,
    views: Query<GxViewKey>,
) {
    let _t = super::gx_perf_guard(3);
    // A texture-policy move: new samplers, and every cached region rebuilds its bind groups on
    // demand as it is next drawn.
    let generation = benilla_assets::tex_filter_generation();
    if pipes.policy_generation != generation {
        pipes.policy_generation = generation;
        (pipes.sampler, pipes.sampler_clamp) = policy_samplers(&render_device);
        cache.retain(&mut pool, |_, _| false);
    }
    let Some((view, msaa, _, _)) = views.iter().next() else {
        return;
    };
    let format = if view.hdr {
        ViewTarget::TEXTURE_FORMAT_HDR
    } else {
        TextureFormat::bevy_default()
    };
    let key = (msaa.samples(), format);
    if pipes.specialized_for != Some(key) {
        let shader: Handle<Shader> =
            asset_server.load("embedded://benilla_world/shaders/static_gx.wgsl");
        pipes.pipelines.clear();
        for cutout in [false, true] {
            for two_sided in [false, true] {
                // Cutout already discards, so only opaque needs the wall-free HSR variant.
                let far_walls: &[bool] = if cutout { &[true] } else { &[false, true] };
                for &far_wall in far_walls {
                    // The mesh view types' array sizes, which the shadow-map receive's lights take.
                    let mut defs = vec![
                        ShaderDefVal::UInt(
                            "MAX_DIRECTIONAL_LIGHTS".into(),
                            bevy::pbr::MAX_DIRECTIONAL_LIGHTS as u32,
                        ),
                        ShaderDefVal::UInt(
                            "MAX_CASCADES_PER_LIGHT".into(),
                            bevy::pbr::MAX_CASCADES_PER_LIGHT as u32,
                        ),
                    ];
                    if cutout {
                        defs.push(ShaderDefVal::from("GX_CUTOUT"));
                    }
                    if far_wall {
                        defs.push(ShaderDefVal::from("GX_FAR_WALL"));
                    }
                    let id = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
                        label: Some(
                            format!(
                                "static_gx c{} t{} f{}",
                                u8::from(cutout),
                                u8::from(two_sided),
                                u8::from(far_wall)
                            )
                            .into(),
                        ),
                        layout: vec![pipes.view_layout.clone(), pipes.cell_layout.clone()],
                        vertex: VertexState {
                            shader: shader.clone(),
                            shader_defs: defs.clone(),
                            entry_point: Some("vertex".into()),
                            buffers: vec![vertex_layout()],
                        },
                        fragment: Some(FragmentState {
                            shader: shader.clone(),
                            shader_defs: defs,
                            entry_point: Some("fragment".into()),
                            targets: vec![Some(ColorTargetState {
                                format,
                                blend: None,
                                write_mask: ColorWrites::ALL,
                            })],
                        }),
                        primitive: PrimitiveState {
                            cull_mode: (!two_sided).then_some(Face::Back),
                            ..Default::default()
                        },
                        depth_stencil: Some(DepthStencilState {
                            format: CORE_3D_DEPTH_FORMAT,
                            depth_write_enabled: true,
                            depth_compare: CompareFunction::GreaterEqual,
                            stencil: StencilState::default(),
                            bias: DepthBiasState::default(),
                        }),
                        multisample: MultisampleState {
                            count: msaa.samples(),
                            ..Default::default()
                        },
                        ..default()
                    });
                    pipes.pipelines.insert((cutout, two_sided, far_wall), id);
                }
            }
        }
        pipes.specialized_for = Some(key);
    }
    if pipes.shadow_pipelines.is_empty() {
        let shader: Handle<Shader> =
            asset_server.load("embedded://benilla_world/shaders/static_gx.wgsl");
        for cutout in [false, true] {
            let id = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some(format!("static_gx shadow c{}", u8::from(cutout)).into()),
                layout: vec![pipes.shadow_view_layout.clone(), pipes.cell_layout.clone()],
                vertex: VertexState {
                    shader: shader.clone(),
                    shader_defs: vec![],
                    entry_point: Some("vertex_shadow".into()),
                    buffers: vec![vertex_layout()],
                },
                fragment: cutout.then(|| FragmentState {
                    shader: shader.clone(),
                    shader_defs: vec![],
                    entry_point: Some("fragment_shadow".into()),
                    targets: vec![],
                }),
                // The reference renders its casters unculled (`0x7bbc50`).
                primitive: PrimitiveState::default(),
                depth_stencil: Some(DepthStencilState {
                    format: CORE_3D_DEPTH_FORMAT,
                    depth_write_enabled: true,
                    depth_compare: CompareFunction::GreaterEqual,
                    stencil: StencilState::default(),
                    bias: DepthBiasState::default(),
                }),
                multisample: MultisampleState::default(),
                ..default()
            });
            pipes.shadow_pipelines.insert(cutout, id);
        }
    }

    // Every published map empty is a map change (`StaticGx::clear`): reset the pool and cache.
    if gx.cells.is_empty() && gx.wmos.is_empty() && gx.props.is_empty() {
        if !pool.is_empty() {
            *pool = GxTexturePool::default();
        }
        cache.cells.clear();
        cache.wmos.clear();
        cache.props.clear();
        return;
    }

    // Drop cache entries whose region vanished or re-baked, giving their pool slots back.
    cache.retain(&mut pool, |region, gpu| {
        let draw = match region {
            GxRegion::Cell(c) => gx.cells.get(&c),
            GxRegion::Wmo(e) => gx.wmos.get(&e),
            GxRegion::Prop(e) => gx.props.get(&e),
        };
        draw.is_some_and(|d| d.mesh.id() == gpu.mesh)
    });

    for vis in &gx.visible {
        match vis {
            GxDoodadVis::Cell(cell) => {
                if cache.cells.contains_key(cell) {
                    continue;
                }
                let Some(draw) = gx.cells.get(cell) else {
                    continue;
                };
                if let Some(gpu) = assemble_region(
                    draw,
                    &mut pool,
                    &pipes,
                    &pipeline_cache,
                    &render_device,
                    &render_queue,
                    &images,
                ) {
                    cache.cells.insert(*cell, gpu);
                }
            }
            GxDoodadVis::Prop(entity, _) => {
                if cache.props.contains_key(entity) {
                    continue;
                }
                let Some(draw) = gx.props.get(entity) else {
                    continue;
                };
                if let Some(gpu) = assemble_region(
                    draw,
                    &mut pool,
                    &pipes,
                    &pipeline_cache,
                    &render_device,
                    &render_queue,
                    &images,
                ) {
                    cache.props.insert(*entity, gpu);
                }
            }
        }
    }
    for (entity, _) in &gx.visible_wmos {
        if cache.wmos.contains_key(entity) {
            continue;
        }
        let Some(draw) = gx.wmos.get(entity) else {
            continue;
        };
        if let Some(gpu) = assemble_region(
            draw,
            &mut pool,
            &pipes,
            &pipeline_cache,
            &render_device,
            &render_queue,
            &images,
        ) {
            cache.wmos.insert(*entity, gpu);
        }
    }
    pool.drain_pending(&render_device, &render_queue);
    if super::gx_perf_enabled() {
        let (used, free) = pool.layer_census();
        super::GX_LAYERS[0].store(used, std::sync::atomic::Ordering::Relaxed);
        super::GX_LAYERS[1].store(free, std::sync::atomic::Ordering::Relaxed);
    }

    // The kill-bit sync: on a new bitmap revision, rewrite the kill column, re-upload and rebuild
    // the runs. A cell that changed out of view syncs on re-entry.
    for vis in &gx.visible {
        let (Some(gpu), Some(draw)) = (match vis {
            GxDoodadVis::Cell(cell) => (cache.cells.get_mut(cell), gx.cells.get(cell)),
            GxDoodadVis::Prop(entity, _) => (cache.props.get_mut(entity), gx.props.get(entity)),
        }) else {
            continue;
        };
        if gpu.killed_applied == draw.killed_rev {
            continue;
        }
        for (i, rec) in gpu.records.iter_mut().enumerate() {
            // Column w also carries the probe slot and fog bit: rewrite bit 0 alone.
            rec[3] = (rec[3] & !1) | kill_bit(&draw.killed, i);
        }
        render_queue.write_buffer(&gpu.record_table, 0, bytemuck::cast_slice(&gpu.records));
        gpu.runs = build_runs(&draw.draws, &gpu.item_slot, &draw.killed);
        gpu.killed_applied = draw.killed_rev;
    }

    // The interior-fog sync: the client's per-group picks a WMO group's and its props' fog triple
    // per frame; rewritten only when the verdict moves, runs untouched.
    let sync_fog = |gpu: &mut GxCellGpu, draw: &GxCellDraw, sel: &GxSel| {
        if gpu.fog_applied == sel.fog {
            return;
        }
        for (rec, item) in gpu.records.iter_mut().zip(&draw.draws) {
            let on = item
                .group
                .is_some_and(|g| sel.fog.get(usize::from(g)).copied().unwrap_or(false));
            rec[3] = (rec[3] & !RECORD_FOG_BIT) | (u32::from(on) * RECORD_FOG_BIT);
        }
        render_queue.write_buffer(&gpu.record_table, 0, bytemuck::cast_slice(&gpu.records));
        gpu.fog_applied.clone_from(&sel.fog);
    };
    for (entity, sel) in &gx.visible_wmos {
        if let (Some(gpu), Some(draw)) = (cache.wmos.get_mut(entity), gx.wmos.get(entity)) {
            sync_fog(gpu, draw, sel);
        }
    }
    for vis in &gx.visible {
        let GxDoodadVis::Prop(entity, sel) = vis else {
            continue; // cell items are never on the interior lane
        };
        if let (Some(gpu), Some(draw)) = (cache.props.get_mut(entity), gx.props.get(entity)) {
            sync_fog(gpu, draw, sel);
        }
    }
}

/// Assemble one region's GPU state against the shared pool; `None`, and undrawn this frame, while
/// any member texture is not resident (the slots it took are given back).
fn assemble_region(
    draw: &GxCellDraw,
    pool: &mut GxTexturePool,
    pipes: &GxPipelines,
    pipeline_cache: &PipelineCache,
    render_device: &RenderDevice,
    render_queue: &RenderQueue,
    images: &RenderAssets<GpuImage>,
) -> Option<GxCellGpu> {
    // Each item's pool slot, deduped by texture id; untextured items take the white class.
    let mut white: Option<u16> = None;
    let mut item_class_layer: Vec<(u16, u16)> = Vec::with_capacity(draw.draws.len());
    let mut held: Vec<(u16, u16)> = Vec::new();
    for item in &draw.draws {
        item_class_layer.push(match item.texture {
            Some(tex) => {
                // A texture not yet resident gives back what this attempt took; the next
                // frame's attempt takes it again.
                let Some(g) = images.get(tex) else {
                    held.iter().for_each(|&s| pool.release(s));
                    return None;
                };
                let slot = pool.assign(tex, &g.texture, render_device);
                held.push(slot);
                slot
            }
            None => {
                let w = *white.get_or_insert_with(|| pool.white(render_device, render_queue));
                (w, 0)
            }
        });
    }
    // The per-item record table, indexed by the word's low bits: [layer | batch-order nudge << 16,
    // MOHD ambient | unified << 24, SIDN, flags]. Flags: bit 0 the kill bit, re-synced by revision
    // (hence COPY_DST); bits 1..=13 the probe slot, 13 bits being `MAX_PROP_PROBES` exactly, or a
    // WMO item's group-lamp slot (`MAX_LAMP_SLOTS`, the same 13 bits).
    let records: Vec<[u32; 4]> = draw
        .draws
        .iter()
        .enumerate()
        .map(|(i, item)| {
            [
                u32::from(item_class_layer[i].1) | (u32::from(item.order) << 16),
                item.unified.map_or(0, |c| {
                    u32::from(c[0]) | (u32::from(c[1]) << 8) | (u32::from(c[2]) << 16) | 1 << 24
                }),
                u32::from(item.sidn[0])
                    | (u32::from(item.sidn[1]) << 8)
                    | (u32::from(item.sidn[2]) << 16),
                record_flags(kill_bit(&draw.killed, i), item.slot),
            ]
        })
        .collect();
    let record_table = render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("static_gx_records"),
        contents: bytemuck::cast_slice(&records),
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
    });
    let cell_uniform = render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("static_gx_cell"),
        contents: bytemuck::cast_slice(&[draw.origin.x, draw.origin.y, draw.origin.z, 0.0f32]),
        usage: BufferUsages::UNIFORM,
    });
    // One bind group per distinct pool class the region touches.
    let cell_layout = pipeline_cache.get_bind_group_layout(&pipes.cell_layout);
    let mut bind_groups: Vec<(u16, BindGroup)> = Vec::new();
    let mut item_slot: Vec<u16> = Vec::with_capacity(draw.draws.len());
    for &(class, _) in &item_class_layer {
        let slot = match bind_groups.iter().position(|(c, _)| *c == class) {
            Some(s) => s,
            None => {
                let bg = render_device.create_bind_group(
                    "static_gx_cell",
                    &cell_layout,
                    &BindGroupEntries::sequential((
                        cell_uniform.as_entire_binding(),
                        record_table.as_entire_binding(),
                        pool.view(class),
                        &pipes.sampler,
                        &pipes.sampler_clamp,
                    )),
                );
                bind_groups.push((class, bg));
                bind_groups.len() - 1
            }
        };
        item_slot.push(u16::try_from(slot).expect("gx region under u16 slots"));
    }
    let runs = build_runs(&draw.draws, &item_slot, &draw.killed);
    Some(GxCellGpu {
        mesh: draw.mesh.id(),
        bind_groups,
        record_table,
        cell_uniform,
        item_slot,
        runs,
        records,
        killed_applied: draw.killed_rev,
        // Empty, so the first fog sync always writes.
        fog_applied: Vec::new(),
        held,
    })
}

/// Coalesce adjacent live items sharing (slot, bucket, group) into draw runs; a killed item is
/// skipped, so a fully gone cell submits nothing.
fn build_runs(draws: &[GxItemDraw], item_slot: &[u16], killed: &[u64]) -> Vec<GxRun> {
    let mut runs: Vec<GxRun> = Vec::new();
    for (i, item) in draws.iter().enumerate() {
        if kill_bit(killed, i) != 0 {
            continue;
        }
        let slot = usize::from(item_slot[i]);
        match runs.last_mut() {
            Some(r)
                if r.slot == slot
                    && r.cutout == item.cutout
                    && r.two_sided == item.two_sided
                    && r.group == item.group
                    && r.casts == item.casts
                    && r.index_range.end == item.index_range.start =>
            {
                r.index_range.end = item.index_range.end;
            }
            _ => runs.push(GxRun {
                slot,
                cutout: item.cutout,
                two_sided: item.two_sided,
                index_range: item.index_range.clone(),
                group: item.group,
                casts: item.casts,
            }),
        }
    }
    runs
}

/// Record-table column 3: item `i`'s exile kill bit from the published bitmap.
fn kill_bit(killed: &[u64], i: usize) -> u32 {
    u32::from(
        killed
            .get(i / 64)
            .is_some_and(|w| w & (1u64 << (i % 64)) != 0),
    )
}

/// The caster pass's group 0: the view uniform buffer, offset per cascade.
#[derive(Resource)]
struct GxShadowViewBind(BindGroup);

/// Group 0: bevy's view uniform, the world view's lights and directional shadow maps, and the
/// `wow_shared_light` storage every material binds.
#[derive(Resource)]
struct GxViewBind(BindGroup);

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn prepare_view_bind(
    mut commands: Commands,
    pipes: Res<GxPipelines>,
    pipeline_cache: Res<PipelineCache>,
    render_device: Res<RenderDevice>,
    view_uniforms: Res<ViewUniforms>,
    light_meta: Res<bevy::pbr::LightMeta>,
    shadow_samplers: Res<bevy::pbr::ShadowSamplers>,
    views: Query<&bevy::pbr::ViewShadowBindings, With<StaticGxView>>,
    light: Option<Res<crate::lighting::SharedLightBuffer>>,
    mut last_ids: Local<Option<(BufferId, BufferId, TextureViewId, BufferId)>>,
) {
    let (
        Some(view_buf),
        Some(lights_buf),
        Some(view_binding),
        Some(lights_binding),
        Some(light),
        Some(shadows),
    ) = (
        view_uniforms.uniforms.buffer(),
        light_meta.view_gpu_lights.buffer(),
        view_uniforms.uniforms.binding(),
        light_meta.view_gpu_lights.binding(),
        light,
        views.iter().next(),
    )
    else {
        return;
    };
    let ids = (
        view_buf.id(),
        lights_buf.id(),
        shadows.directional_light_depth_texture_view.id(),
        light.0.id(),
    );
    if *last_ids == Some(ids) {
        return;
    }
    *last_ids = Some(ids);
    commands.insert_resource(GxShadowViewBind(render_device.create_bind_group(
        "static_gx_shadow_view",
        &pipeline_cache.get_bind_group_layout(&pipes.shadow_view_layout),
        &BindGroupEntries::single(view_binding.clone()),
    )));
    let layout = pipeline_cache.get_bind_group_layout(&pipes.view_layout);
    commands.insert_resource(GxViewBind(render_device.create_bind_group(
        "static_gx_view",
        &layout,
        &BindGroupEntries::with_indices((
            (0, view_binding),
            (1, lights_binding),
            (5, &shadows.directional_light_depth_texture_view),
            (6, &shadow_samplers.directional_light_comparison_sampler),
            (32, light.0.as_entire_binding()),
        )),
    )));
}

/// Whether a depth readback (`WOW_DEPTH`) needs `MainOpaquePass` to store depth and leave
/// `MainTransparentPass` separate so `DepthReadbackNode` can sit between them.
fn keep_depth_pass_split() -> bool {
    static KEEP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KEEP.get_or_init(|| std::env::var_os("WOW_DEPTH").is_some())
}

/// Draw the retained static-world geometry into an already-open 3D render pass.
fn draw_static_gx<'w>(
    pass: &mut TrackedRenderPass<'w>,
    extracted_view: &ExtractedView,
    view_offset: &ViewUniformOffset,
    lights_offset: &bevy::pbr::ViewLightsUniformOffset,
    world: &'w World,
) {
    let _t = super::gx_perf_guard(4);
    let Some(gx) = world.get_resource::<GxWorld>() else {
        return;
    };
    if gx.visible.is_empty() && gx.visible_wmos.is_empty() {
        return;
    }
    let cache = world.resource::<GxGpuCache>();
    let pipes = world.resource::<GxPipelines>();
    let pipeline_cache = world.resource::<PipelineCache>();
    let Some(view_bind) = world.get_resource::<GxViewBind>() else {
        return;
    };
    let meshes = world.resource::<RenderAssets<RenderMesh>>();
    let allocator = world.resource::<MeshAllocator>();
    // WMO regions first, then the doodad phase near-first, the 1.12 client's WMO-then-doodad
    // drain order. Cells draw whole; a region draws only its admitted runs.
    let mut resolved: Vec<(&GxCellGpu, &GxCellDraw, Option<&GxSel>)> = Vec::new();
    for (entity, sel) in &gx.visible_wmos {
        if let (Some(gpu), Some(draw)) = (cache.wmos.get(entity), gx.wmos.get(entity)) {
            resolved.push((gpu, draw, Some(sel)));
        }
    }
    for vis in &gx.visible {
        match vis {
            GxDoodadVis::Cell(cell) => {
                if let (Some(gpu), Some(draw)) = (cache.cells.get(cell), gx.cells.get(cell)) {
                    resolved.push((gpu, draw, None));
                }
            }
            GxDoodadVis::Prop(entity, sel) => {
                if let (Some(gpu), Some(draw)) = (cache.props.get(entity), gx.props.get(entity)) {
                    resolved.push((gpu, draw, Some(sel)));
                }
            }
        }
    }
    if resolved.is_empty() {
        return;
    }
    // All six pipelines or none: a region drawing only its opaque half would flash its
    // cutout content off for a frame. Indexed by `(cutout << 2) | (two_sided << 1) | far_wall`.
    let pipe_slot = |cutout: bool, two_sided: bool, far_wall: bool| -> usize {
        (usize::from(cutout) << 2) | (usize::from(two_sided) << 1) | usize::from(far_wall)
    };
    let mut ready: [Option<&RenderPipeline>; 8] = [None; 8];
    for (&(cutout, two_sided, far_wall), id) in &pipes.pipelines {
        match pipeline_cache.get_render_pipeline(*id) {
            Some(p) => ready[pipe_slot(cutout, two_sided, far_wall)] = Some(p),
            None => return,
        }
    }
    let cam_pos = extracted_view.world_from_view.translation();
    let cam_fwd = Vec3::from(extracted_view.world_from_view.forward());
    // Rigid geometry never skins past its AABB; a 1 yd slack covers f32 rounding.
    let wall_limit = gx.farclip - 1.0;
    let inside_far_wall = |origin: Vec3, aabb: &Aabb| -> bool {
        if gx.farclip <= 0.0 {
            return true;
        }
        let center = origin + Vec3::from(aabb.center);
        let radius = Vec3::from(aabb.half_extents).length();
        (center - cam_pos).dot(cam_fwd) + radius <= wall_limit
    };
    pass.set_bind_group(0, &view_bind.0, &[view_offset.offset, lights_offset.offset]);
    let mut group_inside: Vec<bool> = Vec::new();
    for (gpu, draw, sel) in &resolved {
        let Some(mesh) = meshes.get(draw.mesh.id()) else {
            continue;
        };
        let (Some(vslice), Some(islice)) = (
            allocator.mesh_vertex_slice(&draw.mesh.id()),
            allocator.mesh_index_slice(&draw.mesh.id()),
        ) else {
            continue;
        };
        let index_format = match &mesh.buffer_info {
            bevy::render::mesh::RenderMeshBufferInfo::Indexed { index_format, .. } => *index_format,
            bevy::render::mesh::RenderMeshBufferInfo::NonIndexed => continue,
        };
        let region_inside = inside_far_wall(draw.origin, &draw.aabb);
        group_inside.clear();
        if !region_inside && !draw.groups.is_empty() {
            for &(g, aabb) in &draw.groups {
                let idx = usize::from(g);
                if group_inside.len() <= idx {
                    group_inside.resize(idx + 1, false);
                }
                group_inside[idx] = inside_far_wall(draw.origin, &aabb);
            }
        }
        pass.set_vertex_buffer(0, vslice.buffer.slice(..));
        pass.set_index_buffer(islice.buffer.slice(..), index_format);
        for run in &gpu.runs {
            // A region's run draws only if its selection key is admitted; a cell run always.
            if let (Some(sel), Some(group)) = (sel, run.group) {
                if !sel.drawn.get(usize::from(group)).copied().unwrap_or(false) {
                    continue;
                }
            }
            let run_inside = region_inside
                || run
                    .group
                    .is_some_and(|g| group_inside.get(usize::from(g)).copied().unwrap_or(false));
            let far_wall = run.cutout || !run_inside;
            let Some(pipe) = ready[pipe_slot(run.cutout, run.two_sided, far_wall)] else {
                continue;
            };
            pass.set_render_pipeline(pipe);
            pass.set_bind_group(1, &gpu.bind_groups[run.slot].1, &[]);
            pass.draw_indexed(
                (islice.range.start + run.index_range.start)
                    ..(islice.range.start + run.index_range.end),
                i32::try_from(vslice.range.start).unwrap_or(0),
                0..1,
            );
        }
    }
}

/// Replaces `Node3d::MainOpaquePass`: runs `static_gx`, `Opaque3d`, `AlphaMask3d` and (unless
/// `WOW_DEPTH` needs the split) `Transparent3d` in one render pass, eliminating tile-memory
/// store/load flushes and letting MSAA resolve directly from tile memory with `StoreOp::Discard`.
#[derive(Default)]
struct MergedMainOpaque3dNode;

impl ViewNode for MergedMainOpaque3dNode {
    type ViewQuery = (
        &'static ExtractedCamera,
        &'static ExtractedView,
        &'static ViewTarget,
        &'static ViewDepthTexture,
        Option<&'static ViewUniformOffset>,
        Option<&'static bevy::pbr::ViewLightsUniformOffset>,
        Option<&'static StaticGxView>,
    );

    fn run<'w>(
        &self,
        graph: &mut RenderGraphContext,
        render_context: &mut RenderContext<'w>,
        (camera, extracted_view, target, depth, view_offset, lights_offset, static_gx_view): QueryItem<
            'w,
            '_,
            Self::ViewQuery,
        >,
        world: &'w World,
    ) -> Result<(), NodeRunError> {
        let view_entity = graph.view_entity();
        let keep_depth = keep_depth_pass_split();
        let opaque_phase = world
            .get_resource::<ViewBinnedRenderPhases<Opaque3d>>()
            .and_then(|p| p.get(&extracted_view.retained_view_entity));
        let alpha_mask_phase = world
            .get_resource::<ViewBinnedRenderPhases<AlphaMask3d>>()
            .and_then(|p| p.get(&extracted_view.retained_view_entity));
        let transparent_phase = (!keep_depth)
            .then(|| {
                world
                    .get_resource::<ViewSortedRenderPhases<Transparent3d>>()
                    .and_then(|p| p.get(&extracted_view.retained_view_entity))
            })
            .flatten();

        let mut color_attachment = target.get_color_attachment();
        // When Transparent3d runs in this same pass, no later pass reads the MSAA colour or depth
        // textures: discard both so tile GPUs resolve straight from on-chip memory without DRAM
        // writeback.
        if !keep_depth && color_attachment.resolve_target.is_some() {
            color_attachment.ops.store = StoreOp::Discard;
        }
        let depth_attachment = depth.get_attachment(if keep_depth {
            StoreOp::Store
        } else {
            StoreOp::Discard
        });

        let diagnostics = render_context.diagnostic_recorder();
        let mut pass = render_context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("main_opaque_pass_3d"),
            color_attachments: &[Some(color_attachment)],
            depth_stencil_attachment: Some(depth_attachment),
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        let span = diagnostics.pass_span(&mut pass, "main_opaque_pass_3d");
        if let Some(viewport) = camera.viewport.as_ref() {
            pass.set_camera_viewport(viewport);
        }
        if static_gx_view.is_some() {
            if let (Some(vo), Some(lo)) = (view_offset, lights_offset) {
                draw_static_gx(&mut pass, extracted_view, vo, lo, world);
            }
        }
        if let Some(phase) = opaque_phase {
            if !phase.is_empty() {
                if let Err(err) = phase.render(&mut pass, world, view_entity) {
                    error!("Error encountered while rendering the opaque phase {err:?}");
                }
            }
        }
        if let Some(phase) = alpha_mask_phase {
            if !phase.is_empty() {
                if let Err(err) = phase.render(&mut pass, world, view_entity) {
                    error!("Error encountered while rendering the alpha mask phase {err:?}");
                }
            }
        }
        if let Some(phase) = transparent_phase {
            if !phase.items.is_empty() {
                if let Err(err) = phase.render(&mut pass, world, view_entity) {
                    error!("Error encountered while rendering the transparent phase {err:?}");
                }
            }
        }
        span.end(&mut pass);
        Ok(())
    }
}

/// Replaces `Node3d::MainTransparentPass`: a no-op when `MergedMainOpaque3dNode` already drew
/// `Transparent3d`; runs it normally when `WOW_DEPTH` keeps the passes split.
#[derive(Default)]
struct MergedMainTransparent3dNode;

impl ViewNode for MergedMainTransparent3dNode {
    type ViewQuery = (
        &'static ExtractedCamera,
        &'static ExtractedView,
        &'static ViewTarget,
        &'static ViewDepthTexture,
    );

    fn run<'w>(
        &self,
        graph: &mut RenderGraphContext,
        render_context: &mut RenderContext<'w>,
        (camera, extracted_view, target, depth): QueryItem<'w, '_, Self::ViewQuery>,
        world: &'w World,
    ) -> Result<(), NodeRunError> {
        if !keep_depth_pass_split() {
            return Ok(());
        }
        let Some(transparent_phase) = world
            .get_resource::<ViewSortedRenderPhases<Transparent3d>>()
            .and_then(|p| p.get(&extracted_view.retained_view_entity))
        else {
            return Ok(());
        };
        if transparent_phase.items.is_empty() {
            return Ok(());
        }
        let view_entity = graph.view_entity();
        let diagnostics = render_context.diagnostic_recorder();
        let mut pass = render_context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("main_transparent_pass_3d"),
            color_attachments: &[Some(target.get_color_attachment())],
            depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        let span = diagnostics.pass_span(&mut pass, "main_transparent_pass_3d");
        if let Some(viewport) = camera.viewport.as_ref() {
            pass.set_camera_viewport(viewport);
        }
        if let Err(err) = transparent_phase.render(&mut pass, world, view_entity) {
            error!("Error encountered while rendering the transparent phase {err:?}");
        }
        span.end(&mut pass);
        Ok(())
    }
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, RenderLabel)]
struct StaticGxShadowLabel;

/// The retained statics into each shadow-map cascade of the world view, after bevy's own casters
/// and onto their depth, as the reference's map-object gather (`0x7bc890`): per region, then per
/// group or prop set, against the cascade's cull frustum, an exterior group's runs only.
#[derive(Default)]
struct StaticGxShadowNode;

impl ViewNode for StaticGxShadowNode {
    type ViewQuery = (&'static bevy::pbr::ViewLightEntities, &'static StaticGxView);

    fn run<'w>(
        &self,
        _graph: &mut RenderGraphContext,
        render_context: &mut RenderContext<'w>,
        (lights, _marker): QueryItem<'w, '_, Self::ViewQuery>,
        world: &'w World,
    ) -> Result<(), NodeRunError> {
        // Statics cast only past mode 2, whose outdoor light carries the bands beside the dynamic map
        // (`ext_shadow`, `0x7bb9d0`); modes 1 and 2 are two maps of units.
        if lights.lights.len() < 4 {
            return Ok(());
        }
        let gx = world.resource::<GxWorld>();
        let cache = world.resource::<GxGpuCache>();
        let pipes = world.resource::<GxPipelines>();
        let pipeline_cache = world.resource::<PipelineCache>();
        let plan = world
            .get_resource::<crate::ext_shadow::ShadowPlan>()
            .copied()
            .unwrap_or_default();
        let Some(view_bind) = world.get_resource::<GxShadowViewBind>() else {
            return Ok(());
        };
        let pipeline = |cutout: bool| {
            pipes
                .shadow_pipelines
                .get(&cutout)
                .and_then(|id| pipeline_cache.get_render_pipeline(*id))
        };
        let (Some(opaque), Some(cutout)) = (pipeline(false), pipeline(true)) else {
            return Ok(());
        };
        let meshes = world.resource::<RenderAssets<RenderMesh>>();
        let allocator = world.resource::<MeshAllocator>();
        let regions: Vec<(&GxCellGpu, &GxCellDraw)> = gx
            .cells
            .iter()
            .filter_map(|(k, d)| cache.cells.get(k).map(|g| (g, d.as_ref())))
            .chain(
                gx.wmos
                    .iter()
                    .filter_map(|(k, d)| cache.wmos.get(k).map(|g| (g, d.as_ref()))),
            )
            .chain(
                gx.props
                    .iter()
                    .filter_map(|(k, d)| cache.props.get(k).map(|g| (g, d.as_ref()))),
            )
            .collect();
        // Each cascade's full map, the box the next band out leaves to it at mode 5.
        let mut maps: [Option<Mat4>; 4] = [None; 4];
        for &light_view in &lights.lights {
            if let (Some(bevy::pbr::LightEntity::Directional { cascade_index, .. }), Some(v)) = (
                world.get::<bevy::pbr::LightEntity>(light_view),
                world.get::<ExtractedView>(light_view),
            ) {
                if let Some(slot) = maps.get_mut(*cascade_index) {
                    *slot = v.clip_from_world;
                }
            }
        }
        // Per selection key, drawn into this cascade: scratch reused across regions.
        let mut keys: Vec<bool> = Vec::new();
        for &light_view in &lights.lights {
            let (Some(shadow_view), Some(extracted), Some(offset)) = (
                world.get::<bevy::pbr::ShadowView>(light_view),
                world.get::<ExtractedView>(light_view),
                world.get::<ViewUniformOffset>(light_view),
            ) else {
                continue;
            };
            let cascade = match world.get::<bevy::pbr::LightEntity>(light_view) {
                // The indoor map takes units alone.
                Some(bevy::pbr::LightEntity::Directional { light_entity, .. })
                    if world
                        .get::<crate::ext_shadow::IndoorMap>(*light_entity)
                        .is_some() =>
                {
                    continue
                }
                Some(bevy::pbr::LightEntity::Directional { cascade_index, .. }) => *cascade_index,
                _ => continue,
            };
            // A held band keeps last frame's map (`ext_shadow::ShadowPlan`).
            if !plan.draws(cascade) {
                continue;
            }
            // The cull frustum: the map narrowed to the camera (`ext_shadow`), its near plane
            // pushed out, as a caster nearer the sun than the map's eye still casts.
            let frustum = match world.get::<bevy::camera::primitives::Frustum>(light_view) {
                Some(f) => *f,
                None => match extracted.clip_from_world {
                    Some(m) => bevy::camera::primitives::Frustum::from_clip_from_world(&m),
                    None => continue,
                },
            };
            let inner = plan
                .exclude_inner
                .then(|| cascade.checked_sub(1).and_then(|i| maps[i]))
                .flatten();
            let mut pass = render_context.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("static_gx_shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(
                    shadow_view.depth_attachment.get_attachment(StoreOp::Store),
                ),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_bind_group(0, &view_bind.0, &[offset.offset]);
            for (gpu, draw) in &regions {
                let at = bevy::math::Affine3A::from_translation(draw.origin);
                let wanted = |aabb: &Aabb| {
                    frustum.intersects_obb(aabb, &at, false, true)
                        && !inner.is_some_and(|m| {
                            crate::ext_shadow::inside_map(
                                &m,
                                draw.origin + Vec3::from(aabb.center),
                                aabb.half_extents.into(),
                            )
                        })
                };
                if !wanted(&draw.aabb) {
                    continue;
                }
                keys.clear();
                for (key, aabb) in &draw.groups {
                    let k = usize::from(*key);
                    if keys.len() <= k {
                        keys.resize(k + 1, false);
                    }
                    keys[k] = wanted(aabb);
                }
                let drawn = |run: &GxRun| {
                    run.casts.is_some_and(|s| plan.takes_scenery(cascade, s))
                        && run
                            .group
                            .is_none_or(|g| keys.get(usize::from(g)).copied().unwrap_or(true))
                };
                if !gpu.runs.iter().any(drawn) {
                    continue;
                }
                let Some(mesh) = meshes.get(draw.mesh.id()) else {
                    continue;
                };
                let (Some(vslice), Some(islice)) = (
                    allocator.mesh_vertex_slice(&draw.mesh.id()),
                    allocator.mesh_index_slice(&draw.mesh.id()),
                ) else {
                    continue;
                };
                let bevy::render::mesh::RenderMeshBufferInfo::Indexed { index_format, .. } =
                    &mesh.buffer_info
                else {
                    continue;
                };
                pass.set_vertex_buffer(0, vslice.buffer.slice(..));
                pass.set_index_buffer(islice.buffer.slice(..), *index_format);
                let base_vertex = i32::try_from(vslice.range.start).unwrap_or(0);
                // Opaque shadow casters only read cell_uniform and record_table (shared by every
                // bind group in this region), so contiguous opaque runs coalesce across texture
                // slots and culling modes into one draw call.
                let mut pending_opaque: Option<Range<u32>> = None;
                for run in gpu.runs.iter().filter(|r| drawn(r)) {
                    if !run.cutout {
                        match pending_opaque.as_mut() {
                            Some(r) if r.end == run.index_range.start => {
                                r.end = run.index_range.end;
                            }
                            _ => {
                                if let Some(range) = pending_opaque.replace(run.index_range.clone())
                                {
                                    pass.set_render_pipeline(opaque);
                                    pass.set_bind_group(1, &gpu.bind_groups[0].1, &[]);
                                    pass.draw_indexed(
                                        (islice.range.start + range.start)
                                            ..(islice.range.start + range.end),
                                        base_vertex,
                                        0..1,
                                    );
                                }
                            }
                        }
                        continue;
                    }
                    if let Some(range) = pending_opaque.take() {
                        pass.set_render_pipeline(opaque);
                        pass.set_bind_group(1, &gpu.bind_groups[0].1, &[]);
                        pass.draw_indexed(
                            (islice.range.start + range.start)..(islice.range.start + range.end),
                            base_vertex,
                            0..1,
                        );
                    }
                    pass.set_render_pipeline(cutout);
                    pass.set_bind_group(1, &gpu.bind_groups[run.slot].1, &[]);
                    pass.draw_indexed(
                        (islice.range.start + run.index_range.start)
                            ..(islice.range.start + run.index_range.end),
                        base_vertex,
                        0..1,
                    );
                }
                if let Some(range) = pending_opaque.take() {
                    pass.set_render_pipeline(opaque);
                    pass.set_bind_group(1, &gpu.bind_groups[0].1, &[]);
                    pass.draw_indexed(
                        (islice.range.start + range.start)..(islice.range.start + range.end),
                        base_vertex,
                        0..1,
                    );
                }
            }
        }
        Ok(())
    }
}

/// Wire the render half (called by the plugin only when armed).
pub(super) fn build(app: &mut App) {
    // The shader registers in `crate::shaders`: `embedded_asset!` prefixes by the calling file.
    // `publish_gx_world` mirrors `StaticGx`'s published half into this resource for extraction.
    app.add_plugins((
        ExtractResourcePlugin::<GxWorld>::default(),
        ExtractComponentPlugin::<StaticGxView>::default(),
    ));
    app.init_resource::<GxWorld>();
    app.add_systems(
        PostUpdate,
        // The render's camera (`0x4f8ea0`).
        mark_world_camera.in_set(crate::schedule::WorldWork::Render),
    );
    let Some(render_app) = app.get_sub_app_mut(bevy::render::RenderApp) else {
        return;
    };
    render_app
        .init_resource::<GxGpuCache>()
        .init_resource::<GxTexturePool>()
        .add_systems(bevy::render::RenderStartup, init_pipelines)
        .add_systems(
            Render,
            (
                prepare_static_gx.in_set(RenderSystems::PrepareResources),
                prepare_view_bind.in_set(RenderSystems::PrepareBindGroups),
            ),
        )
        .add_render_graph_node::<ViewNodeRunner<StaticGxShadowNode>>(Core3d, StaticGxShadowLabel)
        .add_render_graph_edges(
            Core3d,
            (
                bevy::pbr::graph::NodePbr::LateShadowPass,
                StaticGxShadowLabel,
                Node3d::StartMainPass,
            ),
        )
        // Replace Bevy's opaque and transparent 3D nodes so static_gx, Opaque3d, AlphaMask3d and
        // Transparent3d share one render pass with no tile-memory flush between them.
        .add_render_graph_node::<ViewNodeRunner<MergedMainOpaque3dNode>>(
            Core3d,
            Node3d::MainOpaquePass,
        )
        .add_render_graph_node::<ViewNodeRunner<MergedMainTransparent3dNode>>(
            Core3d,
            Node3d::MainTransparentPass,
        );
}

/// Copy the collector's published half into the extractable resource.
pub(super) fn publish_gx_world(gx: Res<super::StaticGx>, mut out: ResMut<GxWorld>) {
    let _t = super::gx_perf_guard(2);
    // Write only what changed: a write through `ResMut` marks the resource changed, which costs a
    // full clone at extract. The maps hold `Arc`s, so identity is pointer identity.
    fn same_arcs<K: std::hash::Hash + Eq>(
        a: &HashMap<K, std::sync::Arc<GxCellDraw>>,
        b: &HashMap<K, std::sync::Arc<GxCellDraw>>,
    ) -> bool {
        a.len() == b.len()
            && a.iter()
                .all(|(k, v)| b.get(k).is_some_and(|w| std::sync::Arc::ptr_eq(v, w)))
    }
    let w = &gx.world;
    if !same_arcs(&out.cells, &w.cells) {
        out.cells.clone_from(&w.cells);
    }
    if out.visible != w.visible {
        out.visible.clone_from(&w.visible);
    }
    if !same_arcs(&out.wmos, &w.wmos) {
        out.wmos.clone_from(&w.wmos);
    }
    if !same_arcs(&out.props, &w.props) {
        out.props.clone_from(&w.props);
    }
    if out.visible_wmos != w.visible_wmos {
        out.visible_wmos.clone_from(&w.visible_wmos);
    }
    if out.farclip != w.farclip {
        out.farclip = w.farclip;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(index_range: Range<u32>, cutout: bool) -> GxItemDraw {
        GxItemDraw {
            index_range,
            texture: None,
            cutout,
            two_sided: false,
            vertex_range: 0..0,
            group: None,
            order: 0,
            sidn: [0; 3],
            unified: None,
            slot: 0,
            casts: Some(Scenery::Still),
        }
    }

    #[test]
    fn runs_fuse_live_items_and_split_at_kills() {
        let draws = vec![
            item(0..3, false),
            item(3..6, false),
            item(6..9, false),
            item(9..12, true), // bucket change
            item(12..15, true),
        ];
        let slots = vec![0, 0, 0, 0, 1]; // the last item binds another pool class
        let runs = build_runs(&draws, &slots, &[]);
        assert_eq!(runs.len(), 3, "opaque span fused; cutout split by slot");
        assert_eq!(runs[0].index_range, 0..9);
        assert_eq!(runs[1].index_range, 9..12);
        assert!(runs[1].cutout);
        assert_eq!(runs[2].slot, 1);
        // Kill the middle opaque item: the fused run splits around it.
        let runs = build_runs(&draws, &slots, &[0b010u64]);
        assert_eq!(runs.len(), 4);
        assert_eq!(runs[0].index_range, 0..3);
        assert_eq!(runs[1].index_range, 6..9);
        // Kill everything: nothing is submitted.
        assert!(build_runs(&draws, &slots, &[0b11111u64]).is_empty());
    }

    /// An interior WMO group's items run apart from the exterior ones, so the caster pass can
    /// leave them out (`MOGP & 0x48`, `0x7bc890`).
    #[test]
    fn interior_items_run_apart_and_cast_nothing() {
        let mut inner = item(3..6, false);
        inner.casts = None;
        let draws = vec![item(0..3, false), inner, item(6..9, false)];
        let runs = build_runs(&draws, &[0, 0, 0], &[]);
        let casts: Vec<bool> = runs.iter().map(|r| r.casts.is_some()).collect();
        assert_eq!(casts, [true, false, true]);
        // So does scenery that moves, which modes 3 and 4 put in another map.
        let mut moving = item(3..6, false);
        moving.casts = Some(Scenery::Moving);
        let draws = vec![item(0..3, false), moving, item(6..9, false)];
        assert_eq!(build_runs(&draws, &[0, 0, 0], &[]).len(), 3);
    }
}
