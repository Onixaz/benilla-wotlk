//! The player-UI gamma lane's one decode. [`ui_quad.wgsl`](shaders/ui_quad.wgsl) and
//! [`ui_pass.wgsl`](shaders/ui_pass.wgsl) composite the UI in gamma bytes, as the reference's
//! fixed-function device does into its 8-bit backbuffer: blends are gamma arithmetic clamped at
//! each write, and `alphaMode="ADD"` is `dst + texel·α` (EGxBlend 3, `glBlendFunc(GL_SRC_ALPHA,
//! GL_ONE)`). This node writes the finished image straight into the swapchain (output mode `Skip`,
//! no blit) through its plain view, which stores the client's byte as it is. Where the surface has
//! no such view it decodes to linear and the sRGB write re-encodes the byte; undecoded, the UI would
//! present about 2.2 times too bright. [`UiGammaLane`] gates it off every other `Camera2d` on
//! `Core2d`.

use bevy::core_pipeline::core_2d::graph::{Core2d, Node2d};
use bevy::core_pipeline::FullscreenShader;
use bevy::ecs::query::QueryItem;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::render_graph::{
    NodeRunError, RenderGraphContext, RenderGraphExt, RenderLabel, ViewNode, ViewNodeRunner,
};
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue};
use bevy::render::view::ViewTarget;
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};

use benilla_world::final_pass::{FinalPassTarget, SourceBinds};

/// Marks the camera whose target holds the gamma-composited UI, with the [`DisplayGamma`]
/// exponent the decode applies.
#[derive(Component, Clone, Copy, ExtractComponent)]
pub(crate) struct UiGammaLane {
    /// The clamped `gamma` CVar; `1.0` is the identity ramp.
    pub(crate) gamma: f32,
}

impl Default for UiGammaLane {
    fn default() -> Self {
        Self {
            gamma: DEFAULT_GAMMA,
        }
    }
}

/// The ramp exponent the display shows, from [`GammaRows`] and the window's mode. The reference's
/// `Gamma` callback (`0x401a30`) hands the device `pow(i / 255, gamma)` only while `DesktopGamma`
/// reads 0, and the device uploads it only when fullscreen (the D3D device's gamma set, its
/// windowed test); `DesktopGamma` 1 puts the desktop's own ramp back (`0x401a80`). There
/// is no other whole-frame grade and no `Brightness` or `Contrast` CVar.
///
/// The curve applies in the compositor rather than through the OS ramp: [`UiGammaNode`] raises the
/// gamma byte the RAMDAC would have read to `gamma` before its decode, the continuous form of the
/// 256-entry ramp, so a borderless fullscreen shows it as an exclusive one does.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub(crate) struct DisplayGamma(pub(crate) f32);

/// The `Gamma` and `DesktopGamma` rows as written.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub(crate) struct GammaRows {
    /// `Gamma`; the callback reads a value under 0.001 as 1.0.
    pub(crate) gamma: f32,
    /// `DesktopGamma`: the desktop's ramp, not the client's.
    pub(crate) desktop: bool,
}

impl Default for GammaRows {
    fn default() -> Self {
        Self {
            gamma: DEFAULT_GAMMA,
            desktop: false,
        }
    }
}

impl GammaRows {
    /// The exponent shown: the identity on the desktop's ramp or in a window, else `gamma`.
    pub(crate) fn shown(&self, windowed: bool) -> f32 {
        if self.desktop || windowed {
            DEFAULT_GAMMA
        } else {
            self.gamma.clamp(*GAMMA_RANGE.start(), *GAMMA_RANGE.end())
        }
    }
}

/// Whether the window shows the desktop: windowed, maximized or not.
fn windowed(video: Option<&crate::runtime::video::VideoConfig>) -> bool {
    video.is_some_and(|v| v.display == crate::runtime::video::DisplayMode::Windowed)
}

/// Re-derive [`DisplayGamma`] when the window's mode moves.
fn follow_display_mode(
    video: Res<crate::runtime::video::VideoConfig>,
    rows: Res<GammaRows>,
    mut gamma: ResMut<DisplayGamma>,
) {
    if video.is_changed() {
        gamma.set_if_neq(DisplayGamma(rows.shown(windowed(Some(&video)))));
    }
}

/// The registered `"1.0"`: the identity ramp, at which the pass changes no byte.
pub(crate) const DEFAULT_GAMMA: f32 = 1.0;

/// Deviation: the reference never clamps (`SetGamma` `0x54ea90` writes `-4.000000` for 5), but its
/// ramp is a fullscreen OS call and ours is the image, where an extreme exponent blacks out the
/// panel that would undo it. The range spans the stock slider's `[0.5, 1.5]` four times over; the
/// CVar keeps the value written and only its consumers clamp.
pub(crate) const GAMMA_RANGE: std::ops::RangeInclusive<f32> = 0.25..=4.0;

impl Default for DisplayGamma {
    fn default() -> Self {
        Self(DEFAULT_GAMMA)
    }
}

/// Copies the clamped gamma onto the lane camera when it changes.
fn stamp_lane_gamma(gamma: Res<DisplayGamma>, mut lanes: Query<&mut UiGammaLane>) {
    if !gamma.is_changed() {
        return;
    }
    for mut lane in &mut lanes {
        lane.gamma = gamma.0.clamp(*GAMMA_RANGE.start(), *GAMMA_RANGE.end());
    }
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, RenderLabel)]
struct UiGammaLabel;

/// The decode's shared parts; the pipeline is specialised per view ([`ViewUiGammaPipeline`]).
#[derive(Resource)]
struct UiGammaPipeline {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    /// The exponent's 16-byte uniform, queue-written on change before the graph's submit.
    /// One buffer, not one per view: [`UiGammaLane`] is on exactly one camera.
    ramp: Buffer,
    binds: SourceBinds,
    /// The bits of the exponent last written to `ramp`.
    written_gamma: std::sync::Mutex<Option<u32>>,
}

/// Where the pass writes, and whether that write converts to sRGB, which the shader must undo.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct UiGammaKey {
    format: TextureFormat,
    decode: bool,
}

impl UiGammaKey {
    /// `plain` is the output's format through its plain view, `format` the one it has otherwise.
    fn new(plain: Option<TextureFormat>, format: TextureFormat) -> Self {
        Self {
            format: plain.unwrap_or(format),
            decode: plain.is_none(),
        }
    }
}

impl SpecializedRenderPipeline for UiGammaPipeline {
    type Key = UiGammaKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("ui_gamma_decode".into()),
            layout: vec![self.layout.clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs: if key.decode {
                    vec!["SRGB_OUT".into()]
                } else {
                    vec![]
                },
                entry_point: Some("fs_decode".into()),
                targets: vec![Some(ColorTargetState {
                    format: key.format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
            }),
            ..default()
        }
    }
}

/// The decode pipeline for one view, specialised on where the decode lands
/// ([`benilla_world::final_pass`]); stamped every frame, as Bevy stamps `ViewUpscalingPipeline`.
#[derive(Component)]
struct ViewUiGammaPipeline(CachedRenderPipelineId);

fn prepare_view_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<UiGammaPipeline>,
    mut pipelines: ResMut<SpecializedRenderPipelines<UiGammaPipeline>>,
    views: Query<(Entity, &ExtractedCamera, &ViewTarget), With<UiGammaLane>>,
) {
    for (entity, camera, target) in &views {
        let key = UiGammaKey::new(
            FinalPassTarget::plain_format(&camera.output_mode, target),
            FinalPassTarget::format(&camera.output_mode, target),
        );
        let id = pipelines.specialize(&pipeline_cache, &pipeline, key);
        commands.entity(entity).insert(ViewUiGammaPipeline(id));
    }
}

fn init_pipeline(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    fullscreen_shader: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "ui_gamma_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                // The exponent as a `vec4<f32>`: a uniform is 16-byte aligned, so no padding field.
                uniform_buffer_sized(false, Some(std::num::NonZero::new(16).unwrap())),
            ),
        ),
    );
    // Point sampling: this is a 1:1 full-screen resolve, never a resample.
    let sampler = render_device.create_sampler(&SamplerDescriptor {
        min_filter: FilterMode::Nearest,
        mag_filter: FilterMode::Nearest,
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        ..Default::default()
    });
    let ramp = render_device.create_buffer(&BufferDescriptor {
        label: Some("ui_gamma_ramp"),
        size: 16,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    commands.insert_resource(UiGammaPipeline {
        layout,
        sampler,
        shader: asset_server.load("embedded://benilla_app/ui_host/shaders/ui_gamma.wgsl"),
        fullscreen: fullscreen_shader.clone(),
        ramp,
        binds: SourceBinds::default(),
        written_gamma: std::sync::Mutex::new(None),
    });
}

#[derive(Default)]
struct UiGammaNode;

impl ViewNode for UiGammaNode {
    type ViewQuery = (
        &'static ViewTarget,
        &'static UiGammaLane,
        &'static ExtractedCamera,
        &'static ViewUiGammaPipeline,
    );

    fn run<'w>(
        &self,
        _graph: &mut RenderGraphContext,
        render_context: &mut RenderContext<'w>,
        (view_target, lane, camera, pipeline): QueryItem<'w, '_, Self::ViewQuery>,
        world: &'w World,
    ) -> Result<(), NodeRunError> {
        let pipelines = world.resource::<UiGammaPipeline>();
        let pipeline_cache = world.resource::<PipelineCache>();
        let Some(decode) = pipeline_cache.get_render_pipeline(pipeline.0) else {
            // Still compiling: the UI stays undecoded, over-bright, for a frame or two.
            return Ok(());
        };
        // This frame's exponent as `[g, 0, 0, 0]`; the shader reads `.x`.
        let gamma_bits = lane.gamma.to_bits();
        {
            let mut written = pipelines
                .written_gamma
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *written != Some(gamma_bits) {
                *written = Some(gamma_bits);
                world.resource::<RenderQueue>().write_buffer(
                    &pipelines.ramp,
                    0,
                    bytemuck::cast_slice(&[lane.gamma, 0.0, 0.0, 0.0]),
                );
            }
        }
        // The swapchain for the `Skip` player-UI camera, the ping-pong target for a `Write` one.
        let out = FinalPassTarget::resolve_plain(camera, view_target);
        let bind = pipelines.binds.get_or_insert(out.source.id(), || {
            render_context.render_device().create_bind_group(
                "ui_gamma_decode",
                &pipeline_cache.get_bind_group_layout(&pipelines.layout),
                &BindGroupEntries::sequential((
                    out.source,
                    &pipelines.sampler,
                    pipelines.ramp.as_entire_binding(),
                )),
            )
        });
        // The perf journal buckets this span's name into `gpu_ui`.
        let diagnostics = render_context.diagnostic_recorder();
        let scissor = out.scissor_rect();
        let mut pass = render_context
            .command_encoder()
            .begin_render_pass(&RenderPassDescriptor {
                label: Some("ui_gamma_decode"),
                color_attachments: &[Some(out.destination)],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
        if let Some((x, y, w, h)) = scissor {
            pass.set_scissor_rect(x, y, w, h);
        }
        let span = diagnostics.pass_span(&mut pass, "ui_gamma_decode");
        pass.set_pipeline(decode);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
        span.end(&mut pass);
        Ok(())
    }
}

pub(crate) struct UiGammaPlugin;

/// The `gamma` CVar's change callback, clamped to [`GAMMA_RANGE`].
pub(crate) fn on_cvar(
    ev: On<crate::runtime::cvars::CvarChanged>,
    mut rows: ResMut<GammaRows>,
    mut gamma: ResMut<DisplayGamma>,
    video: Option<Res<crate::runtime::video::VideoConfig>>,
) {
    if ev.is(benilla_ui::script::CVAR_GAMMA) {
        let v = ev.num();
        rows.gamma = if v < 0.001 { DEFAULT_GAMMA } else { v };
    } else if ev.is("DesktopGamma") {
        rows.desktop = benilla_ui::script::sstr_to_int(&ev.new) != 0;
    } else {
        return;
    }
    gamma.set_if_neq(DisplayGamma(rows.shown(windowed(video.as_deref()))));
}

impl Plugin for UiGammaPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_cvar);
        app.init_resource::<DisplayGamma>()
            .init_resource::<GammaRows>()
            .add_plugins(ExtractComponentPlugin::<UiGammaLane>::default())
            .add_systems(
                PostUpdate,
                (
                    follow_display_mode
                        .run_if(resource_exists::<crate::runtime::video::VideoConfig>),
                    stamp_lane_gamma,
                )
                    .chain()
                    // The window's state, for the render's lane.
                    .in_set(crate::game_loop::RenderStep::UiRender),
            );
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<SpecializedRenderPipelines<UiGammaPipeline>>()
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(
                Render,
                prepare_view_pipelines.in_set(RenderSystems::Prepare),
            )
            .add_render_graph_node::<ViewNodeRunner<UiGammaNode>>(Core2d, UiGammaLabel)
            // After the quads, before the output blit, which a `Skip` camera skips: the decode is
            // the output write.
            .add_render_graph_edges(
                Core2d,
                (Node2d::EndMainPass, UiGammaLabel, Node2d::Upscaling),
            );
    }
}

#[cfg(test)]
mod output_tests {
    use super::*;

    /// The shader undoes the sRGB write exactly where there is one: a decode into a plain view
    /// darkens the frame, and none into an sRGB view brightens it.
    #[test]
    fn the_pass_decodes_only_for_an_srgb_view() {
        let srgb = TextureFormat::Bgra8UnormSrgb;
        let plain = UiGammaKey::new(Some(TextureFormat::Bgra8Unorm), srgb);
        assert_eq!(
            (plain.format, plain.decode),
            (TextureFormat::Bgra8Unorm, false)
        );
        let fallback = UiGammaKey::new(None, srgb);
        assert_eq!((fallback.format, fallback.decode), (srgb, true));

        let wgsl = include_str!("shaders/ui_gamma.wgsl");
        let (_, fragment) = wgsl.split_once("fn fs_decode").expect("the entry point");
        let (before, rest) = fragment.split_once("#ifdef SRGB_OUT").expect("the def");
        let (inside, after) = rest.split_once("#endif").expect("its end");
        assert!(inside.contains("srgb_to_linear("));
        assert!(!before.contains("srgb_to_linear(") && !after.contains("srgb_to_linear("));
    }
}
