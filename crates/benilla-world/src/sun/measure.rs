//! The visible share of each glare body's disc, world included: 12340 draws the disc's quad inside
//! an occlusion query after the world and takes `visible pixels / area` (`0x9abe00`), so whatever
//! wrote depth in front counts. `wgpu`'s queries may answer yes or no only, so a compute pass
//! samples the frame's depth over the quad (`glare_share.wgsl`) and the result is read back without
//! waiting, a few frames late, as the reference reads an earlier frame's query. It asks about no
//! room: walls cover the disc by themselves.

use bevy::core_pipeline::core_3d::graph::{Core3d, Node3d};
use bevy::ecs::query::QueryItem;
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_graph::{
    NodeRunError, RenderGraphContext, RenderGraphExt, RenderLabel, ViewNode, ViewNodeRunner,
};
use bevy::render::render_resource::binding_types::{
    storage_buffer_sized, texture_depth_2d, texture_depth_2d_multisampled, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue};
use bevy::render::storage::{GpuShaderStorageBuffer, ShaderStorageBuffer};
use bevy::render::view::{ExtractedView, Msaa, ViewDepthTexture};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};

use crate::view::WorldCamera;

const SHADER: &str = "embedded://benilla_world/shaders/glare_share.wgsl";

/// The bodies with a glare, as indices.
pub(super) const SUN: usize = 0;
pub(super) const WHITE_MOON: usize = 1;

/// A disc to measure: its unit direction and its quad's half edge at unit distance.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Disc {
    pub dir: Vec3,
    pub half: f32,
}

/// What this frame measures; a body whose glare target is 0 is not asked about (`0x7ef805`).
#[derive(Resource, ExtractResource, Clone, Default, PartialEq, Debug)]
pub(super) struct GlareProbe(pub [Option<Disc>; 2]);

/// The latest visible share of each disc, 0 until the first answer, as the query's is (`0x9ac376`).
#[derive(Resource, Default, Debug)]
pub(super) struct GlareShare(pub [f32; 2]);

/// The buffer the pass writes the shares into.
#[derive(Resource, ExtractResource, Clone)]
struct ShareBuffer(Handle<ShaderStorageBuffer>);

/// The view whose depth is measured.
#[derive(Component, ExtractComponent, Clone, Copy)]
struct GlareView;

/// Whether the measure reads this view's depth this frame, so its passes must store it.
pub fn reads_view_depth(world: &World, view: Entity) -> bool {
    world.get::<GlareView>(view).is_some()
        && world
            .get_resource::<GlareProbe>()
            .is_some_and(|p| p.0.iter().any(Option::is_some))
}

/// The shader's `Measure`.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    /// Per body: centre, right and up in clip space.
    quads: [[[f32; 4]; 3]; 2],
    viewport: [f32; 4],
    wanted: [u32; 4],
}

impl Uniform {
    /// The discs of `probe` as the view projects them, each facing the camera as drawn. A body is
    /// infinitely far, so the camera's position drops out.
    fn new(probe: &GlareProbe, clip_from_world: Mat4, viewport: Vec4) -> Self {
        let mut out = Uniform {
            viewport: viewport.to_array(),
            ..default()
        };
        for (body, disc) in probe.0.iter().enumerate() {
            let Some(disc) = disc else { continue };
            let turn = Quat::from_rotation_arc(Vec3::Z, -disc.dir);
            let clip = |v: Vec3| (clip_from_world * v.extend(0.0)).to_array();
            out.quads[body] = [
                clip(disc.dir),
                clip(turn * Vec3::X * disc.half),
                clip(turn * Vec3::Y * disc.half),
            ];
            out.wanted[body] = 1;
        }
        out
    }
}

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<GlareProbe>()
        .init_resource::<GlareShare>()
        .add_plugins((
            ExtractResourcePlugin::<GlareProbe>::default(),
            ExtractResourcePlugin::<ShareBuffer>::default(),
            ExtractComponentPlugin::<GlareView>::default(),
        ))
        .add_observer(mark_world_camera)
        .add_systems(Startup, setup_readback);
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .add_systems(RenderStartup, init_pipelines)
        .add_systems(Render, prepare.in_set(RenderSystems::PrepareResources))
        .add_render_graph_node::<ViewNodeRunner<MeasureNode>>(Core3d, MeasureLabel)
        // After all of the world's depth, the portal paint's included.
        .add_render_graph_edges(
            Core3d,
            (
                Node3d::MainTransparentPass,
                MeasureLabel,
                Node3d::EndMainPass,
            ),
        );
}

/// Marks the world camera and lets its depth texture be sampled.
fn mark_world_camera(
    added: On<Add, WorldCamera>,
    mut cameras: Query<&mut Camera3d>,
    mut commands: Commands,
) {
    if let Ok(mut camera) = cameras.get_mut(added.entity) {
        let usage = TextureUsages::from(camera.depth_texture_usages);
        camera.depth_texture_usages = (usage | TextureUsages::TEXTURE_BINDING).into();
        commands.entity(added.entity).insert(GlareView);
    }
}

/// The share buffer and the readback that carries it to [`GlareShare`] each frame.
fn setup_readback(mut commands: Commands, buffers: Option<ResMut<Assets<ShaderStorageBuffer>>>) {
    // With no renderer there is no buffer, and no share.
    let Some(mut buffers) = buffers else { return };
    let mut buffer = ShaderStorageBuffer::from([0.0f32; 4]);
    buffer.buffer_description.usage |= BufferUsages::COPY_SRC;
    let handle = buffers.add(buffer);
    commands.insert_resource(ShareBuffer(handle.clone()));
    commands.spawn(Readback::buffer(handle)).observe(
        |read: On<ReadbackComplete>, mut share: ResMut<GlareShare>| {
            for (share, bytes) in share.0.iter_mut().zip(read.data.as_chunks::<4>().0) {
                *share = f32::from_le_bytes(*bytes);
            }
        },
    );
}

#[derive(Resource)]
struct Pipelines {
    /// The layout and pipeline for a single-sampled depth, then for a multisampled one.
    lanes: [(BindGroupLayoutDescriptor, CachedComputePipelineId); 2],
    uniform: Buffer,
}

/// The layout of `glare_share.wgsl`'s group, by the depth's sampling.
fn layout(multisampled: bool) -> BindGroupLayoutDescriptor {
    let depth = if multisampled {
        texture_depth_2d_multisampled()
    } else {
        texture_depth_2d()
    };
    BindGroupLayoutDescriptor::new(
        "glare_share",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                depth,
            ),
        ),
    )
}

fn init_pipelines(
    mut commands: Commands,
    assets: Res<AssetServer>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
) {
    let shader: Handle<Shader> = assets.load(SHADER);
    let lanes = [(false, "single"), (true, "multi")].map(|(multisampled, entry)| {
        let layout = layout(multisampled);
        let pipeline = cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("glare_share".into()),
            layout: vec![layout.clone()],
            shader: shader.clone(),
            entry_point: Some(entry.into()),
            ..default()
        });
        (layout, pipeline)
    });
    commands.insert_resource(Pipelines {
        lanes,
        uniform: device.create_buffer(&BufferDescriptor {
            label: Some("glare_share"),
            size: size_of::<Uniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
    });
}

/// Writes the frame's quads from the view it is drawn with.
fn prepare(
    probe: Option<Res<GlareProbe>>,
    pipelines: Option<Res<Pipelines>>,
    views: Query<&ExtractedView, With<GlareView>>,
    queue: Res<RenderQueue>,
) {
    let (Some(probe), Some(pipelines), Some(view)) = (probe, pipelines, views.iter().next()) else {
        return;
    };
    let clip_from_world = view
        .clip_from_world
        .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
    let uniform = Uniform::new(&probe, clip_from_world, view.viewport.as_vec4());
    queue.write_buffer(&pipelines.uniform, 0, bytemuck::bytes_of(&uniform));
}

#[derive(RenderLabel, Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct MeasureLabel;

#[derive(Default)]
struct MeasureNode;

impl ViewNode for MeasureNode {
    type ViewQuery = (
        Entity,
        &'static ViewDepthTexture,
        &'static Msaa,
        &'static GlareView,
    );

    fn run<'w>(
        &self,
        _graph: &mut RenderGraphContext,
        render_context: &mut RenderContext<'w>,
        (view, depth, msaa, _): QueryItem<'w, '_, Self::ViewQuery>,
        world: &'w World,
    ) -> Result<(), NodeRunError> {
        if !reads_view_depth(world, view)
            || !depth
                .texture
                .usage()
                .contains(TextureUsages::TEXTURE_BINDING)
        {
            return Ok(());
        }
        let (Some(pipelines), Some(handle)) = (
            world.get_resource::<Pipelines>(),
            world.get_resource::<ShareBuffer>(),
        ) else {
            return Ok(());
        };
        let cache = world.resource::<PipelineCache>();
        let (layout, pipeline) = &pipelines.lanes[usize::from(msaa.samples() > 1)];
        let (Some(pipeline), Some(shares)) = (
            cache.get_compute_pipeline(*pipeline),
            world
                .resource::<RenderAssets<GpuShaderStorageBuffer>>()
                .get(&handle.0),
        ) else {
            return Ok(());
        };
        let depth = depth.texture.create_view(&TextureViewDescriptor {
            aspect: TextureAspect::DepthOnly,
            ..default()
        });
        let binds = render_context.render_device().create_bind_group(
            "glare_share",
            &cache.get_bind_group_layout(layout),
            &BindGroupEntries::sequential((
                pipelines.uniform.as_entire_binding(),
                shares.buffer.as_entire_binding(),
                &depth,
            )),
        );
        let mut pass =
            render_context
                .command_encoder()
                .begin_compute_pass(&ComputePassDescriptor {
                    label: Some("glare_share"),
                    timestamp_writes: None,
                });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &binds, &[]);
        pass.dispatch_workgroups(1, 1, 1);
        Ok(())
    }
}

#[cfg(test)]
#[path = "measure_tests.rs"]
mod tests;
