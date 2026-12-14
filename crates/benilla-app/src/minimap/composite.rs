//! The WMO-interior minimap's offscreen composite, the reference's own pipeline: tiles drawn into a
//! 256 × 256 target under an ortho half-extent of 1.5 × the view radius, cleared colour-only to
//! opaque black, blending off and alpha-tested at `GEQUAL 224/255`; the blit shows the middle
//! two-thirds, netting 1.0 × radius on screen.
//!
//! The alpha test and the target's resolution only work together: the test keeps the clear from
//! showing where two tiles meet at a shared wall, and the coarse target (0.703 yd per texel at the
//! default indoor zoom, against the bake's 0.5) minifies before the test, so a one-texel gap in
//! the bake is never sampled. Alpha-tested straight to the screen, those gaps read as black lines.

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, RenderTarget, ScalingMode};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};

use crate::portrait::MINIMAP_COMPOSITE_LAYER;
use crate::ui_pass::UiQuadMaterial;

/// The target's edge in texels. A fidelity constant, not a quality knob: a larger target samples
/// the bake's one-texel gaps and draws them as hairlines.
pub(super) const RT_SIZE: u32 = 256;

/// The target's ortho half-extent as a multiple of the on-screen view radius.
pub(super) const RT_HALF_EXTENT_SCALE: f32 = 1.5;

/// The fraction of the target's edge the blit shows, netting 1.0 × radius on screen.
pub(super) const RT_BLIT_FRACTION: f32 = 1.0 / RT_HALF_EXTENT_SCALE;

/// One tile in target space: y-up, origin at the target's centre (the player), `RT_SIZE / 2`
/// units to an edge.
pub(super) struct CompositeTile {
    pub(super) texture: Handle<Image>,
    /// Centre, in target units.
    pub(super) center: Vec2,
    /// Size, in target units.
    pub(super) size: Vec2,
    /// The placement yaw, clockwise on screen; negated into the camera's y-up frame.
    pub(super) rotation: f32,
    /// Ascending draws later (on top), matching the group sort.
    pub(super) order: usize,
}

/// This frame's interior composite, filled by [`super::emit_minimap`] for [`drive_composite`].
#[derive(Resource, Default)]
pub(super) struct MinimapComposite {
    /// `false` outdoors or with no minimap widget: the camera is off and the pool empties.
    pub(super) active: bool,
    pub(super) tiles: Vec<CompositeTile>,
}

/// Exact snapshot key of one rendered [`CompositeTile`], used to skip redundant offscreen passes
/// when the player's minimap view is stationary.
#[derive(Clone, Copy, PartialEq, Eq)]
struct TileKey {
    texture: AssetId<Image>,
    cx: u32,
    cy: u32,
    sx: u32,
    sy: u32,
    rot: u32,
    order: usize,
}

impl TileKey {
    fn of(t: &CompositeTile) -> Self {
        Self {
            texture: t.texture.id(),
            cx: t.center.x.to_bits(),
            cy: t.center.y.to_bits(),
            sx: t.size.x.to_bits(),
            sy: t.size.y.to_bits(),
            rot: t.rotation.to_bits(),
            order: t.order,
        }
    }
}

/// The composite's durable pieces: target, camera, shared quad, material cache and entity pool.
#[derive(Resource)]
pub(super) struct CompositeRig {
    /// The render target, sampled by the blit quad.
    pub(super) image: Handle<Image>,
    camera: Entity,
    quad: Handle<Mesh>,
    /// Materials by tile texture, for the building the player is in: emptied outdoors.
    materials: bevy::platform::collections::HashMap<AssetId<Image>, Handle<UiQuadMaterial>>,
    pool: Vec<Entity>,
    /// Last tile layout rendered into `image`, empty when outdoors or invalidated.
    last_tiles: Vec<TileKey>,
    /// Remaining active frames to render after a layout or texture change (2 frames ensure newly
    /// created materials/pipelines are resident before the camera sleeps).
    dirty_frames: u8,
}

/// Build the target, its camera and the shared quad once, at startup.
///
/// The target is float and un-encoded, like the portrait booths': the UI pass does its one sRGB
/// encode at the end, and un-encoded 8-bit values band. The tile draw writes the texel un-encoded
/// (the [`UiQuad::alpha_test`](crate::ui_pass::UiQuad::alpha_test) arm in `ui_quad.wgsl`) and the
/// blit quad encodes it like any other UI texture.
pub(super) fn setup_composite(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let mut image = Image::new_fill(
        Extent3d {
            width: RT_SIZE,
            height: RT_SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0; 8],
        TextureFormat::Rgba16Float,
        RenderAssetUsages::default(),
    );
    image.texture_descriptor.usage =
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | TextureUsages::RENDER_ATTACHMENT;
    let image = images.add(image);

    // A 1×1 quad at the origin, every tile a Transform of it. `pipe_warm` warms this same mesh (its
    // layout is a pipeline key axis), so both take it from one builder.
    let quad = meshes.add(crate::ui_pass::tile_quad_mesh());

    let camera = commands
        .spawn((
            Name::new("minimap composite camera"),
            Camera2d,
            // No MSAA, like the reference's plain RGBA8 target: multisampling an alpha-tested edge
            // gives partial coverage over the black clear, the grey seam this target removes.
            bevy::render::view::Msaa::Off,
            RenderLayers::layer(MINIMAP_COMPOSITE_LAYER),
            RenderTarget::Image(image.clone().into()),
            Camera {
                // The reference's clear: colour only, opaque black (mask 1). Anything the bake
                // leaves uncovered reads black, the exterior group's footprint included.
                clear_color: ClearColorConfig::Custom(Color::BLACK),
                // Off until indoors; `drive_composite` owns the switch.
                is_active: false,
                ..default()
            },
            // One target unit = one target texel, origin at the centre.
            Projection::Orthographic(OrthographicProjection {
                scaling_mode: ScalingMode::Fixed {
                    #[allow(clippy::cast_precision_loss)] // 256 is exact in f32
                    width: RT_SIZE as f32,
                    #[allow(clippy::cast_precision_loss)]
                    height: RT_SIZE as f32,
                },
                ..OrthographicProjection::default_2d()
            }),
        ))
        .id();

    commands.insert_resource(CompositeRig {
        image,
        camera,
        quad,
        materials: bevy::platform::collections::HashMap::default(),
        pool: Vec::new(),
        last_tiles: Vec::new(),
        dirty_frames: 0,
    });
}

/// Draw [`MinimapComposite`] on the composite camera: one pooled entity per tile, the shared quad
/// under a Transform with its texture's cached material. The offscreen camera sleeps once the
/// current tile layout has rendered, avoiding a redundant `Core2d` pass on stationary frames.
pub(super) fn drive_composite(
    mut composite: ResMut<MinimapComposite>,
    rig: Option<ResMut<CompositeRig>>,
    mut commands: Commands,
    mut materials: ResMut<Assets<UiQuadMaterial>>,
    // The composite's own camera, neither the world's nor a booth's, with its layer's tiles.
    mut cameras: crate::pass_now::ViewNow<
        (
            Without<benilla_world::view::WorldCamera>,
            Without<crate::portrait::BoothCam>,
        ),
        With<RenderLayers>,
    >,
    mut image_events: MessageReader<AssetEvent<Image>>,
) {
    let Some(mut rig) = rig else { return };
    if !composite.active {
        if let Some(mut cam) = cameras.camera_mut(rig.camera) {
            if cam.is_active {
                cam.is_active = false;
            }
        }
        for e in rig.pool.drain(..) {
            commands.entity(e).despawn();
        }
        composite.tiles.clear();
        // Each material holds its tile texture strongly: outdoors, the last building's go.
        rig.materials.clear();
        rig.last_tiles.clear();
        rig.dirty_frames = 0;
        image_events.clear();
        return;
    }

    let tile_image_updated = image_events.read().any(|ev| match ev {
        AssetEvent::Added { id } | AssetEvent::Modified { id } => rig.materials.contains_key(id),
        _ => false,
    });
    let layout_changed = rig.last_tiles.len() != composite.tiles.len()
        || rig
            .last_tiles
            .iter()
            .zip(composite.tiles.iter())
            .any(|(prev, tile)| *prev != TileKey::of(tile));

    if layout_changed {
        rig.last_tiles.clear();
        rig.last_tiles
            .extend(composite.tiles.iter().map(TileKey::of));
        // Ascending order draws later; z stays within -50..50 whatever the tile count.
        let count = composite.tiles.len().max(1);
        for (i, tile) in composite.tiles.iter().enumerate() {
            let material = rig
                .materials
                .entry(tile.texture.id())
                .or_insert_with(|| {
                    materials.add(UiQuadMaterial::interior_tile(
                        tile.texture.clone(),
                        super::INTERIOR_TILE_ALPHA_REF,
                    ))
                })
                .clone();
            #[allow(clippy::cast_precision_loss)] // tile counts are in the tens
            let z = -50.0 + (tile.order as f32 / count as f32) * 100.0;
            let transform = Transform {
                translation: tile.center.extend(z),
                // The screen path's angle is clockwise-on-screen; the camera's frame is y-up.
                rotation: Quat::from_rotation_z(-tile.rotation),
                scale: tile.size.extend(1.0),
            };
            // The composite draws in this paint (`0x4a8720`), after Bevy's passes: a placed tile
            // takes its pose, bound and place in the view at the sync point that lands it.
            match rig.pool.get(i) {
                Some(&e) => {
                    commands
                        .entity(e)
                        .insert((
                            Mesh2d(rig.quad.clone()),
                            MeshMaterial2d(material),
                            transform,
                        ))
                        .queue(crate::pass_now::settle);
                }
                None => {
                    let e = commands
                        .spawn((
                            Mesh2d(rig.quad.clone()),
                            MeshMaterial2d(material),
                            transform,
                            RenderLayers::layer(MINIMAP_COMPOSITE_LAYER),
                        ))
                        .queue(crate::pass_now::settle)
                        .id();
                    rig.pool.push(e);
                }
            }
        }
        let used = composite.tiles.len();
        for e in rig.pool.drain(used..) {
            commands.entity(e).despawn();
        }
        rig.dirty_frames = 2;
    } else if tile_image_updated {
        rig.dirty_frames = rig.dirty_frames.max(2);
    }

    let want_active = rig.dirty_frames > 0;
    if rig.dirty_frames > 0 {
        rig.dirty_frames -= 1;
    }
    if let Some(mut cam) = cameras.camera_mut(rig.camera) {
        if cam.is_active != want_active {
            cam.is_active = want_active;
            // Switched on after Bevy's visibility check: the view takes its tiles here.
            if want_active {
                cameras.refresh(rig.camera, None, None);
            }
        }
    }
    composite.tiles.clear();
}
