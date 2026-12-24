//! Ground maps, the render half: each cluster of overlapping additive ground quads
//! ([`super::buffer::GroundMapDraw`], bucketed by `ground_fx`) is summed top-down into one small
//! float texture before the main pass, and the effect lane lays that over the terrain in one draw.
//! Death and Decay stacks some 23 sheets 12 yd across, each a full-screen blend to whoever stands
//! in it; their glow is a 32-texel texture, which the map holds with texels to spare.

use std::ops::Range;

use bevy::mesh::VertexBufferLayout;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{sampler, texture_2d};
use bevy::render::render_resource::{
    AddressMode, BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
    BindingResource, BlendComponent, BlendFactor, BlendOperation, BlendState, Buffer, BufferId,
    BufferUsages, CachedRenderPipelineId, ColorTargetState, ColorWrites, CommandEncoderDescriptor,
    Extent3d, FilterMode, FragmentState, LoadOp, Operations, PipelineCache, RawBufferVec,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler,
    SamplerBindingType, SamplerDescriptor, ShaderStages, StoreOp, TextureDescriptor,
    TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
    TextureViewDescriptor, VertexFormat, VertexState, VertexStepMode,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;

use super::buffer::{GroundMapDraw, MapVertex, MAP_TEXELS};
use super::render::{EffectMeta, EffectPipeline};

/// The light and params buffers.
type GroupKey = (BufferId, Option<BufferId>);

/// One map's targets, and what the final draw binds them by.
struct MapTarget {
    /// `(Σ rgb·a, Σ a)`.
    sum: TextureView,
    /// `Σ a·(height, slab)`.
    slab: TextureView,
    /// The effect lane's groups 1 and 2, and the light and params buffers they were built with.
    groups: Option<([BindGroup; 2], GroupKey)>,
    /// Filled this frame.
    drawn: bool,
}

/// The frame's ground maps and the targets kept for them.
pub(super) struct GroundMaps {
    draws: Vec<GroundMapDraw>,
    verts: RawBufferVec<MapVertex>,
    targets: Vec<MapTarget>,
    sampler: Option<Sampler>,
}

impl Default for GroundMaps {
    fn default() -> Self {
        Self {
            draws: Vec::new(),
            verts: RawBufferVec::new(BufferUsages::VERTEX),
            targets: Vec::new(),
            sampler: None,
        }
    }
}

impl GroundMaps {
    /// Take the frame's maps by swap, as the effect streams are.
    pub(super) fn fill(&mut self, maps: &mut Vec<GroundMapDraw>, verts: &mut Vec<MapVertex>) {
        self.draws.clear();
        std::mem::swap(&mut self.draws, maps);
        self.verts.clear();
        std::mem::swap(self.verts.values_mut(), verts);
    }

    /// The bind groups that lay map `map` down; `None` when it was not filled this frame.
    pub(super) fn groups(&self, map: u32) -> Option<&[BindGroup; 2]> {
        let target = self.targets.get(map as usize).filter(|t| t.drawn)?;
        target.groups.as_ref().map(|(groups, _)| groups)
    }

    /// Bind each filled map in the texture's place, under the lane's light and params.
    pub(super) fn prepare_groups(
        &mut self,
        device: &RenderDevice,
        cache: &PipelineCache,
        lane: &EffectPipeline,
        light: &Buffer,
        params: &BindingResource,
        params_id: Option<BufferId>,
    ) {
        let Some(sampler) = &self.sampler else { return };
        let key = (light.id(), params_id);
        for target in self.targets.iter_mut().filter(|t| t.drawn) {
            if target.groups.as_ref().is_some_and(|(_, k)| *k == key) {
                continue;
            }
            let sum = device.create_bind_group(
                "effect_ground_map_bind_group",
                &cache.get_bind_group_layout(&lane.image_layout),
                &BindGroupEntries::sequential((
                    &target.sum,
                    sampler,
                    light.as_entire_binding(),
                    params.clone(),
                )),
            );
            let slab = device.create_bind_group(
                "effect_ground_map_slab_bind_group",
                &cache.get_bind_group_layout(&lane.map_layout),
                &BindGroupEntries::single(&target.slab),
            );
            target.groups = Some(([sum, slab], key));
        }
    }
}

/// The pipeline that fills a map.
#[derive(Resource)]
pub(super) struct GroundMapPipeline {
    layout: BindGroupLayoutDescriptor,
    id: CachedRenderPipelineId,
}

pub(super) fn init_pipeline(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "ground_map_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let shader = asset_server.load("embedded://benilla_world/shaders/ground_map.wgsl");
    let add = BlendComponent {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    };
    let target = |format| {
        Some(ColorTargetState {
            format,
            blend: Some(BlendState {
                color: add,
                alpha: add,
            }),
            write_mask: ColorWrites::ALL,
        })
    };
    let id = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("ground_map_pipeline".into()),
        layout: vec![layout.clone()],
        vertex: VertexState {
            shader: shader.clone(),
            buffers: vec![VertexBufferLayout::from_vertex_formats(
                VertexStepMode::Vertex,
                vec![
                    VertexFormat::Float32x2,
                    VertexFormat::Float32x2,
                    VertexFormat::Float32x4,
                    VertexFormat::Float32x2,
                ],
            )],
            ..default()
        },
        fragment: Some(FragmentState {
            shader,
            targets: vec![
                target(TextureFormat::Rgba16Float),
                target(TextureFormat::Rg16Float),
            ],
            ..default()
        }),
        ..default()
    });
    commands.insert_resource(GroundMapPipeline { layout, id });
}

/// Fill the frame's maps, in a submission of their own ahead of the render graph's.
pub(super) fn draw_ground_maps(
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    cache: Res<PipelineCache>,
    pipeline: Res<GroundMapPipeline>,
    images: Res<RenderAssets<GpuImage>>,
    mut meta: ResMut<EffectMeta>,
) {
    let maps = &mut meta.maps;
    for target in &mut maps.targets {
        target.drawn = false;
    }
    if maps.draws.is_empty() {
        maps.targets.clear();
        return;
    }
    let Some(render_pipeline) = cache.get_render_pipeline(pipeline.id) else {
        return;
    };
    maps.sampler.get_or_insert_with(|| {
        device.create_sampler(&SamplerDescriptor {
            label: Some("ground_map_sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        })
    });
    while maps.targets.len() < maps.draws.len() {
        maps.targets.push(MapTarget {
            sum: target_view(&device, TextureFormat::Rgba16Float),
            slab: target_view(&device, TextureFormat::Rg16Float),
            groups: None,
            drawn: false,
        });
    }
    maps.verts.write_buffer(&device, &queue);
    let Some(verts) = maps.verts.buffer() else {
        return;
    };
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("ground_map_encoder"),
    });
    for (draw, target) in maps.draws.iter().zip(&mut maps.targets) {
        // Not on the GPU yet: withheld this frame, as the lane's own draws are.
        let Some(image) = images.get(draw.texture) else {
            continue;
        };
        let source = device.create_bind_group(
            "ground_map_source_bind_group",
            &cache.get_bind_group_layout(&pipeline.layout),
            &BindGroupEntries::sequential((&image.texture_view, &image.sampler)),
        );
        let clear = |view| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Default::default()),
                    store: StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("ground_map_pass"),
            color_attachments: &[clear(&target.sum), clear(&target.slab)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        pass.set_pipeline(render_pipeline);
        pass.set_bind_group(0, &source, &[]);
        pass.set_vertex_buffer(0, *verts.slice(..));
        let Range { start, end } = draw.range;
        pass.draw(start..end, 0..1);
        target.drawn = true;
    }
    queue.submit([encoder.finish()]);
}

fn target_view(device: &RenderDevice, format: TextureFormat) -> TextureView {
    device
        .create_texture(&TextureDescriptor {
            label: Some("ground_map"),
            size: Extent3d {
                width: MAP_TEXELS,
                height: MAP_TEXELS,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&TextureViewDescriptor::default())
}
