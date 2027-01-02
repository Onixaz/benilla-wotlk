//! The screen's quad pass: every screen layer ([`crate::ui_host::screen_layer`]) draws through it,
//! the UI's first. UI producers flatten a frame's `(stratum, level, layer, sublayer, decl)` order
//! into [`UiQuad::z_key`]; a layer over the UI's sorts above every UI key ([`UiQuad::layer`]).
//!
//! [`PlayerUiCamera`] (order 1) sits over the offscreen world camera (0) and under the egui dev
//! overlay (2). Its main pass draws the world first ([`crate::ui_host::world_backdrop`]), then the
//! quads, and [`crate::ui_host::gamma`]'s decode writes the swapchain with no blit.
//!
//! The reference draws its UI through the fixed-function device into an 8-bit backbuffer, so every
//! UI multiply and blend is gamma-byte arithmetic, clamped at each write. So is this pass, decoded
//! to linear once at the end; composited in linear, an `ADD` quad lands at about a quarter of the
//! reference's lift.
//!
//! Quads are stable-sorted by `(layer, z_key)`, CPU-clipped and split into contiguous runs of one texture
//! and material state, one `Mesh2d` draw each. A run never spans a quad of another state, so the
//! total order holds and interleaved textures pay one draw per switch.
//!
//! A model frame is no quad but a [`ModelSlot`] in the order: the runs split there into segments,
//! and the pass draws the frame's scene in place between them (`0x960240` -> `0x95fc30`), as
//! 12340 draws it onto the back buffer between the quads before and after it.

use std::sync::Arc;

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::CameraOutputMode;
use bevy::image::Image;
use bevy::math::Rect;
use bevy::mesh::Mesh;
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, BlendComponent, BlendFactor, BlendOperation, BlendState, Extent3d,
    TextureDimension, TextureFormat,
};
use bevy::shader::ShaderRef;
use bevy::sprite_render::{Material2d, Material2dKey, Material2dPlugin};
use bevy::window::PrimaryWindow;

use benilla_world::camera_step::WorldRect;

use crate::ui_host::pass_render::{
    UiDrawFrame, UiDrawGeom, UiRunDraw, UiRunGpu, UiSlotDraw, UiVertex,
};
use crate::ui_host::screen_layer::ScreenLayer;

/// One `(u, v)` per screen corner, in [`Run::push_quad`]'s winding (top-left, top-right,
/// bottom-right, bottom-left), not a `(min, max)` rect: a `<TexCoords>` with `left > right` (the
/// PlayerFrame ring) must stay mirrored, and a backdrop top or bottom edge maps atlas u to screen
/// Y, which only per-corner UVs express.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct UvRect {
    pub corners: [[f32; 2]; 4],
}

impl UvRect {
    /// The full texture, no crop.
    pub const FULL: Self = Self {
        corners: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
    };

    /// From a `<TexCoords>` `[left, right, top, bottom]` tuple, unnormalized, so a mirror survives.
    pub fn from_tex_coords([left, right, top, bottom]: [f32; 4]) -> Self {
        Self {
            corners: [[left, top], [right, top], [right, bottom], [left, bottom]],
        }
    }

    /// From explicit corners in the `push_quad` winding: the backdrop's rotated edge slices.
    pub fn from_corners(corners: [[f32; 2]; 4]) -> Self {
        Self { corners }
    }

    /// From an already-normalized [`Rect`], such as a glyph atlas cell: `min` to TL, `max` to BR.
    pub fn from_rect(r: Rect) -> Self {
        Self::from_tex_coords([r.min.x, r.max.x, r.min.y, r.max.y])
    }
}

/// One resolved screen-space quad, the pass's whole input. `texture`, the flags from `additive`
/// to `uv_clamp`, and `mask` are material state: a quad differing in any of them starts a new run.
#[derive(Clone, PartialEq)]
pub(crate) struct UiQuad {
    /// Screen pixels, y-down, anchor-resolved.
    pub rect: Rect,
    /// The screen layer it paints in ([`ScreenLayer`]), sorted ahead of [`Self::z_key`].
    pub layer: ScreenLayer,
    /// Paint order within its layer, stable-sorted ascending: higher draws on top.
    pub z_key: u64,
    /// `None` samples the shared 1×1 white.
    pub texture: Option<Handle<Image>>,
    pub uv: UvRect,
    /// Straight-alpha tint in client-space sRGB, the raw FrameXML/Lua value, never converted.
    pub color: [f32; 4],
    /// A texture gradient's colours at TL, TR, BR, BL, drawn in place of [`Self::color`]. Boxed:
    /// few quads have one.
    pub gradient: Option<Box<[[f32; 4]; 4]>>,
    /// WoW `ADD` blend (blend mode 3, `glBlendFunc(GL_SRC_ALPHA, GL_ONE)`) instead of straight
    /// alpha.
    pub additive: bool,
    /// Mask to the inscribed circle: the live unit portrait.
    pub circular: bool,
    /// Draw the texel's luminance (`Texture:SetDesaturated(1)`), folded in gamma bytes before the
    /// tint, so `SetItemButtonDesaturated(button, 1, 0.65, 0.65, 0.65)`
    /// (`Blizzard_TalentUI.lua:215`) lands grey and dim.
    pub desaturated: bool,
    /// The texture is already premultiplied: a booth render target ([`crate::ui_host::portrait`]),
    /// where an additive particle adds colour with no coverage and a second alpha weight would
    /// erase it.
    pub premultiplied: bool,
    /// The texture holds undecoded gamma bytes (`BlpVariant::MapTile`: the reference's tile
    /// sampler sets `GL_TEXTURE_SRGB_DECODE_EXT = GL_SKIP_DECODE_EXT`), so the tint multiplies the
    /// authored byte and the ordinary arm's `linear_to_srgb` must not encode it again.
    pub gamma_texel: bool,
    /// Alpha test against this value on `texel.a × tint.a` instead of blending: a pass writes
    /// opaque, a fail discards. `Some(224.0 / 255.0)` is the WMO-interior minimap tile, drawn by
    /// the reference with blend mode 1 (blending off) and `glAlphaFunc(GL_GEQUAL, 0.87843144)`;
    /// blended, two tiles' seam keeps `(1−a)(1−b)` of the black clear.
    pub alpha_test: Option<f32>,
    /// The half-texel-inset window `[u_min, v_min, u_max, v_max]` sampled, so an atlas cell clamps
    /// at its own edge instead of filtering in its neighbour (`ClampToEdge` stops at the image's).
    /// Per axis: UVs past `[0, 1]` are the reference's tiling idiom and never clamp.
    pub uv_clamp: Option<[f32; 4]>,
    /// CPU clip standing in for a scissor rect.
    pub clip: Option<Rect>,
    /// Radians clockwise on screen about the rect centre (the minimap player arrow), the UVs
    /// riding their corners; `clip` applies first, unrotated.
    pub rotation: f32,
    /// A screen-anchored alpha mask (the minimap's `MinimapMask.blp` circle), so a tile panning
    /// under the fixed circle masks correctly; outside [`UiQuadMask::rect`] the fragment drops.
    pub mask: Option<UiQuadMask>,
    /// Explicit screen corners (y-down px) drawn as the fan `(0,1,2)(0,2,3)` (the cooldown pie's
    /// wedge), bypassing `rotation`, `clip` and `rect`, which should still bound them.
    pub corners: Option<[Vec2; 4]>,
    /// Not a quad: a model frame's scene, drawn in place at this quad's place in the order. Its
    /// camera holds the viewport, so `rect` only orders it.
    pub model: Option<ModelSlot>,
}

/// A model frame's draw in the quad order, naming the camera whose scene draws there.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum ModelSlot {
    /// A named `<PlayerModel>` pane's booth, by slot token
    /// ([`crate::ui_host::portrait::model_pane_booth`]).
    Booth(&'static str),
    /// A `<Model>` pane with a file, by frame ([`crate::ui_host::models`]).
    Tile(benilla_ui::widget::FrameHandle),
    /// The glue screens' `ModelFFX` scene (`0x4e6190`): it clears the screen (`0x6813b0` at
    /// `0x4e61ad`, mask 3) before its draw, so it is the pass's ground and wipes the quads under
    /// it.
    GlueScene,
}

/// Marks a camera that draws a [`ModelSlot`] in place, extracted so the UI pass finds its view.
#[derive(
    Component, Clone, Copy, PartialEq, Debug, bevy::render::extract_component::ExtractComponent,
)]
pub(crate) struct ModelSlotView(pub(crate) ModelSlot);

/// A screen-anchored alpha mask over a [`UiQuad`].
#[derive(Clone, PartialEq)]
pub(crate) struct UiQuadMask {
    /// The mask art, whose alpha is the coverage (`MinimapMask.blp`: DXT3, the circle in alpha).
    pub texture: Handle<Image>,
    /// The span it covers, in [`UiQuad::rect`]'s y-down logical px; it samples 0..1 across it.
    pub rect: Rect,
}

impl Default for UiQuad {
    fn default() -> Self {
        Self {
            rect: Rect::new(0.0, 0.0, 0.0, 0.0),
            layer: ScreenLayer::Ui,
            z_key: 0,
            texture: None,
            uv: UvRect::FULL,
            color: [1.0, 1.0, 1.0, 1.0],
            gradient: None,
            additive: false,
            circular: false,
            desaturated: false,
            premultiplied: false,
            gamma_texel: false,
            alpha_test: None,
            uv_clamp: None,
            clip: None,
            rotation: 0.0,
            mask: None,
            corners: None,
            model: None,
        }
    }
}

/// The pass's input in two lanes. [`Self::quads`], the base lane, is replaced whole by the script
/// extract, which sets [`Self::dirty`] only when it changed. [`Self::overlays`], the append lane
/// ([`UiQuadAppend`]), is cleared and re-emitted every frame and diffed by [`rebuild_ui_mesh`]
/// against the last frame's; its appenders never touch `dirty`.
#[derive(Resource, Default)]
pub(crate) struct UiQuads {
    pub quads: Vec<UiQuad>,
    pub overlays: Vec<UiQuad>,
    /// The append lane as of the last rebuild.
    last_overlays: Vec<UiQuad>,
    pub dirty: bool,
    /// Base-lane quads whose colour alone changed since the last rebuild, by index, with the new
    /// colour: the extract's answer to a frame that moved nothing but a tint (a pulsing glow).
    /// [`rebuild_ui_mesh`] writes them into the pooled runs without a rebuild; `dirty` wins.
    pub colour_patch: Vec<(usize, [f32; 4])>,
}

impl UiQuad {
    /// Equal in everything but [`Self::color`]: a change the pooled runs can take as a colour
    /// patch. Destructured, so a new field is a compile error here until it is compared.
    pub(crate) fn eq_but_colour(&self, o: &Self) -> bool {
        let UiQuad {
            rect,
            layer,
            z_key,
            texture,
            uv,
            color,
            gradient,
            additive,
            circular,
            desaturated,
            premultiplied,
            gamma_texel,
            alpha_test,
            uv_clamp,
            clip,
            rotation,
            mask,
            corners,
            model,
        } = self;
        *rect == o.rect
            && *layer == o.layer
            && *z_key == o.z_key
            && *texture == o.texture
            && *uv == o.uv
            // A colour patch writes one colour to all four vertices.
            && *gradient == o.gradient
            && (gradient.is_none() || *color == o.color)
            && *additive == o.additive
            && *circular == o.circular
            && *desaturated == o.desaturated
            && *premultiplied == o.premultiplied
            && *gamma_texel == o.gamma_texel
            && *alpha_test == o.alpha_test
            && *uv_clamp == o.uv_clamp
            && *clip == o.clip
            && *rotation == o.rotation
            && *mask == o.mask
            && *corners == o.corners
            && *model == o.model
    }
}

impl UiQuad {
    /// The screen-space move and turn taking `base` to `self` when that is all that changed: every
    /// other field equal and the rect the same size to [`PAN_SIZE_EPS`] (a rect rebuilt about a
    /// moving centre drifts in its last bits). A clipped or cornered quad never qualifies, as its
    /// geometry depends on where it is.
    pub(crate) fn moved_from(&self, base: &Self) -> Option<(Vec2, f32)> {
        let moved = UiQuad {
            rect: base.rect,
            rotation: base.rotation,
            ..self.clone()
        };
        (moved == *base
            && self.clip.is_none()
            && self.corners.is_none()
            && same_size(self.rect, base.rect))
        .then(|| (self.rect.min - base.rect.min, self.rotation - base.rotation))
    }
}

/// Logical pixels a panned quad's size may differ from its base by: the pan draws the base's size,
/// a thousandth of a pixel off at most, which no frame can show.
const PAN_SIZE_EPS: f32 = 1e-3;

/// Whether two rects are one size to [`PAN_SIZE_EPS`].
fn same_size(a: Rect, b: Rect) -> bool {
    (a.size() - b.size()).abs().max_element() <= PAN_SIZE_EPS
}

/// The append lane's z bands, far below the scripted UI's keys (a [`benilla_ui::order::ZKey`]
/// region sets `1 << 20`), so the whole lane paints under the player UI.
pub(crate) mod overlay_z {
    /// Floating combat, XP and honor numbers, drawn by the client in the world scene under all UI.
    pub(crate) const WORLD_TEXT: u64 = 0;
    /// The chat bubbles: one frame level per live bubble, farthest from the camera first.
    pub(crate) const BUBBLE: u64 = 1 << 8;
    /// Keys per bubble level: its bg, edge, tail and text.
    pub(crate) const BUBBLE_STRIDE: u64 = 4;
    /// The V-plates, over every bubble; a unit never shows both, so this orders only across units.
    pub(crate) const VPLATE: u64 = 1 << 16;
    /// The highest bubble level below [`VPLATE`], a guard rail far past any real count (a bubble
    /// needs a speaker within 20 yd).
    pub(crate) const BUBBLE_MAX_LEVEL: u64 = (VPLATE - BUBBLE) / BUBBLE_STRIDE - 1;
}

/// Clear the append lane at the top of the [`UiQuadAppend`] window, before every appender.
fn clear_ui_overlays(mut quads: ResMut<UiQuads>) {
    quads.overlays.clear();
}

/// The render layer this pass's camera and batches share, disjoint from the world camera's 0.
const UI_RENDER_LAYER: usize = 1;

pub(crate) fn ui_render_layers() -> RenderLayers {
    RenderLayers::layer(UI_RENDER_LAYER)
}

/// Above the world camera (0), below the egui dev overlay (2, `debug_panel::spawn_egui_camera`).
const UI_CAMERA_ORDER: isize = 1;

/// Marker on the player-UI camera, whose backdrop [`crate::ui_host::world_backdrop`] points at the
/// world camera drawing this frame.
#[derive(Component, Clone, Copy, Default, bevy::render::extract_component::ExtractComponent)]
pub(crate) struct PlayerUiCamera;

/// The shared 1×1 opaque white that texture-less quads sample.
#[derive(Resource)]
struct UiWhiteTexture(Handle<Image>);

/// The quad material: a texture and the [`UiQuad`] flags as uniforms, drawn through one
/// premultiplied-alpha pipeline (`ui_quad.wgsl`). It holds no colour, so it is its identity key
/// alone and a steady frame re-prepares none.
#[derive(Asset, TypePath, AsBindGroup, Clone)]
pub(crate) struct UiQuadMaterial {
    #[uniform(0)]
    additive: u32,
    #[texture(1)]
    #[sampler(2)]
    texture: Option<Handle<Image>>,
    #[uniform(3)]
    circular: u32,
    #[uniform(7)]
    desaturate: u32,
    #[uniform(8)]
    premultiplied: u32,
    /// `<= 0` disables the alpha test.
    #[uniform(9)]
    alpha_ref: f32,
    #[uniform(10)]
    gamma_texel: u32,
    /// The mask span in physical px (the shader compares `@builtin(position)`); `z <= x` disables.
    #[uniform(4)]
    mask_rect: Vec4,
    #[texture(5)]
    #[sampler(6)]
    mask: Option<Handle<Image>>,
    /// `(u_min, v_min, u_max, v_max)`; `min > max` on an axis disables that axis.
    #[uniform(11)]
    uv_clamp: Vec4,
}

impl UiQuadMaterial {
    /// The WMO-interior minimap tile material: the texture and an alpha test, nothing else, for the
    /// minimap's own composite target ([`crate::frames::minimap`]). A passing fragment emits `a =
    /// 1`, so the forced blend of [`Self::specialize`] is a plain replace: the reference's blending
    /// off.
    pub(crate) fn interior_tile(texture: Handle<Image>, alpha_ref: f32) -> Self {
        Self {
            additive: 0,
            texture: Some(texture),
            circular: 0,
            desaturate: 0,
            premultiplied: 0,
            alpha_ref,
            // The alpha-test arm decodes explicitly, so the tile's SKIP_DECODE holds without this.
            gamma_texel: 0,
            mask_rect: Vec4::new(0.0, 0.0, -1.0, -1.0),
            mask: None,
            uv_clamp: UV_CLAMP_OFF,
        }
    }
}

/// The mesh every `UiQuadMaterial` quad outside the batches draws with: a 1×1 rectangle placed by
/// its Transform. Its layout (POSITION + NORMAL + UV_0) keys a second pipeline beside the batch
/// mesh's (POSITION + UV_0 + COLOR), which `pipe_warm` warms by drawing this same mesh.
pub(crate) fn tile_quad_mesh() -> Mesh {
    Rectangle::new(1.0, 1.0).into()
}

impl Material2d for UiQuadMaterial {
    /// Our own vertex stage, which unpacks the run's tint from the instance tag ([`tint_tag`]).
    fn vertex_shader() -> ShaderRef {
        "embedded://benilla_app/ui_host/shaders/ui_quad.wgsl".into()
    }

    fn fragment_shader() -> ShaderRef {
        "embedded://benilla_app/ui_host/shaders/ui_quad.wgsl".into()
    }

    fn alpha_mode(&self) -> bevy::sprite_render::AlphaMode2d {
        // The transparent phase, sorted by mesh z (the run order); `specialize` sets the blend.
        bevy::sprite_render::AlphaMode2d::Blend
    }

    fn specialize(
        descriptor: &mut bevy::render::render_resource::RenderPipelineDescriptor,
        _layout: &bevy::mesh::MeshVertexBufferLayoutRef,
        _key: Material2dKey<Self>,
    ) -> Result<(), bevy::render::render_resource::SpecializedMeshPipelineError> {
        if let Some(fragment) = descriptor.fragment.as_mut() {
            if let Some(target) = fragment.targets.first_mut().and_then(|t| t.as_mut()) {
                // `(One, OneMinusSrcAlpha)` over gamma values: the shader emits `(rgb·a, a)` for
                // BLEND and `(rgb·a, 0)` for ADD, so this one state is blend modes 2 and 3, clamped
                // at each write like the reference's 8-bit backbuffer.
                let premultiplied = BlendComponent {
                    src_factor: BlendFactor::One,
                    dst_factor: BlendFactor::OneMinusSrcAlpha,
                    operation: BlendOperation::Add,
                };
                target.blend = Some(BlendState {
                    color: premultiplied,
                    alpha: premultiplied,
                });
            }
        }
        Ok(())
    }
}

/// Producers that append to [`UiQuads`] after the script extract, in the UI render. The
/// world-anchored ones (combat numbers, nameplates) project through this frame's camera
/// `Transform` (`GlobalTransform::from`; the camera is a root entity).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UiQuadAppend;

/// The append lane's clear, in the batches' build after the model panes and before the minimap's
/// batch, the first appender.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct OverlayClear;

/// Project a world point for a world-anchored overlay, with the reference projector's verdict:
/// `None` does not draw. The reference (`0x4f6d20`) rejects a point behind the near plane
/// (`0x4f6db8`) or outside the world frame's own rect, its edges included ([`WorldRect::holds`]).
/// A rejection by the rect has already written a plausible out-param, so the verdict must be
/// honoured: the plate's caller destroys what it was placing. The world text reads only the two
/// tests across (`0x7e7208`, `0x7e7210`), and the chat bubble is seated wherever the point is ahead
/// of the camera (`0x56c3c3`): its speaker out of the rect's view fades it (`0x56c5ca`).
pub(crate) fn project_overlay(
    cam: &Camera,
    cam_tf: &GlobalTransform,
    world: Vec3,
    rect: &WorldRect,
) -> Option<Vec2> {
    let p = rect.project(cam, cam_tf, world)?;
    rect.holds(p).then_some(p)
}

/// `WOW_PROBE_UI_ONE_TEX=1`, for pricing only (it draws wrong): runs split on state flags alone,
/// each drawn with its first quad's texture, the draw count a UI texture atlas would reach.
fn one_texture_probe() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_PROBE_UI_ONE_TEX").is_some())
}

/// Owns the player-UI camera and the per-frame quad-to-mesh rebuild.
pub(crate) struct PlayerUiPlugin;

impl Plugin for PlayerUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<UiQuads>()
            .init_resource::<UiMeshCost>()
            .init_resource::<crate::ui_host::script::UiCostWanted>()
            .add_plugins((
                Material2dPlugin::<UiQuadMaterial>::default(),
                crate::ui_host::pass_render::UiLanePlugin,
                // The lane's decode is not optional, so this plugin owns it.
                crate::ui_host::gamma::UiGammaPlugin,
                // Skips the 2D opaque pass when empty, which on this camera is always.
                crate::ui_host::opaque2d::SkipEmptyOpaque2dPlugin,
            ))
            .add_systems(Startup, (spawn_ui_camera, init_white_texture))
            .add_systems(
                PostUpdate,
                (
                    clear_ui_overlays
                        .in_set(OverlayClear)
                        .in_set(crate::game_loop::RenderStep::UiBatches),
                    // Every layer's quads packed once its paint has run (`0x4a8720`): the UI's
                    // (`0x495410`), then those over it.
                    // The fading screen's layer (z 10.0) is one of those paints, named because
                    // only the software cursor, absent on macOS, chains it into `LayerPaints`.
                    rebuild_ui_mesh
                        .after(UiQuadAppend)
                        .after(crate::ui_host::screen_layer::LayerPaints)
                        .after(crate::game_world::cinematic::FadeLayer)
                        .in_set(crate::game_loop::RenderStep::Layers),
                ),
            );
    }
}

/// The dev build's `[ui-mat]` lines, registered when `WOW_UI_COST=1`.
pub(crate) fn cost_systems(app: &mut App) {
    app.add_systems(Last, count_material_events);
}

/// The full-window player-UI camera: the world, then the quads, then the gamma decode.
pub(crate) fn spawn_ui_camera(mut commands: Commands) {
    commands.spawn((
        PlayerUiCamera,
        Name::new("player-UI camera"),
        Camera2d,
        // Its size and projection follow the window at the layer's render (`0x495431`).
        benilla_world::camera_step::FullWindowView,
        // No MSAA, named because silence means 4×: `Camera` requires `Msaa`, whose default is
        // `Sample4`. The world arrives resolved, and the quads are axis-aligned.
        bevy::render::view::Msaa::Off,
        // A plain 8-bit target (`ViewTarget::TEXTURE_FORMAT_HDR`), which keeps each gamma byte: an
        // sRGB one holds 183 of the 256.
        bevy::render::view::Hdr,
        // The lane's mandatory last pass, from the target to the swapchain.
        crate::ui_host::gamma::UiGammaLane::default(),
        // The world as this pass's first draw; `source` is `None` until a world camera draws.
        benilla_world::ffx_glow::FfxBackdrop::default(),
        ui_render_layers(),
        Camera {
            order: UI_CAMERA_ORDER,
            // No output blit ([`benilla_world::final_pass`]): the decode writes the swapchain.
            output_mode: CameraOutputMode::Skip,
            // Clear to transparent, writeback off: `MsaaWriteback::Auto` would re-emit an earlier
            // camera's output through this one, a re-encode round trip that tints the world.
            clear_color: ClearColorConfig::Custom(Color::NONE),
            msaa_writeback: bevy::camera::MsaaWriteback::Off,
            ..default()
        },
    ));
}

/// Build the shared 1×1 white texture that texture-less quads sample.
fn init_white_texture(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let image = Image::new_fill(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[255, 255, 255, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    commands.insert_resource(UiWhiteTexture(images.add(image)));
}

/// Clip `rect` to `clip`, reprojecting the UVs to the clipped edges; `None` when nothing is left.
fn clip_quad(rect: Rect, uv: UvRect, clip: Rect) -> Option<(Rect, UvRect)> {
    let clipped = rect.intersect(clip);
    if clipped.is_empty() {
        return None;
    }
    let (w, h) = (rect.width(), rect.height());
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    // A bilinear sample of the four corner UVs at the clipped edges' fractions: an axis-aligned
    // crop stays a separable lerp (a mirror survives), and a rotated backdrop edge keeps its turn.
    let new_uv = UvRect::from_corners(clip_corners(rect, clipped, uv.corners));
    Some((clipped, new_uv))
}

/// Values held at `rect`'s TL, TR, BR, BL corners, resampled bilinearly at `clipped`'s.
fn clip_corners<const N: usize>(
    rect: Rect,
    clipped: Rect,
    corners: [[f32; N]; 4],
) -> [[f32; N]; 4] {
    let (w, h) = (rect.width(), rect.height());
    let t_min_x = (clipped.min.x - rect.min.x) / w;
    let t_max_x = (clipped.max.x - rect.min.x) / w;
    let t_min_y = (clipped.min.y - rect.min.y) / h;
    let t_max_y = (clipped.max.y - rect.min.y) / h;
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let [tl, tr, br, bl] = corners;
    let bilerp = |fx: f32, fy: f32| -> [f32; N] {
        std::array::from_fn(|i| lerp(lerp(tl[i], tr[i], fx), lerp(bl[i], br[i], fx), fy))
    };
    [
        bilerp(t_min_x, t_min_y),
        bilerp(t_max_x, t_min_y),
        bilerp(t_max_x, t_max_y),
        bilerp(t_min_x, t_max_y),
    ]
}

/// The colours at the corners of `drawn`, what is left of `q`'s rect after its clip.
fn vertex_colors(q: &UiQuad, drawn: Rect) -> [[f32; 4]; 4] {
    match &q.gradient {
        None => [q.color; 4],
        Some(g) if drawn == q.rect => **g,
        Some(g) => clip_corners(q.rect, drawn, **g),
    }
}

/// One run: contiguous quads, in `z_key` order, sharing a texture and every material flag.
struct Run {
    texture: Handle<Image>,
    additive: bool,
    circular: bool,
    desaturated: bool,
    premultiplied: bool,
    gamma_texel: bool,
    alpha_test: Option<f32>,
    mask: Option<UiQuadMask>,
    uv_clamp: Option<[f32; 4]>,
    positions: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    colors: Vec<[f32; 4]>,
    indices: Vec<u32>,
}

impl Run {
    /// A fresh run with `q`'s material flags under the resolved `texture` (its own, or the white).
    fn new(texture: Handle<Image>, q: &UiQuad) -> Self {
        Self {
            texture,
            additive: q.additive,
            circular: q.circular,
            desaturated: q.desaturated,
            premultiplied: q.premultiplied,
            gamma_texel: q.gamma_texel,
            alpha_test: q.alpha_test,
            mask: q.mask.clone(),
            uv_clamp: q.uv_clamp,
            positions: Vec::new(),
            uvs: Vec::new(),
            colors: Vec::new(),
            indices: Vec::new(),
        }
    }

    /// Append one clipped quad as two triangles in the TL, TR, BR, BL winding; append order is
    /// paint order within the run. `rotation` spins the corners clockwise about the rect centre,
    /// UVs riding along; `to_world` maps y-down screen px into the camera's y-up, centred space.
    fn push_quad(
        &mut self,
        rect: Rect,
        uv: UvRect,
        colors: [[f32; 4]; 4],
        rotation: f32,
        to_world: impl Fn(Vec2) -> Vec2,
    ) {
        let [tl, tr, br, bl] = uv.corners;
        let mut corners = [
            (Vec2::new(rect.min.x, rect.min.y), Vec2::from(tl)),
            (Vec2::new(rect.max.x, rect.min.y), Vec2::from(tr)),
            (Vec2::new(rect.max.x, rect.max.y), Vec2::from(br)),
            (Vec2::new(rect.min.x, rect.max.y), Vec2::from(bl)),
        ];
        if rotation != 0.0 {
            // Clockwise on a y-down screen is the standard CCW matrix in y-down coordinates.
            let (sin, cos) = rotation.sin_cos();
            let center = (rect.min + rect.max) * 0.5;
            for (p, _) in &mut corners {
                let d = *p - center;
                *p = center + Vec2::new(d.x * cos - d.y * sin, d.x * sin + d.y * cos);
            }
        }
        self.push_corners(corners, colors, to_world);
    }

    /// Append four screen corners with their UVs as the fan `(0,1,2)(0,2,3)`.
    fn push_corners(
        &mut self,
        corners: [(Vec2, Vec2); 4],
        colors: [[f32; 4]; 4],
        to_world: impl Fn(Vec2) -> Vec2,
    ) {
        let base = self.positions.len() as u32;
        for ((p, t), color) in corners.into_iter().zip(colors) {
            let w = to_world(p);
            self.positions.push([w.x, w.y, 0.0]);
            self.uvs.push([t.x, t.y]);
            self.colors.push(color);
        }
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// `WOW_UI_COST=1` also logs the frame's [`UiQuadMaterial`] asset events: bevy re-prepares a
/// material (a bind group and a uniform buffer, on the render thread) for exactly each `Added` or
/// `Modified`. It reads zero on a settled frame, pulsing glow or not; a line there is a material
/// rebuilt for something other than a new texture, a regression.
fn count_material_events(
    mut events: MessageReader<AssetEvent<UiQuadMaterial>>,
    materials: Res<Assets<UiQuadMaterial>>,
    server: Res<AssetServer>,
    mut named: Local<u32>,
) {
    let (mut added, mut modified, mut unused) = (0usize, 0usize, 0usize);
    for event in events.read() {
        match event {
            AssetEvent::Added { .. } => added += 1,
            AssetEvent::Modified { id } => {
                modified += 1;
                // The first hundred name themselves: the texture the rewritten material binds.
                if *named < 100 {
                    *named += 1;
                    if let Some(m) = materials.get(*id) {
                        let path = m
                            .texture
                            .as_ref()
                            .and_then(|t| server.get_path(t.id()))
                            .map(|p| p.to_string());
                        info!("[ui-mat] modified {id:?} texture={path:?}");
                    }
                }
            }
            AssetEvent::Removed { .. } | AssetEvent::Unused { .. } => unused += 1,
            AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }
    if added + modified + unused > 0 {
        info!("[ui-mat] added={added} modified={modified} unused={unused}");
    }
}

/// A slot's place counted in packed draws: `runs[..at]`'s non-empty runs, an empty run packing
/// none.
fn packed_before(runs: &[Run], at: usize) -> u32 {
    runs[..at.min(runs.len())]
        .iter()
        .filter(|r| !r.indices.is_empty())
        .count() as u32
}

/// The quad pass's production sort over both lanes: every quad by layer, then `z_key`, stable so
/// equal keys keep producer order, the base lane before the append lane.
pub(crate) fn sort_quads<'a>(
    base: &'a [UiQuad],
    overlays: &'a [UiQuad],
) -> Vec<(Option<usize>, &'a UiQuad)> {
    let mut sorted: Vec<(Option<usize>, &UiQuad)> = base
        .iter()
        .enumerate()
        .map(|(i, q)| (Some(i), q))
        .chain(overlays.iter().map(|q| (None, q)))
        .collect();
    sorted.sort_by_key(|(_, q)| crate::ui_host::screen_layer::paint_key(q.layer, q.z_key));
    sorted
}

/// The rebuild's state across frames, so incremental overlay moves and base-lane colour patches
/// update the packed vertex buffer in place without re-sorting or re-splitting runs.
#[derive(Default)]
struct BatchPools {
    /// Base-lane quad index to its first vertex in [`UiDrawData::vertices`]; `None` if clipped.
    quad_map: Vec<Option<u32>>,
    /// Per append-lane entry: `(run_slot, first_vertex)` when that overlay fills its run alone.
    overlay_slot: Vec<Option<(u32, u32)>>,
    /// The append lane as of the last rebuild or incremental pan.
    overlay_base: Vec<UiQuad>,
    /// The window size the last rebuild mapped to world space with.
    window: Vec2,
}

/// The [`UiQuadMaterial::uv_clamp`] that clamps neither axis: `min > max` turns an axis off.
const UV_CLAMP_OFF: Vec4 = Vec4::new(1.0, 1.0, 0.0, 0.0);

/// Clear the published UI frame and incremental tracking state.
fn retire_frame(pools: &mut BatchPools, frame: &mut UiDrawFrame) {
    pools.quad_map.clear();
    pools.overlay_slot.clear();
    pools.overlay_base.clear();
    if !frame.geom.draws.is_empty() || !frame.vertices.is_empty() {
        frame.vertices = Arc::default();
        frame.geom = Arc::default();
        frame.vert_gen = frame.vert_gen.wrapping_add(1);
        frame.geom_gen = frame.geom_gen.wrapping_add(1);
    }
}

/// Screen-space quad corners (TL, TR, BR, BL) rotated clockwise about `rect.center()`, mapped to
/// `PlayerUiCamera` y-up centred world space.
fn quad_world_positions(rect: Rect, rotation: f32, window: Vec2) -> [[f32; 2]; 4] {
    let mut pts = [
        Vec2::new(rect.min.x, rect.min.y),
        Vec2::new(rect.max.x, rect.min.y),
        Vec2::new(rect.max.x, rect.max.y),
        Vec2::new(rect.min.x, rect.max.y),
    ];
    if rotation != 0.0 {
        let (sin, cos) = rotation.sin_cos();
        let center = (rect.min + rect.max) * 0.5;
        for p in &mut pts {
            let d = *p - center;
            *p = center + Vec2::new(d.x * cos - d.y * sin, d.x * sin + d.y * cos);
        }
    }
    let (half_w, half_h) = (window.x * 0.5, window.y * 0.5);
    pts.map(|p| [p.x - half_w, half_h - p.y])
}

/// Incremental overlay pan/turn: when the append lane differs from the last frame only by quads
/// that each fill a run alone and moved or turned (a walking unit's minimap blip, the player
/// arrow), update their four vertices in [`UiDrawFrame`] directly without a full rebuild.
fn pan_overlays_frame(
    pools: &mut BatchPools,
    overlays: &[UiQuad],
    window: Option<Vec2>,
    frame: &mut UiDrawFrame,
) -> bool {
    let Some(window) =
        window.filter(|w| *w == pools.window && overlays.len() == pools.overlay_base.len())
    else {
        return false;
    };
    let mut updates: Vec<(usize, u32)> = Vec::new();
    for (i, (now, then)) in overlays.iter().zip(&pools.overlay_base).enumerate() {
        if now == then {
            continue;
        }
        if now.moved_from(then).is_none() {
            return false;
        }
        let Some((_, first_vertex)) = pools.overlay_slot.get(i).copied().flatten() else {
            return false;
        };
        updates.push((i, first_vertex));
    }
    if !updates.is_empty() {
        let vertices = Arc::make_mut(&mut frame.vertices);
        for (i, first_vertex) in updates {
            let q = &overlays[i];
            let pos = quad_world_positions(q.rect, q.rotation, window);
            let v0 = first_vertex as usize;
            if let Some(verts) = vertices.get_mut(v0..v0 + 4) {
                for (v, p) in verts.iter_mut().zip(pos) {
                    v.pos = p;
                }
            }
            pools.overlay_base[i] = q.clone();
        }
        frame.vert_gen = frame.vert_gen.wrapping_add(1);
    }
    true
}

/// Write a colour-only change into the packed vertex buffer in place, no rebuild.
fn apply_colour_patch_frame(
    pools: &BatchPools,
    frame: &mut UiDrawFrame,
    patch: &[(usize, [f32; 4])],
) {
    let vertices = Arc::make_mut(&mut frame.vertices);
    let mut changed = false;
    for &(i, color) in patch {
        let Some(&Some(first_vertex)) = pools.quad_map.get(i) else {
            continue; // clipped to nothing: no vertex holds it
        };
        let v0 = first_vertex as usize;
        if let Some(verts) = vertices.get_mut(v0..v0 + 4) {
            for v in verts {
                v.color = color;
            }
            changed = true;
        }
    }
    if changed {
        frame.vert_gen = frame.vert_gen.wrapping_add(1);
    }
}

fn ui_mesh_frozen() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_FREEZE_UI_MESH").is_some())
}

static UI_DIFF: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("WOW_UI_DIFF").is_some());

static UI_PROBE: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var("WOW_UI_PROBE").as_deref() == Ok("1"));

/// A rebuild's render-side cost, phases in µs: the sort, clip, split and buffer pack that the
/// script-side `[ui-cost]` phases do not see. Its own resource, not a `UiFrameCost` field: the two
/// systems are unordered in `Update`, and whichever ran second would wipe a shared field.
#[derive(Resource, Default, Clone)]
pub(crate) struct UiMeshCost {
    pub(crate) rebuilt: bool,
    pub(crate) total: u128,
    pub(crate) sort: u128,
    pub(crate) split: u128,
    pub(crate) write: u128,
    pub(crate) quads: usize,
    pub(crate) runs: usize,
    pub(crate) rewrites: usize,
}

fn rebuild_ui_mesh(
    mut quads: ResMut<UiQuads>,
    mut frame: ResMut<UiDrawFrame>,
    mut pools: Local<BatchPools>,
    white: Option<Res<UiWhiteTexture>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    pass: Option<Res<crate::ui_host::script::UiPassState>>,
    mut mesh_cost: ResMut<UiMeshCost>,
    cost_wanted: Res<crate::ui_host::script::UiCostWanted>,
) {
    // The meter is off unless asked (the hover recorder, `WOW_UI_COST=1`): one bool test.
    let cost_on = cost_wanted.0 || crate::ui_host::script::extract::ui_cost_enabled();
    *mesh_cost = UiMeshCost::default();
    let t_rebuild = cost_on.then(std::time::Instant::now);
    let mut t_mark = t_rebuild;
    let mut lap = move || -> u128 {
        if !cost_on {
            return 0;
        }
        t_mark
            .replace(std::time::Instant::now())
            .map_or(0, |t| t.elapsed().as_micros())
    };
    let q = quads.as_mut();
    let window_size = crate::ui_host::script::frame_raster(pass.as_deref(), windows.single().ok())
        .map(|r| r.logical);
    if !q.dirty
        && (q.overlays == q.last_overlays
            || pan_overlays_frame(&mut pools, &q.overlays, window_size, &mut frame))
    {
        if q.overlays != q.last_overlays {
            q.last_overlays.clone_from(&q.overlays);
        }
        if !q.colour_patch.is_empty() {
            let patch = std::mem::take(&mut q.colour_patch);
            apply_colour_patch_frame(&pools, &mut frame, &patch);
        }
        return;
    }
    // A rebuild writes every colour from the quads themselves.
    q.colour_patch.clear();
    // `WOW_UI_DIFF=1`: names what re-triggered the rebuild, the base lane's dirty flag or the
    // first differing overlay quad.
    if *UI_DIFF {
        if q.dirty {
            eprintln!("[ui-diff] BASE lane dirty");
        } else {
            let i = q
                .overlays
                .iter()
                .zip(&q.last_overlays)
                .position(|(a, b)| a != b);
            match i {
                Some(i) => {
                    let (a, b) = (&q.overlays[i], &q.last_overlays[i]);
                    eprintln!(
                        "[ui-diff] overlay {i}/{} differs: tex={:?} rect {:?} -> {:?} uv_changed={} color_changed={}",
                        q.overlays.len(),
                        a.texture.as_ref().and_then(|t| t.path()),
                        b.rect,
                        a.rect,
                        a.uv != b.uv,
                        a.color != b.color,
                    );
                }
                None => eprintln!(
                    "[ui-diff] overlay COUNT changed: {} -> {}",
                    q.last_overlays.len(),
                    q.overlays.len()
                ),
            }
        }
    }
    q.dirty = false;
    q.last_overlays.clone_from(&q.overlays);

    let (Ok(window), Some(white)) = (windows.single(), white) else {
        retire_frame(&mut pools, &mut frame);
        return;
    };
    let lanes_empty = q.quads.is_empty() && q.overlays.is_empty();
    if lanes_empty {
        retire_frame(&mut pools, &mut frame);
        return;
    }

    // Screen px (y-down, top-left origin) to the camera's world space (y-up, centred): the default
    // `OrthographicProjection`, one unit per logical px.
    let (half_w, half_h) = (window.width() * 0.5, window.height() * 0.5);
    let to_world = move |p: Vec2| Vec2::new(p.x - half_w, half_h - p.y);

    // Stable, so equal keys keep producer order, the base lane before the append lane.
    let sorted = sort_quads(&q.quads, &q.overlays);
    // An overlay's index in its lane, by address: the lane's entries are distinct elements.
    let overlay_at = |p: &UiQuad| {
        let at = std::ptr::from_ref(p);
        q.overlays
            .as_ptr_range()
            .contains(&at)
            .then(|| (at as usize - q.overlays.as_ptr() as usize) / std::mem::size_of::<UiQuad>())
    };
    // Per run: its quad count, and the one overlay when that is the whole run.
    let mut run_members: Vec<(u32, Option<usize>)> = Vec::new();
    // Base quad -> (run_idx, run_local_vertex).
    let mut placed: Vec<Option<(u32, u32)>> = vec![None; q.quads.len()];
    let n_sorted = sorted.len();
    let us_sort = lap();

    // `WOW_UI_PROBE=1`: every quad's screen rect on each rebuild; the last block is current.
    if *UI_PROBE {
        info!(
            "ui probe: window {}x{} logical",
            window.width(),
            window.height()
        );
        for (_, q) in &sorted {
            info!(
                "ui probe: [{:.0},{:.0} {:.0}x{:.0}] tex={} z={:x}",
                q.rect.min.x,
                q.rect.min.y,
                q.rect.width(),
                q.rect.height(),
                q.texture.as_ref().map_or_else(
                    || "-".into(),
                    |h| {
                        h.path()
                            .map_or_else(|| format!("{:?}", h.id()), |p| p.to_string())
                    }
                ),
                q.z_key
            );
        }
    }

    // The glue scene clears the screen before it draws (`0x6813b0` at `0x4e61ad`), so the quads
    // under it are gone; the scene itself is the pass's ground
    // ([`crate::ui_host::world_backdrop`]).
    let ground = sorted
        .iter()
        .rposition(|(_, q)| q.model == Some(ModelSlot::GlueScene))
        .map_or(0, |g| g + 1);
    // Split into contiguous runs, clipping each quad on the way in; a quad clipped to nothing is
    // never pushed and does not break a run. A model frame breaks it: its scene draws between the
    // runs before and after it (`0x95fc30`).
    let mut runs: Vec<Run> = Vec::new();
    let mut slots: Vec<(usize, ModelSlot)> = Vec::new();
    let mut split = false;
    for (base_index, q) in sorted.into_iter().skip(ground) {
        if let Some(slot) = q.model {
            if slot != ModelSlot::GlueScene {
                slots.push((runs.len(), slot));
                split = true;
            }
            continue;
        }
        // Explicit corners (the cooldown pie's wedge, an animation's turned quad) are exact: no
        // clip, rotation or reprojection.
        let plain = if q.corners.is_none() {
            match q.clip {
                Some(clip) => match clip_quad(q.rect, q.uv, clip) {
                    Some(pair) => Some(pair),
                    None => continue,
                },
                None => Some((q.rect, q.uv)),
            }
        } else {
            None
        };
        let texture = q.texture.clone().unwrap_or_else(|| white.0.clone());
        let same_run = !std::mem::take(&mut split)
            && runs.last().is_some_and(|r| {
                (r.texture == texture || one_texture_probe())
                    && r.additive == q.additive
                    && r.circular == q.circular
                    && r.desaturated == q.desaturated
                    && r.premultiplied == q.premultiplied
                    && r.gamma_texel == q.gamma_texel
                    && r.alpha_test == q.alpha_test
                    && r.mask == q.mask
                    && r.uv_clamp == q.uv_clamp
            });
        if !same_run {
            runs.push(Run::new(texture, q));
            run_members.push((0, None));
        }
        if let Some(m) = run_members.last_mut() {
            m.0 += 1;
            m.1 = if m.0 == 1 { overlay_at(q) } else { None };
        }
        if let Some(i) = base_index {
            placed[i] = Some((
                (runs.len() - 1) as u32,
                runs.last().map_or(0, |r| r.positions.len()) as u32,
            ));
        }
        let run = runs.last_mut().unwrap();
        match (q.corners, plain) {
            (Some(c), _) => {
                let [tl, tr, br, bl] = q.uv.corners;
                run.push_corners(
                    [
                        (c[0], Vec2::from(tl)),
                        (c[1], Vec2::from(tr)),
                        (c[2], Vec2::from(br)),
                        (c[3], Vec2::from(bl)),
                    ],
                    vertex_colors(q, q.rect),
                    to_world,
                );
            }
            (None, Some((rect, uv))) => {
                let colors = vertex_colors(q, rect);
                run.push_quad(rect, uv, colors, q.rotation, to_world);
            }
            (None, None) => unreachable!("plain is Some when corners is None"),
        }
    }

    let us_split = lap();
    let total_verts: usize = runs.iter().map(|r| r.positions.len()).sum();
    let total_indices: usize = runs.iter().map(|r| r.indices.len()).sum();
    let mut vertices = Vec::with_capacity(total_verts);
    let slots: Vec<UiSlotDraw> = slots
        .into_iter()
        .map(|(at, slot)| UiSlotDraw {
            after_draw: packed_before(&runs, at),
            slot,
        })
        .collect();
    let mut geom = UiDrawGeom {
        indices: Vec::with_capacity(total_indices),
        gpu_runs: Vec::with_capacity(runs.len()),
        draws: Vec::with_capacity(runs.len()),
        slots,
    };
    let scale = window.scale_factor();
    let mut run_vertex_base: Vec<Option<u32>> = vec![None; runs.len()];
    let mut overlay_slots: Vec<Option<(u32, u32)>> = vec![None; q.overlays.len()];

    for (i, run) in runs.into_iter().enumerate() {
        if run.indices.is_empty() {
            continue;
        }
        let slot = geom.draws.len() as u32;
        let v_base = vertices.len() as u32;
        let index_start = geom.indices.len() as u32;
        run_vertex_base[i] = Some(v_base);

        if let Some(o) = run_members.get(i).and_then(|&(_, o)| o) {
            overlay_slots[o] = Some((slot, v_base));
        }

        let (mask_rect, mask) = match &run.mask {
            Some(m) => (
                [
                    m.rect.min.x * scale,
                    m.rect.min.y * scale,
                    m.rect.max.x * scale,
                    m.rect.max.y * scale,
                ],
                Some(m.texture.clone()),
            ),
            None => ([0.0, 0.0, -1.0, -1.0], None),
        };
        if *UI_PROBE && run.mask.is_some() {
            info!(
                "ui probe: masked run {i}: mask_rect={mask_rect:?} scale={scale} tex={:?}",
                run.mask.as_ref().map(|m| m.texture.id())
            );
        }
        let uv_clamp = run.uv_clamp.unwrap_or(UV_CLAMP_OFF.to_array());
        let flags = UiRunGpu::pack_flags(
            run.additive,
            run.circular,
            run.desaturated,
            run.premultiplied,
            run.gamma_texel,
        );
        for ((pos, uv), color) in run.positions.into_iter().zip(run.uvs).zip(run.colors) {
            vertices.push(UiVertex {
                pos: [pos[0], pos[1]],
                uv,
                color,
            });
        }
        geom.indices
            .extend(run.indices.into_iter().map(|idx| idx + v_base));
        let index_count = geom.indices.len() as u32 - index_start;
        geom.gpu_runs.push(UiRunGpu {
            mask_rect,
            uv_clamp,
            flags,
            alpha_ref: run.alpha_test.unwrap_or(0.0),
            pan: [0.0, 0.0],
        });
        geom.draws.push(UiRunDraw {
            index_start,
            index_count,
            texture: run.texture,
            mask,
        });
    }

    let used = geom.draws.len();
    if !(ui_mesh_frozen() && !frame.geom.draws.is_empty()) {
        frame.vertices = Arc::new(vertices);
        frame.geom = Arc::new(geom);
        frame.vert_gen = frame.vert_gen.wrapping_add(1);
        frame.geom_gen = frame.geom_gen.wrapping_add(1);
    }

    pools.overlay_slot = overlay_slots;
    pools.overlay_base.clone_from(&q.overlays);
    pools.window = Vec2::new(window.width(), window.height());
    pools.quad_map = placed
        .into_iter()
        .map(|p| p.and_then(|(run, local_v)| run_vertex_base[run as usize].map(|b| b + local_v)))
        .collect();
    if cost_on {
        let us_write = lap();
        *mesh_cost = UiMeshCost {
            rebuilt: true,
            total: t_rebuild.map_or(0, |t| t.elapsed().as_micros()),
            sort: us_sort,
            split: us_split,
            write: us_write,
            quads: n_sorted,
            runs: used,
            rewrites: used,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rebuild in isolation: real resources, no renderer.
    fn rebuild_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<UiQuads>()
            .init_resource::<UiDrawFrame>()
            .init_resource::<UiMeshCost>()
            .init_resource::<crate::ui_host::script::UiCostWanted>()
            .insert_resource(UiWhiteTexture(Handle::default()))
            .add_systems(Update, rebuild_ui_mesh);
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        let mut quads = app.world_mut().resource_mut::<UiQuads>();
        quads.quads.push(UiQuad {
            rect: Rect::new(0.0, 0.0, 64.0, 64.0),
            ..default()
        });
        quads.dirty = true;
        app
    }

    /// The WorldFrame's region mirrored ÷G44/÷G48 is the viewport, inclusive. The last row is a
    /// measured unit two thirds of a screen below the bottom edge.
    #[test]
    fn the_accept_region_is_the_viewport_inclusive() {
        let vp = Vec2::new(1440.0, 810.0);
        let rect = WorldRect::whole(&benilla_world::camera_step::window_info(&Window {
            resolution: UVec2::new(1440, 810).into(),
            ..default()
        }));
        assert!(rect.holds(Vec2::new(720.0, 405.0)));
        assert!(rect.holds(Vec2::ZERO), "the corner is in view");
        assert!(rect.holds(vp), "so is the far corner");
        for out in [
            Vec2::new(-0.5, 405.0),
            Vec2::new(1440.5, 405.0),
            Vec2::new(720.0, -0.5),
            Vec2::new(720.0, 810.5),
            Vec2::new(1409.0, 1332.0),
        ] {
            assert!(!rect.holds(out), "{out:?} is not on screen");
        }
    }

    /// Every vertex colour in the published [`UiDrawFrame`].
    fn frame_colors(app: &App) -> Vec<[f32; 4]> {
        app.world()
            .resource::<UiDrawFrame>()
            .vertices
            .iter()
            .map(|v| v.color)
            .collect()
    }

    fn batches(app: &App) -> usize {
        app.world().resource::<UiDrawFrame>().run_count()
    }

    /// A colour-only frame patches the packed vertices to exactly what a rebuild of the same quads
    /// paints.
    #[test]
    fn a_colour_patch_paints_what_a_rebuild_paints() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let green = [0.0, 1.0, 0.0, 0.5];
        let quads_with = |colors: [[f32; 4]; 3]| -> Vec<UiQuad> {
            colors
                .iter()
                .enumerate()
                .map(|(i, &color)| UiQuad {
                    rect: Rect::new(i as f32 * 40.0, 0.0, i as f32 * 40.0 + 32.0, 32.0),
                    z_key: i as u64,
                    color,
                    ..default()
                })
                .collect()
        };
        let fresh = |colors| {
            let mut app = rebuild_app();
            let mut q = app.world_mut().resource_mut::<UiQuads>();
            q.quads = quads_with(colors);
            q.dirty = true;
            app.update();
            frame_colors(&app)
        };
        let mut app = rebuild_app();
        {
            let mut q = app.world_mut().resource_mut::<UiQuads>();
            q.quads = quads_with([red, red, green]);
            q.dirty = true;
        }
        app.update();
        for (step, colors) in [[red, red, red], [red, green, red], [green, green, green]]
            .into_iter()
            .enumerate()
        {
            {
                let mut q = app.world_mut().resource_mut::<UiQuads>();
                let patch: Vec<(usize, [f32; 4])> = colors
                    .iter()
                    .enumerate()
                    .filter(|(i, c)| q.quads[*i].color != **c)
                    .map(|(i, c)| (i, *c))
                    .collect();
                for &(i, c) in &patch {
                    q.quads[i].color = c;
                }
                q.colour_patch = patch;
                assert!(!q.dirty);
            }
            app.update();
            assert_eq!(frame_colors(&app), fresh(colors), "step {step}");
        }
    }

    /// Dropping a quad releases its image handle on the next rebuild (no persistent material cache
    /// pinning retired textures).
    #[test]
    fn a_removed_image_is_not_retained_by_the_frame() {
        let mut app = rebuild_app();
        let art = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_fill(
                Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                &[255; 4],
                TextureFormat::Rgba8Unorm,
                RenderAssetUsages::default(),
            ));
        let art_id = art.id();
        {
            let mut q = app.world_mut().resource_mut::<UiQuads>();
            q.quads.push(UiQuad {
                rect: Rect::new(0.0, 0.0, 32.0, 32.0),
                texture: Some(art.clone()),
                ..default()
            });
            q.dirty = true;
        }
        app.update();
        assert!(
            app.world()
                .resource::<UiDrawFrame>()
                .geom
                .draws
                .iter()
                .any(|d| d.texture.id() == art_id),
            "the textured quad must appear in the draw frame"
        );

        drop(art);
        {
            let mut q = app.world_mut().resource_mut::<UiQuads>();
            q.quads.retain(|quad| quad.texture.is_none());
            q.dirty = true;
        }
        app.update();
        assert!(
            !app.world()
                .resource::<UiDrawFrame>()
                .geom
                .draws
                .iter()
                .any(|d| d.texture.id() == art_id),
            "retired image must not remain pinned in UiDrawFrame"
        );
    }

    /// The greyscale is a per-run flag: merged, the first quad would decide both (a talent tree
    /// greying in blocks).
    #[test]
    fn desaturation_splits_the_run_and_lands_on_the_run_flags() {
        let mut app = rebuild_app();
        let mut quads = app.world_mut().resource_mut::<UiQuads>();
        quads.quads.push(UiQuad {
            rect: Rect::new(64.0, 0.0, 128.0, 64.0),
            z_key: 1,
            desaturated: true,
            ..default()
        });
        quads.dirty = true;
        app.update();
        assert_eq!(
            batches(&app),
            2,
            "a desaturated quad cannot share a run with a full-colour one"
        );
        let mut flags: Vec<u32> = app
            .world()
            .resource::<UiDrawFrame>()
            .geom
            .gpu_runs
            .iter()
            .map(|r| (r.flags >> 2) & 1)
            .collect();
        flags.sort_unstable();
        assert_eq!(
            flags,
            vec![0, 1],
            "one run greys and one does not — the flag the shader branches on"
        );
    }

    /// First vertex world position of run `slot`.
    fn run_first_pos(app: &App, slot: usize) -> Vec2 {
        let frame = app.world().resource::<UiDrawFrame>();
        let idx = frame.geom.indices[frame.geom.draws[slot].index_start as usize] as usize;
        Vec2::from(frame.vertices[idx].pos)
    }

    /// A walking unit's blip moves one overlay quad alone in its run: its vertices update in place
    /// without a rebuild, to where a full rebuild puts them, and any other overlay change still
    /// rebuilds.
    #[test]
    fn a_lone_moving_overlay_pans_without_a_rebuild() {
        let mut app = rebuild_app();
        app.world_mut()
            .resource_mut::<crate::ui_host::script::UiCostWanted>()
            .0 = true;
        let blip = UiQuad {
            rect: Rect::new(100.0, 100.0, 108.0, 108.0),
            additive: true, // its own run, apart from the white base quad
            z_key: 1,
            ..default()
        };
        app.world_mut()
            .resource_mut::<UiQuads>()
            .overlays
            .push(blip.clone());
        app.update();
        assert_eq!(batches(&app), 2);
        let base_pos = run_first_pos(&app, 1);

        let moved = |dx: f32, dy: f32| UiQuad {
            rect: Rect::from_corners(
                blip.rect.min + Vec2::new(dx, dy),
                blip.rect.max + Vec2::new(dx, dy),
            ),
            ..blip.clone()
        };
        app.world_mut().resource_mut::<UiQuads>().overlays = vec![moved(3.0, 2.0)];
        app.update();
        assert!(
            !app.world().resource::<UiMeshCost>().rebuilt,
            "a pan, no rebuild"
        );
        let panned = run_first_pos(&app, 1);
        assert_eq!(panned - base_pos, Vec2::new(3.0, -2.0));

        // A blip rebuilt about its moving centre drifts in its size's last bits: still a pan.
        let mut drifted = moved(5.0, 4.0);
        drifted.rect.max.x += 1e-5;
        app.world_mut().resource_mut::<UiQuads>().overlays = vec![drifted];
        app.update();
        assert!(
            !app.world().resource::<UiMeshCost>().rebuilt,
            "a drifted size still pans"
        );
        assert_eq!(run_first_pos(&app, 1) - base_pos, Vec2::new(5.0, -4.0));
        app.world_mut().resource_mut::<UiQuads>().overlays = vec![moved(3.0, 2.0)];
        app.update();

        // A full rebuild of the same lanes lands the run at the exact same vertex positions.
        app.world_mut().resource_mut::<UiQuads>().dirty = true;
        app.update();
        assert!(app.world().resource::<UiMeshCost>().rebuilt);
        assert_eq!(run_first_pos(&app, 1), panned);

        // A recoloured overlay is no move: it rebuilds.
        let mut red = moved(3.0, 2.0);
        red.color = [1.0, 0.0, 0.0, 1.0];
        app.world_mut().resource_mut::<UiQuads>().overlays = vec![red];
        app.update();
        assert!(app.world().resource::<UiMeshCost>().rebuilt);
    }

    /// A rebuild that places a lone overlay leaves it where it was drawn, so a later frame that
    /// moves only another overlay keeps the unchanged one put.
    #[test]
    fn an_unchanged_overlay_panned_by_a_rebuild_stays_put() {
        let mut app = rebuild_app();
        app.world_mut()
            .resource_mut::<crate::ui_host::script::UiCostWanted>()
            .0 = true;
        let blip = UiQuad {
            rect: Rect::new(100.0, 100.0, 108.0, 108.0),
            additive: true,
            z_key: 1,
            ..default()
        };
        let other = UiQuad {
            rect: Rect::new(200.0, 200.0, 220.0, 220.0),
            desaturated: true,
            z_key: 2,
            ..default()
        };
        let moved = |q: &UiQuad, dx: f32, dy: f32| UiQuad {
            rect: Rect::from_corners(
                q.rect.min + Vec2::new(dx, dy),
                q.rect.max + Vec2::new(dx, dy),
            ),
            ..q.clone()
        };
        let set = |app: &mut App, overlays: Vec<UiQuad>| {
            app.world_mut().resource_mut::<UiQuads>().overlays = overlays;
            app.update();
        };
        set(&mut app, vec![blip.clone(), other.clone()]);
        assert_eq!(batches(&app), 3);
        let base_pos = run_first_pos(&app, 1);
        set(&mut app, vec![moved(&blip, 3.0, 2.0), other.clone()]);
        assert!(!app.world().resource::<UiMeshCost>().rebuilt);
        assert_eq!(run_first_pos(&app, 1) - base_pos, Vec2::new(3.0, -2.0));

        app.world_mut().resource_mut::<UiQuads>().dirty = true;
        set(&mut app, vec![moved(&blip, 3.0, 2.0), other.clone()]);
        assert!(app.world().resource::<UiMeshCost>().rebuilt);
        assert_eq!(run_first_pos(&app, 1) - base_pos, Vec2::new(3.0, -2.0));

        set(
            &mut app,
            vec![moved(&blip, 3.0, 2.0), moved(&other, 1.0, 0.0)],
        );
        assert!(
            !app.world().resource::<UiMeshCost>().rebuilt,
            "a pan, no rebuild"
        );
        assert_eq!(
            run_first_pos(&app, 1) - base_pos,
            Vec2::new(3.0, -2.0),
            "the unchanged blip stays where it is drawn"
        );
    }

    /// The player arrow turns one overlay quad alone in its run: its four vertices spin about its
    /// centre in place without a rebuild, and a turn back restores them.
    #[test]
    fn a_lone_turning_overlay_spins_without_a_rebuild() {
        let mut app = rebuild_app();
        app.world_mut()
            .resource_mut::<crate::ui_host::script::UiCostWanted>()
            .0 = true;
        let arrow = UiQuad {
            rect: Rect::new(100.0, 100.0, 120.0, 120.0),
            additive: true,
            z_key: 1,
            ..default()
        };
        app.world_mut()
            .resource_mut::<UiQuads>()
            .overlays
            .push(arrow.clone());
        app.update();
        assert_eq!(batches(&app), 2);
        let corners_of = |app: &App| -> [Vec2; 4] {
            let frame = app.world().resource::<UiDrawFrame>();
            let start = frame.geom.indices[frame.geom.draws[1].index_start as usize] as usize;
            std::array::from_fn(|k| Vec2::from(frame.vertices[start + k].pos))
        };
        let home = corners_of(&app);
        let center = (home[0] + home[2]) * 0.5;

        let mut turned = arrow.clone();
        turned.rotation = std::f32::consts::FRAC_PI_2;
        app.world_mut().resource_mut::<UiQuads>().overlays = vec![turned];
        app.update();
        assert!(
            !app.world().resource::<UiMeshCost>().rebuilt,
            "a turn, no rebuild"
        );
        let spun = corners_of(&app);
        // Clockwise 90 deg on screen: TL moves to TR.
        assert!((spun[0] - home[1]).length() < 1e-3);
        assert!(((spun[0] + spun[2]) * 0.5 - center).length() < 1e-3);

        app.world_mut().resource_mut::<UiQuads>().overlays = vec![arrow];
        app.update();
        assert!(!app.world().resource::<UiMeshCost>().rebuilt);
        let back = corners_of(&app);
        for (a, b) in back.iter().zip(home.iter()) {
            assert!((*a - *b).length() < 1e-3, "back at its base");
        }
    }

    // PlayerFrameTexture's `<TexCoords left="1.0" right="0.09375">` (`PlayerFrame.xml:56`) must
    // reach the vertex buffer mirrored; a normalizing `Rect` would un-mirror the ring.
    #[test]
    fn mirrored_tex_coords_emit_unnormalized_corners() {
        // `[left, right, top, bottom]` as the extract hands them over.
        let uv = UvRect::from_tex_coords([1.0, 0.09375, 0.0, 0.78125]);
        let [tl, tr, br, bl] = uv.corners;
        assert!(
            tl[0] > tr[0],
            "mirror preserved: TL.u {} > TR.u {}",
            tl[0],
            tr[0]
        );
        assert_eq!(tl, [1.0, 0.0]);
        assert_eq!(tr, [0.09375, 0.0]);
        assert_eq!(br, [0.09375, 0.78125]);
        assert_eq!(bl, [1.0, 0.78125]);
    }

    #[test]
    fn clip_preserves_mirrored_uv() {
        let uv = UvRect::from_tex_coords([1.0, 0.09375, 0.0, 0.78125]);
        let rect = Rect::new(0.0, 0.0, 100.0, 100.0);
        let clip = Rect::new(0.0, 0.0, 50.0, 100.0);
        let (crect, cuv) =
            clip_quad(rect, uv, clip).expect("left half is a non-empty intersection");
        assert_eq!(crect, Rect::new(0.0, 0.0, 50.0, 100.0));
        let [tl, tr, ..] = cuv.corners;
        assert!(
            tl[0] > tr[0],
            "mirror survives clip: TL.u {} > TR.u {}",
            tl[0],
            tr[0]
        );
        assert_eq!(tl[0], 1.0);
        assert!((tr[0] - 0.546_875).abs() < 1e-6); // lerp(1.0, 0.09375, 0.5)
        assert_eq!(tl[1], 0.0);
        assert_eq!(cuv.corners[3][1], 0.78125); // BL.v
    }

    /// A gradient quad cut to half its width takes the colours at the cut, as it does the UVs.
    #[test]
    fn a_clipped_gradient_takes_the_colours_at_the_cut() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let clear_blue = [0.0, 0.0, 1.0, 0.0];
        let mut app = rebuild_app();
        app.world_mut().resource_mut::<UiQuads>().quads = vec![UiQuad {
            rect: Rect::new(0.0, 0.0, 200.0, 50.0),
            gradient: Some(Box::new([red, clear_blue, clear_blue, red])),
            ..default()
        }];
        app.update();
        assert_eq!(frame_colors(&app), [red, clear_blue, clear_blue, red]);

        let mut quads = app.world_mut().resource_mut::<UiQuads>();
        quads.quads[0].clip = Some(Rect::new(0.0, 0.0, 100.0, 50.0));
        quads.dirty = true;
        app.update();
        let half = [0.5, 0.0, 0.5, 0.5];
        assert_eq!(frame_colors(&app), [red, half, half, red]);
    }

    /// A colour patch writes one colour to all four vertices, so a changed gradient rebuilds.
    #[test]
    fn a_changed_gradient_is_not_a_colour_patch() {
        let plain = UiQuad::default();
        let graded = UiQuad {
            gradient: Some(Box::new([[1.0; 4]; 4])),
            ..default()
        };
        assert!(!graded.eq_but_colour(&plain) && !plain.eq_but_colour(&graded));
        assert!(graded.eq_but_colour(&graded.clone()));
    }

    /// The glue scene drops everything under its last marker, a marker breaks the run, and
    /// adjacent slots share an empty segment between them.
    #[test]
    fn model_markers_split_runs_and_leave_their_segments() {
        let mut app = rebuild_app();
        let quad = |z: u64| UiQuad {
            rect: Rect::new(0.0, 0.0, 64.0, 64.0),
            z_key: z,
            ..default()
        };
        let marker = |z: u64, slot: ModelSlot| UiQuad {
            z_key: z,
            model: Some(slot),
            ..default()
        };
        let mut quads = app.world_mut().resource_mut::<UiQuads>();
        quads.quads = vec![
            quad(0),
            marker(1, ModelSlot::GlueScene),
            marker(2, ModelSlot::Booth("inspect")),
            quad(3),
            marker(4, ModelSlot::GlueScene),
            quad(5),
            marker(6, ModelSlot::Booth("paperdoll")),
            quad(7),
            marker(8, ModelSlot::Booth("tabard")),
            marker(9, ModelSlot::Booth("stable")),
            quad(10),
            marker(11, ModelSlot::Booth("companion")),
            quad(12),
        ];
        quads.dirty = true;
        app.update();
        let frame = app.world().resource::<UiDrawFrame>();
        let geom = &frame.geom;
        assert_eq!(geom.draws.len(), 4, "each quad after the marker breaks");
        let slots: Vec<(u32, ModelSlot)> =
            geom.slots.iter().map(|s| (s.after_draw, s.slot)).collect();
        assert_eq!(
            slots,
            vec![
                (1, ModelSlot::Booth("paperdoll")),
                (2, ModelSlot::Booth("tabard")),
                (2, ModelSlot::Booth("stable")),
                (3, ModelSlot::Booth("companion")),
            ],
            "the quads under the last glue marker are dropped and adjacent slots keep their place"
        );
        assert_eq!(geom.segment(0), 0..1);
        assert_eq!(geom.segment(1), 1..2);
        assert_eq!(
            geom.segment(2),
            2..2,
            "between the adjacent tabard and stable slots"
        );
        assert_eq!(geom.segment(3), 2..3);
        assert_eq!(geom.segment(4), 3..4);
        assert!(
            !crate::ui_host::pass_render::queues_segment(geom, 2),
            "an empty segment queues no item"
        );
        assert!(crate::ui_host::pass_render::queues_segment(geom, 1));
    }

    /// A leading slot sits before any draw, adjacent slots share an empty segment, and an empty
    /// run packs no draw before a later slot.
    #[test]
    fn segments_handle_leading_and_adjacent_slots_and_skip_empty_runs() {
        let draw = || UiRunDraw {
            index_start: 0,
            index_count: 0,
            texture: Handle::default(),
            mask: None,
        };
        let slot = |after_draw| UiSlotDraw {
            after_draw,
            slot: ModelSlot::Booth("paperdoll"),
        };
        let geom = UiDrawGeom {
            draws: vec![draw(), draw(), draw()],
            slots: vec![slot(0), slot(0), slot(2)],
            ..default()
        };
        assert_eq!(geom.segment(0), 0..0, "a leading slot is before every draw");
        assert_eq!(geom.segment(1), 0..0, "adjacent to the leading slot");
        assert_eq!(geom.segment(2), 0..2);
        assert_eq!(geom.segment(3), 2..3);

        let empty = UiQuad::default();
        let with_indices = |indices: Vec<u32>| {
            let mut run = Run::new(Handle::default(), &empty);
            run.indices = indices;
            run
        };
        let runs = [
            with_indices(vec![0; 6]),
            with_indices(Vec::new()),
            with_indices(vec![0; 6]),
        ];
        assert_eq!(packed_before(&runs, 0), 0);
        assert_eq!(packed_before(&runs, 1), 1);
        assert_eq!(packed_before(&runs, 2), 1, "the empty run packs none");
        assert_eq!(packed_before(&runs, 3), 2);
        assert_eq!(packed_before(&runs, 9), 2);
    }

    // A backdrop top edge maps atlas u to screen Y and v to screen X reversed, so clipping the left
    // half reprojects v and leaves u.
    #[test]
    fn clip_reprojects_rotated_uv() {
        // Top edge with widthRun = 4.
        let uv = UvRect::from_corners([[0.25, 4.0], [0.25, 0.0], [0.375, 0.0], [0.375, 4.0]]);
        let rect = Rect::new(0.0, 0.0, 100.0, 16.0);
        let clip = Rect::new(0.0, 0.0, 50.0, 16.0);
        let (crect, cuv) = clip_quad(rect, uv, clip).expect("left half intersects");
        assert_eq!(crect, Rect::new(0.0, 0.0, 50.0, 16.0));
        let [tl, tr, br, bl] = cuv.corners;
        assert!((tl[0] - 0.25).abs() < 1e-6 && (tr[0] - 0.25).abs() < 1e-6);
        assert!((bl[0] - 0.375).abs() < 1e-6 && (br[0] - 0.375).abs() < 1e-6);
        assert!((tl[1] - 4.0).abs() < 1e-6, "left v kept: {}", tl[1]);
        assert!((tr[1] - 2.0).abs() < 1e-6, "right v halved: {}", tr[1]);
    }
}
