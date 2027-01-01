//! UI model tiles: the renderer for a `<Model>` widget's M2, from the cooldown sweep, the autocast
//! shine, the pings, the item-push card and the map arrow to an addon's `CreateFrame("Model")`.
//!
//! The reference draws a pane straight into the back buffer, every batch once and LEQUAL over a
//! depth buffer cleared for the widget's rect, through the file camera the widget names or, with
//! none, orthographically over the frame's rect (`0x960240` -> `0x95fc30`). So does this: each
//! drawing pane holds a model frame camera of a pool ([`crate::ui_host::model_frame`]) on a layer
//! of its own, aimed at the pane's rect, and the UI pass draws its scene in place at the pane's
//! callback rank, where [`compose_tiles`] places it. `PlayerModel`,
//! `DressUpModel` and `TabardModel` are booths instead (`crate::ui_host::portrait`): the reference
//! frames them through camera 1 frozen at load.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::camera::visibility::{NoFrustumCulling, RenderLayers};
use bevy::camera::{OrthographicProjection, Projection, RenderTarget, ScalingMode};
use bevy::mesh::MeshTag;
use bevy::prelude::*;
use bevy::render::render_resource::Buffer;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::window::PrimaryWindow;

use benilla_assets::materials::WowModelMaterial;
use benilla_assets::{m2_url, quantize, M2Model, WorldAssets};
use benilla_formats::{SeqLoops, UvAnim};
use benilla_ui::script::ModelPaneFrame;
use benilla_ui::widget::{FrameHandle, ModelFileFacts, ModelFog, ModelLight, SequenceFacts};
use benilla_world::doodad_anim::spawn_anim_host;
use benilla_world::lighting::LightBlob;
use benilla_world::mat_anim_table::{affine_row, MatAnimMirrors, MatAnimTable};
use benilla_world::model_fade::FadeMaterials;
use benilla_world::model_forms::ModelForms;
use benilla_world::model_render::M2BatchMaterials;
use benilla_world::particles::buffer::EffectLightOverride;
use benilla_world::particles::{
    spawn_emitter, EmitClock, EmitterFrames, OwnerLoss, ParticleEmitter,
};
use benilla_world::rig_anim::{AnimClock, AnimParked, AnimPlayer, GlobalSeqDrive, RigPose};
use benilla_world::rig_palette::{RigPaletteMirrors, RigPalettes, RigPart, RigSkin};

use crate::ui_host::pass::{ModelSlot, ModelSlotView, UiQuad, UiQuadAppend, UiQuads};
use crate::ui_host::portrait::{
    material_variant, new_target_image_sized, pane_projection, StageRig, VariantLane,
    WowPortraitProjection, UI_MODEL_FRAMES, UI_MODEL_FRAME_LAYER_BASE,
};

/// `WOW_TILE_TRACE=1`: a `tile-trace:` line per pane per frame from the renderer and the
/// extract's arm, naming the gate a listed pane that draws nothing stopped at.
pub(crate) fn trace_on() -> bool {
    static ON: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var("WOW_TILE_TRACE").as_deref() == Ok("1"));
    *ON
}

/// One pane's tile request, published by the extract's `ModelPane` arm: its device size, the unit
/// ladder derives from it, and the Lua-set scene.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TileRequest {
    /// The `SetModel` path, as written.
    pub path: String,
    /// The pane's rect in whole device pixels: the size the tile's projection spans.
    pub size_px: UVec2,
    /// Device px per model unit: `1280 · modelScale · layoutScale` FrameXML units × seam × DPI.
    pub px_per_unit: f32,
    /// Device px per `SetPosition` unit: `768 · √(a²+1) · layoutScale` FrameXML units × seam × DPI.
    pub pos_px_per_unit: f32,
    /// Device px per model unit of a particle's half-extent, which carries no scale.
    pub star_px_per_unit: f32,
    /// `SetFacing`, radians about the screen normal (CCW positive, the reference's `+Z`).
    pub facing: f32,
    /// `SetPosition`, layout units.
    pub position: Vec3,
    /// The perspective leg's root scale, `G48 · (5/3) · modelScale · layoutScale`.
    pub root_scale: f32,
    /// The perspective leg's root translation: `SetPosition · layoutScale`, model units.
    pub root_pos: Vec3,
    /// The installed camera index (ctor 0, `SetCamera(n)`); `None` is the NULL camera an index past
    /// the file's cameras installs, the orthographic leg of every shipped pane.
    pub camera: Option<u32>,
    /// The pane's embedded light, disabled on a fresh `<Model>`, so a lit batch draws black.
    pub light: ModelLight,
    pub fog: Option<ModelFog>,
    /// `ReplaceIconTexture`'s path, the texture of the file's type-14 batches.
    pub icon: Option<String>,
    /// Where the frame draws: the pane's rect in the quad pass's space, y-down logical px.
    pub rect: Rect,
    /// `ZKey::callback(Artwork)`: after every texture and font string of the pane's layer.
    pub z_key: u64,
    /// The frame's own alpha, on every part.
    pub alpha: f32,
}

/// Where a drawing tile's frame sits on the window: its viewport, physical px, `y` down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    pub origin: UVec2,
    pub size: UVec2,
}

/// The extract-to-renderer bridge, reached through `crate::ui_host::portrait::BoothBridge`.
#[derive(Resource, Default)]
pub(crate) struct UiModelTiles {
    /// The last request per pane. An entry outlives its pane, since the memoized conversion never
    /// says it vanished, so which panes draw is the engine's paint list, never this map.
    pub requests: HashMap<FrameHandle, TileRequest>,
    /// This frame's frame per tile that draws.
    pub cells: HashMap<FrameHandle, Cell>,
    /// Device px per logical px, written by the extract and read by its arm to size cells.
    pub dpi: f32,
    /// The VM the requests belong to ([`UiScript::session`]); 0 is none.
    session: u64,
}

impl UiModelTiles {
    /// The requests are the VM of `session`'s from here on: another VM's go, since its arena
    /// reissues the same [`FrameHandle`]s. The paint calls it ahead of its walk, so a new VM's
    /// first requests, which the memoized conversion never re-sends, outlive the edge.
    pub(crate) fn adopt_vm(&mut self, session: u64) {
        if self.session != session {
            self.session = session;
            self.requests.clear();
        }
    }
}

/// A pane's light input: its embedded light and its armed fog. Panes with the same scene share one
/// light buffer and twin cache; the default, a disabled light and no fog, is slot 0.
#[derive(Clone, Copy, PartialEq)]
struct TileScene {
    light: ModelLight,
    fog: Option<ModelFog>,
}

impl TileScene {
    /// The `<Model>` ctor's scene, a disabled white light and no fog; every shipped UI M2 is unlit.
    fn default_scene() -> Self {
        Self {
            light: ModelLight::default(),
            fog: None,
        }
    }

    /// The light buffer the reference's collector finalizes for this scene. It gathers only what
    /// the reference stages, the fog when armed and the light when enabled: a directional light
    /// gives the ambient and the one direct light, a point light joins the 4-nearest heap with no
    /// ambient. The ambient and the direct light land in probe slot 0, which every tile part's
    /// `MeshTag` names; the rig lane reads no rows 0-2.
    fn blob(&self) -> LightBlob {
        let l = self.light;
        let (ambient, direct, point) = match (l.enabled, l.omni) {
            (false, _) => ([0.0; 3], None, None),
            // Type 1, point: model-space position; `1/(0.7d + 0.03d²)` falloff, no range gate.
            (true, true) => (
                [0.0; 3],
                None,
                Some((benilla_assets::coords::wow_to_bevy(l.vector), l.diffuse)),
            ),
            // Type 0, directional: the light's `+0x24` is the direction the light travels, which the
            // vertex programs negate.
            (true, false) => (
                l.ambient,
                Some((
                    (-benilla_assets::coords::wow_to_bevy(l.vector)).normalize_or_zero(),
                    l.diffuse,
                )),
                None,
            ),
        };
        let mut blob = LightBlob::model(ambient, [0.0; 3], Vec3::NEG_Y).probe(ambient, direct);
        if let Some((pos, colour)) = point {
            blob = blob.point(pos, POINT_RANGE, colour);
        }
        match self.fog {
            Some(f) => blob.fog_span(f.rgb(), f.near, f.far, true),
            None => blob.fog_span([0.0; 3], 0.0, 0.0, false),
        }
    }
}

/// How many scenes the light pool holds; a scene past it draws as slot 0.
const LIGHT_SLOTS: usize = 8;

/// One slot of the light pool, with the material twins bound to its buffer.
struct TileLight {
    scene: TileScene,
    buffer: Buffer,
    variants: HashMap<AssetId<WowModelMaterial>, Handle<WowModelMaterial>>,
}

/// A point light's candidacy range, unbounded: the reference's 4-nearest gather has none.
const POINT_RANGE: f32 = 1.0e6;

/// The light pool's mirror keys, one per slot. A key is only ever added: the mat-anim upload
/// gates on the mirror count, so a set that grew and shrank in one frame could skip an upload.
const LIGHT_MIRROR_KEYS: [&str; LIGHT_SLOTS] = [
    "ui_models",
    "ui_models_1",
    "ui_models_2",
    "ui_models_3",
    "ui_models_4",
    "ui_models_5",
    "ui_models_6",
    "ui_models_7",
];

/// The light pool, where a pane that arms `SetLight(1, …)` or `SetFogColor` takes a slot. A slot
/// costs a whole shared-light buffer, so the pool is capped and a scene past the cap draws as
/// slot 0, the default.
#[derive(Resource)]
struct TileRig {
    lights: Vec<TileLight>,
}

impl TileRig {
    /// The pool slot for `scene`, grown if it is new and there is room, else slot 0.
    fn slot_for(
        &mut self,
        scene: TileScene,
        device: &RenderDevice,
        queue: &RenderQueue,
        mirrors: &mut RigPaletteMirrors,
        anim_mirrors: &mut MatAnimMirrors,
    ) -> usize {
        if let Some(i) = self.lights.iter().position(|l| l.scene == scene) {
            return i;
        }
        if self.lights.len() >= LIGHT_SLOTS {
            warn!("ui_models: the light pool is full — a pane's SetLight/fog is not applied");
            return 0;
        }
        let key = LIGHT_MIRROR_KEYS[self.lights.len()];
        let blob = scene.blob();
        let buffer = blob.create(device, "wow_ui_model_light");
        blob.write(queue, &buffer);
        mirrors.0.insert(key, buffer.clone());
        anim_mirrors.0.insert(key, buffer.clone());
        self.lights.push(TileLight {
            scene,
            buffer,
            variants: HashMap::new(),
        });
        self.lights.len() - 1
    }
}

/// A model frame camera of the pool, on its `slot`'s layer, aimed each frame at whichever pane
/// holds the slot.
#[derive(Component)]
pub(crate) struct TileFrameCamera {
    slot: usize,
}

/// A tile's model root.
#[derive(Component)]
pub(crate) struct TileRoot;

/// A batch, drawn at the frame's own alpha times what the file animates, sampled off the pane's
/// play head: a hosted `MatAnim` reads the paused player, which has no node for a sequence that
/// keys no bone, the cooldown's.
struct TilePart {
    entity: Entity,
    anim: Option<Arc<benilla_formats::AlphaAnim>>,
}

/// A batch whose texture transform animates, with the table rows it writes off the pane's play
/// head; the shader composes them as the reference does, `uv' = R((uv + t − p) ⊙ s) + p`.
struct UvPart {
    /// Held so the clone lives exactly as long as the tile.
    #[allow(dead_code)]
    material: Handle<WowModelMaterial>,
    /// The translation row's slot and its seed (`sun_scale.zw`, the loop's sample at 0).
    trans: Option<(u16, [f32; 2])>,
    /// The affine row's slot: rotation and scale ([`affine_row`]).
    affine: Option<u16>,
    uv_anim: Option<Arc<UvAnim>>,
    uv_seq: Option<Arc<SeqLoops<[f32; 2]>>>,
    uv_rot: Option<Arc<SeqLoops<[f32; 4]>>>,
    uv_scale: Option<Arc<SeqLoops<[f32; 2]>>>,
}

impl UvPart {
    /// Write the translation delta, quantized like the world's lane, and the affine row.
    fn write_rows(
        &self,
        table: &mut MatAnimTable,
        seq_slot: Option<usize>,
        cursor_s: f32,
        gseq_s: f64,
    ) {
        if let Some((slot, seed)) = self.trans {
            let uv = match (&self.uv_seq, &self.uv_anim) {
                (Some(seqs), _) => seqs
                    .seq(seq_slot)
                    .map_or([0.0, 0.0], |l| l.sample(l.clock(cursor_s, gseq_s))),
                (None, Some(a)) => a.sample(a.clock(cursor_s, gseq_s)),
                (None, None) => [0.0, 0.0],
            };
            table.set(
                slot,
                [
                    quantize(uv[0], 4096.0) - seed[0],
                    quantize(uv[1], 4096.0) - seed[1],
                    0.0,
                    0.0,
                ],
            );
        }
        if let Some(slot) = self.affine {
            let q = self
                .uv_rot
                .as_ref()
                .and_then(|r| r.seq(seq_slot))
                .map_or([0.0, 0.0, 0.0, 1.0], |l| {
                    l.sample(l.clock(cursor_s, gseq_s))
                });
            let sc = self
                .uv_scale
                .as_ref()
                .and_then(|r| r.seq(seq_slot))
                .map_or([1.0, 1.0], |l| l.sample(l.clock(cursor_s, gseq_s)));
            table.set(slot, affine_row(q, sc));
        }
    }

    fn free(&self, table: &mut MatAnimTable) {
        if let Some((slot, _)) = self.trans {
            table.free(slot);
        }
        if let Some(slot) = self.affine {
            table.free(slot);
        }
    }
}

/// A live tile: its entity tree and what it was built from. A new file, icon, light slot or
/// frame slot rebuilds it, since a twin binds one light buffer and every entity carries the layer.
struct Tile {
    root: Entity,
    key: String,
    icon: Option<String>,
    m2: Handle<M2Model>,
    /// The tree (parts, rig, emitters) is spawned; until then the root is bare.
    built: bool,
    light_slot: usize,
    /// The model frame camera, and so the render layer, it holds ([`TileFrameCamera`]).
    frame_slot: usize,
    /// The clip index per `AnimationData` id the file keys a bone for, and its file slot.
    clips: HashMap<u16, (u16, usize)>,
    /// The id the player has armed, re-armed only on change.
    armed: Option<u16>,
    /// The mat-anim row its materials read their frame clip from (`anim_slots.w`); `None` when the
    /// table was full, and the tile draws unclipped.
    clip_slot: Option<u16>,
    parts: Vec<TilePart>,
    uv_parts: Vec<UvPart>,
    emitters: Vec<Entity>,
    /// The last frame this tile was on the engine's paint list.
    last_seen: u64,
    /// It drew nothing, so its rig and emitters are held.
    parked: bool,
}

impl Tile {
    /// Tear the tile down: its tree, and the table rows its animated materials held.
    fn retire(self, commands: &mut Commands, table: &mut MatAnimTable) {
        for p in &self.uv_parts {
            p.free(table);
        }
        if let Some(slot) = self.clip_slot {
            table.free(slot);
        }
        commands.entity(self.root).despawn();
    }
}

/// Frames a tile survives off the paint list, so a re-arming cooldown or a ping keeps its tree.
const TILE_LINGER_FRAMES: u64 = 600;

/// A tile camera's order, off the booth ladder's (`-100 + layer`), so no two cameras on the window
/// share one; the view draws inside the UI pass, not at its order.
fn tile_camera_order(slot: usize) -> isize {
    -100 + (UI_MODEL_FRAME_LAYER_BASE + slot) as isize
}

/// The renderer's state beyond the bridge, most of it one VM's: the VM is built at world entry,
/// dropped at the character screen and rebuilt by `ReloadUI()`.
#[derive(Default)]
struct TileState {
    /// The VM these tiles and the bridge's maps belong to ([`UiScript::session`]); 0 for none.
    session: u64,
    tiles: HashMap<FrameHandle, Tile>,
    frame: u64,
}

/// The model files the panes named, by [`benilla_ui::widget::model_key`]: the ones loading and
/// the resident ones with their facts. It records what the host has loaded, not what a VM has
/// been told: every new VM asks again and is answered from here.
#[derive(Resource, Default)]
pub(crate) struct ModelFiles {
    loading: HashMap<String, Handle<M2Model>>,
    /// Beside each file's facts, the handle that keeps it resident.
    loaded: HashMap<String, (Handle<M2Model>, ModelFileFacts)>,
}

/// Hand `script` the facts of every file it awaits that is resident by now. A VM built out of the
/// world, as a sliced in-game UI load builds it, can name a file that then lands while another VM
/// holds the world: [`land_files`] answers that one, and this VM is owed the facts still. A file
/// still loading lands on `script` itself once it holds the world.
pub(crate) fn deliver_resident_files(world: &World, script: &mut benilla_ui::script::UiScript) {
    let Some(files) = world.get_resource::<ModelFiles>() else {
        return;
    };
    for key in script.model_files_awaited() {
        if let Some((_, facts)) = files.loaded.get(&key) {
            script.set_model_facts(&key, facts.clone());
        }
    }
}

/// The model files as a pane's naming reaches them inside its call.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ModelFilesLive<'w> {
    files: Option<ResMut<'w, ModelFiles>>,
    server: Option<Res<'w, AssetServer>>,
    /// Present where the model asset type is registered, so a load can start.
    m2s: Option<Res<'w, Assets<M2Model>>>,
}

impl ModelFilesLive<'_> {
    /// A pane named the file `key` (`SetModel` `0x960530` -> `0x95f990`): the scene creates its
    /// model inside the call (`0x95f9c2` -> `0x81f8f0`). A resident file answers its facts at
    /// once, as the loaded callback runs in its registration (`0x960178` -> `0x8251b0`,
    /// `0x8251bf`); any other starts loading, once, and answers `Some(None)`. `None` where no
    /// loader is lent.
    pub(crate) fn ask(&mut self, key: &str) -> Option<Option<ModelFileFacts>> {
        let files = self.files.as_mut()?;
        if let Some((_, facts)) = files.loaded.get(key) {
            if trace_on() {
                info!("tile-trace: facts for {key} answered from residency");
            }
            return Some(Some(facts.clone()));
        }
        // Already in flight: its landing answers whichever VM holds the file by then.
        if !files.loading.contains_key(key) {
            let server = self.server.as_ref().filter(|_| self.m2s.is_some())?;
            if trace_on() {
                info!("tile-trace: facts for {key} wanted — loading the file");
            }
            let handle = server.load::<M2Model>(m2_url(key));
            files.loading.insert(key.to_string(), handle);
        }
        Some(None)
    }
}

/// The files that landed since the last pass, moved to the resident ones: each with its facts,
/// for the panes holding it (the model's loaded callback, `0x95f4d0` -> `0x960190`).
fn land_model_files(
    mut files: ResMut<ModelFiles>,
    m2s: Res<Assets<M2Model>>,
) -> Vec<(String, ModelFileFacts)> {
    let landed: Vec<(String, Handle<M2Model>)> = files
        .loading
        .iter()
        .filter(|(_, h)| m2s.contains(*h))
        .map(|(k, h)| (k.clone(), h.clone()))
        .collect();
    let mut out = Vec::new();
    for (key, handle) in landed {
        let Some(model) = m2s.get(&handle) else {
            continue; // not readable yet: it stays loading
        };
        let facts = facts_of(model);
        files.loading.remove(&key);
        files.loaded.insert(key.clone(), (handle, facts.clone()));
        out.push((key, facts));
    }
    out
}

/// What [`place_tiles`] reads off the VM, taken with the `World` lent.
struct PaintList {
    /// [`UiScript::session`].
    session: u64,
    panes: Vec<ModelPaneFrame>,
    /// Each pane's name and its owner's, for the tile trace alone.
    names: HashMap<FrameHandle, (String, String)>,
}

impl TileState {
    /// Adopt the VM of `session`, forgetting every handle-keyed memory for a new one: its arena
    /// reissues the same [`FrameHandle`]s, so a survivor would name a different frame. No VM is
    /// session 0.
    fn adopt_vm(
        &mut self,
        session: u64,
        bridge: &mut UiModelTiles,
        commands: &mut Commands,
        table: &mut MatAnimTable,
    ) {
        if self.session == session {
            return;
        }
        self.session = session;
        for (_, tile) in self.tiles.drain() {
            tile.retire(commands, table);
        }
        bridge.adopt_vm(session);
        bridge.cells.clear();
    }
}

pub(crate) struct UiModelsPlugin;

impl Plugin for UiModelsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<UiModelTiles>()
            .init_non_send_resource::<TileState>()
            .init_resource::<ModelFiles>()
            .add_systems(Startup, setup_tiles)
            // The render (`0x495410`), where each pane draws its model (`0x960240` -> `0x95fc30`):
            // behind the paint's walk, which publishes this frame's tile requests, ahead of the
            // composite, and before the pose and palette passes read the roots in PostUpdate.
            .add_systems(
                PostUpdate,
                sync_tiles
                    .in_set(crate::ui_host::script::UiPaint)
                    .in_set(crate::game_loop::RenderStep::UiBatches)
                    .after(crate::ui_host::script::extract::paint_script)
                    .before(crate::ui_host::pass::OverlayClear),
            )
            // The composite, in the minimap fill's lane: after packing, before the mesh rebuild.
            // The model panes' cells after the bubbles, in the lane's paint order.
            .add_systems(
                PostUpdate,
                compose_tiles
                    .after(crate::units::chat_bubble::BubbleSet)
                    .in_set(UiQuadAppend),
            )
            .add_systems(
                PostUpdate,
                // A cache drop, no 12340 counterpart, beside the model panes' draw (`0x495410`).
                reap_tile_variants.in_set(crate::game_loop::RenderStep::UiRender),
            );
    }
}

/// Startup: the model frame camera pool and the default black light.
fn setup_tiles(
    mut commands: Commands,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut mirrors: ResMut<RigPaletteMirrors>,
    mut anim_mirrors: ResMut<MatAnimMirrors>,
) {
    let mut rig = TileRig { lights: Vec::new() };
    // Slot 0, the `<Model>` ctor's scene. A twin binds its own light buffer, whose palette and
    // mat-anim rows the tiles read, so every pool buffer joins both mirror lists.
    rig.slot_for(
        TileScene::default_scene(),
        &device,
        &queue,
        &mut mirrors,
        &mut anim_mirrors,
    );
    // One inactive camera per slot on its own layer, spawned up front, so a pane's first frame
    // finds its camera in the paint's queries.
    for slot in 0..UI_MODEL_FRAMES {
        commands.spawn((
            Name::new(format!("ui model frame camera {slot}")),
            crate::ui_host::model_frame::model_frame_view(tile_camera_order(slot)),
            RenderLayers::layer(UI_MODEL_FRAME_LAYER_BASE + slot),
            TileFrameCamera { slot },
        ));
    }
    commands.insert_resource(rig);
}

/// `pipe_warm`'s orthographic twin of a tile's camera, in its view key: bevy_pbr keys mesh
/// pipelines on the projection class (`bevy_pbr-0.18.1` `render/mesh.rs:397`). No pool camera is
/// borrowed, since switching one on would draw the warm models in a pane.
pub(crate) fn spawn_warm_tile_cam(
    commands: &mut Commands,
    images: &mut Assets<Image>,
) -> (Entity, RenderLayers) {
    let layer = RenderLayers::layer(crate::ui_host::portrait::WARM_ORTHO_LAYER);
    // Size reaches no pipeline key.
    let image = images.add(new_target_image_sized(64, 64));
    let cam = commands
        .spawn((
            Name::new("pipe_warm orthographic twin camera"),
            crate::ui_host::model_frame::model_frame_shape(),
            Camera {
                order: -100 + crate::ui_host::portrait::WARM_ORTHO_LAYER as isize,
                clear_color: ClearColorConfig::Custom(Color::NONE),
                ..default()
            },
            RenderTarget::Image(image.into()),
            Projection::Orthographic(OrthographicProjection {
                near: 0.1,
                far: 2000.0,
                scaling_mode: ScalingMode::Fixed {
                    width: 64.0,
                    height: 64.0,
                },
                ..OrthographicProjection::default_3d()
            }),
            layer.clone(),
        ))
        .id();
    (cam, layer)
}

/// Bevy space to tile-camera space: WoW `+X` right, `+Y` up, `+Z` toward the viewer, the ortho
/// leg's axes. A proper rotation, so winding survives.
fn wow_to_screen() -> Quat {
    Quat::from_mat3(&Mat3::from_cols(
        Vec3::new(0.0, -1.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::new(-1.0, 0.0, 0.0),
    ))
}

/// The assets a tile build reads and writes, in one param under Bevy's 16-parameter ceiling.
#[derive(bevy::ecs::system::SystemParam)]
struct TileAssets<'w> {
    m2s: Res<'w, Assets<M2Model>>,
    images: ResMut<'w, Assets<Image>>,
    world: Option<ResMut<'w, WorldAssets>>,
    forms: ResMut<'w, ModelForms>,
    meshes: ResMut<'w, Assets<Mesh>>,
}

/// The render-side resources a tile build spends.
#[derive(bevy::ecs::system::SystemParam)]
struct TileRender<'w> {
    /// The batch materials, and through it the store the twins go in: a second
    /// `ResMut<Assets<WowModelMaterial>>` beside it would conflict.
    mats: M2BatchMaterials<'w>,
    palettes: ResMut<'w, RigPalettes>,
    rig: ResMut<'w, TileRig>,
    /// The shared mat-anim table, where the tiles' materials own rows.
    table: ResMut<'w, MatAnimTable>,
    /// The light pool grows lazily, so the per-frame pass needs the device, queue and mirror lists.
    device: Res<'w, RenderDevice>,
    queue: Res<'w, RenderQueue>,
    mirrors: ResMut<'w, RigPaletteMirrors>,
    anim_mirrors: ResMut<'w, MatAnimMirrors>,
}

/// The files that landed since the last render run their panes' load completion (`0x95f4d0` ->
/// `0x960190`) with the `World` lent, at the paint's head: its resolve and walk read the camera
/// and the implicit rect the completion sets.
pub(crate) fn land_files(world: &mut World) {
    let landed = world
        .run_system_cached(land_model_files)
        .unwrap_or_default();
    if landed.is_empty() {
        return;
    }
    crate::ui_host::script::safe_world::lend(world, |script| {
        for (key, facts) in landed {
            script.set_model_facts(&key, facts);
        }
    });
}

/// The model panes' render pass (`0x960240` -> `0x95fc30`, in the UI render `0x495410`), behind
/// the paint's walk: a pane draws the model its `SetModel` made (`0x95f9c2`) in that frame's
/// render. It lends the `World` to read the paint list, then [`keep_tiles`] builds a tile per
/// pane and [`place_tiles`] draws them, the built trees applied between the two.
fn sync_tiles(world: &mut World) {
    let list = crate::ui_host::script::safe_world::lend(world, |script| {
        let panes = script.visible_model_panes();
        let names = if trace_on() {
            panes
                .iter()
                .map(|pane| {
                    let name = script.frame_name(pane.handle).unwrap_or_default();
                    let owner = script
                        .target_owner_name(benilla_ui::order::ZTarget::Frame(pane.handle))
                        .unwrap_or_default();
                    (pane.handle, (name, owner))
                })
                .collect()
        } else {
            HashMap::new()
        };
        PaintList {
            session: script.session(),
            panes,
            names,
        }
    });
    if trace_on() {
        info!(
            "tile-trace: pass in frame {}, {:?} pane(s) on the paint list",
            world
                .get_resource::<bevy::diagnostic::FrameCount>()
                .map_or(0, |f| f.0),
            list.as_ref().map(|l| l.panes.len())
        );
    }
    match world.run_system_cached_with(keep_tiles, list) {
        Ok(kept) => {
            if let Err(e) = world.run_system_cached_with(place_tiles, kept) {
                warn!("model tiles: the pass did not run: {e}");
            }
        }
        Err(e) => warn!("model tiles: the pass did not run: {e}"),
    }
    // The panes draw in this paint (`0x4a8720`), after Bevy's passes: the built tiles, drawing or
    // parked, take their pose here, and the live tile cameras their lens and viewport.
    let trees: Vec<Entity> = world
        .non_send_resource::<TileState>()
        .tiles
        .values()
        .filter(|t| t.built)
        .map(|t| t.root)
        .collect();
    let views: Vec<Entity> = world
        .query_filtered::<(Entity, &Camera), With<TileFrameCamera>>()
        .iter(world)
        .filter(|(_, c)| c.is_active)
        .map(|(e, _)| e)
        .collect();
    crate::ui_host::model_frame::pose_scene_in(world, &trees, &views);
}

/// What [`keep_tiles`] hands [`place_tiles`]: the panes that draw, each with its request.
struct KeptTiles {
    live: Vec<(FrameHandle, TileRequest, ModelPaneFrame)>,
    /// [`PaintList::names`].
    names: HashMap<FrameHandle, (String, String)>,
}

/// [`sync_tiles`]'s first half over the paint list: forget a dead VM's tiles
/// ([`TileState::adopt_vm`]) and keep one built tile per visible pane, retiring the ones long off
/// the list. `None` with no VM.
fn keep_tiles(
    In(list): In<Option<PaintList>>,
    mut commands: Commands,
    files: Res<ModelFiles>,
    mut state: NonSendMut<TileState>,
    mut bridge: ResMut<UiModelTiles>,
    mut assets: TileAssets,
    mut render: TileRender,
) -> Option<KeptTiles> {
    state.adopt_vm(
        list.as_ref().map_or(0, |l| l.session),
        &mut bridge,
        &mut commands,
        &mut render.table,
    );
    state.frame += 1;
    let frame = state.frame;
    // No VM: the edge retired the tiles.
    let PaintList { panes, names, .. } = list?;

    let name_of = |h: &FrameHandle| names.get(h).map_or("", |n| n.0.as_str());

    // ── 2. The paint list, and one tile per pane on it ──────────────────────────────────
    let mut live: Vec<(FrameHandle, TileRequest, ModelPaneFrame)> = Vec::new();
    for pane in panes {
        let Some(req) = bridge.requests.get(&pane.handle) else {
            if trace_on() {
                info!(
                    "tile-trace: pane {:?} {} (under {}) on the paint list, not drawn by the walk",
                    pane.handle,
                    name_of(&pane.handle),
                    names.get(&pane.handle).map_or("", |n| n.1.as_str())
                );
            }
            continue; // the walk drew no such pane: it publishes none
        };
        if req.size_px.x == 0 || req.size_px.y == 0 {
            if trace_on() {
                info!(
                    "tile-trace: {} pane {:?} has a zero rect",
                    req.path, pane.handle
                );
            }
            continue;
        }
        live.push((pane.handle, req.clone(), pane));
    }
    // Slots go in the engine's registry (creation) order, so a pane keeps its slot.

    // ── 2a. Which light rig, and which model frame camera ───────────────────────────────
    let light_slots: Vec<usize> = live
        .iter()
        .map(|(_, req, _)| {
            render.rig.slot_for(
                TileScene {
                    light: req.light,
                    fog: req.fog,
                },
                &render.device,
                &render.queue,
                &mut render.mirrors,
                &mut render.anim_mirrors,
            )
        })
        .collect();
    // Held slots stay put so no tile rebuilds for its layer; a pane past the pool draws nothing.
    let mut taken = [false; UI_MODEL_FRAMES];
    let mut frame_slots: Vec<Option<usize>> = live
        .iter()
        .map(|(h, _, _)| {
            let held = state.tiles.get(h).map(|t| t.frame_slot)?;
            (!taken[held]).then(|| {
                taken[held] = true;
                held
            })
        })
        .collect();
    for slot in frame_slots.iter_mut().filter(|s| s.is_none()) {
        *slot = taken.iter().position(|&t| !t).inspect(|&s| {
            taken[s] = true;
        });
    }

    for (i, (handle, req, _)) in live.iter().enumerate() {
        let key = benilla_ui::widget::model_key(&req.path);
        let Some(m2) = files.loaded.get(&key).map(|(h, _)| h.clone()) else {
            if trace_on() {
                info!("tile-trace: {} facts not landed (key {key})", req.path);
            }
            continue; // facts not landed: the engine would not have listed it
        };
        let light_slot = light_slots[i];
        let Some(frame_slot) = frame_slots[i] else {
            warn_once!(
                "ui_models: more than {UI_MODEL_FRAMES} <Model> panes draw at once — the rest draw \
                 nothing"
            );
            continue;
        };
        let stale = state.tiles.get(handle).is_some_and(|t| {
            t.key != key
                || t.icon != req.icon
                || t.light_slot != light_slot
                || t.frame_slot != frame_slot
        });
        if stale {
            if let Some(t) = state.tiles.remove(handle) {
                t.retire(&mut commands, &mut render.table);
            }
        }
        let layer = tile_layer(frame_slot);
        let tile = state.tiles.entry(*handle).or_insert_with(|| Tile {
            root: commands
                .spawn((
                    Transform::IDENTITY,
                    Visibility::Hidden,
                    layer.clone(),
                    TileRoot,
                ))
                .id(),
            key: key.clone(),
            icon: req.icon.clone(),
            m2: m2.clone(),
            built: false,
            light_slot,
            frame_slot,
            clips: HashMap::new(),
            armed: None,
            clip_slot: None,
            parts: Vec::new(),
            uv_parts: Vec::new(),
            emitters: Vec::new(),
            last_seen: frame,
            parked: false,
        });
        tile.last_seen = frame;
        if !tile.built {
            if let Some(model) = assets.m2s.get(&tile.m2) {
                let icon_tex = req.icon.as_deref().and_then(|p| {
                    assets
                        .world
                        .as_mut()
                        .and_then(|w| w.sprite_texture(p, &mut assets.images))
                });
                if let Some(built) = build_tile(
                    &mut commands,
                    tile.root,
                    model,
                    &tile.m2,
                    icon_tex,
                    &mut assets.forms,
                    &mut assets.meshes,
                    &mut render,
                    light_slot,
                    &layer,
                ) {
                    // At debug, by pane: five cooldowns build five tiles, and one longer
                    // than the linger rebuilds at combat rate.
                    debug!(
                        "ui_models: tile built for {} on pane {} — {} parts, {} emitters, \
                         {} animated alphas",
                        req.path,
                        name_of(handle),
                        model.submeshes.len(),
                        built.emitters.len(),
                        built.parts.iter().filter(|p| p.anim.is_some()).count()
                    );
                    if trace_on() {
                        for (i, p) in built.uv_parts.iter().enumerate() {
                            info!(
                                "tile-trace: {} uv part {i}: trans slot {:?} affine slot {:?}",
                                req.path,
                                p.trans.map(|(s, _)| s),
                                p.affine
                            );
                        }
                    }
                    tile.clips = built.clips;
                    tile.clip_slot = built.clip_slot;
                    tile.parts = built.parts;
                    tile.uv_parts = built.uv_parts;
                    tile.emitters = built.emitters;
                    tile.built = true;
                } else if trace_on() {
                    info!("tile-trace: {} waiting on materials", req.path);
                }
            } else if trace_on() {
                info!("tile-trace: {} asset not resident", req.path);
            }
        }
    }

    // ── 3. Retire tiles that left the paint list long ago ───────────────────────────────
    let dead: Vec<FrameHandle> = state
        .tiles
        .iter()
        .filter(|(_, t)| frame.saturating_sub(t.last_seen) > TILE_LINGER_FRAMES)
        .map(|(h, _)| *h)
        .collect();
    for h in dead {
        if let Some(t) = state.tiles.remove(&h) {
            t.retire(&mut commands, &mut render.table);
        }
        bridge.requests.remove(&h);
    }

    Some(KeptTiles { live, names })
}

/// One tile batch's frame alpha: `A < 0.0001` hides the batch; otherwise the tag takes
/// `tag_alpha`, the frame's alpha times what the batch leaves it
/// ([`benilla_formats::AlphaAnim::instance_factor`]), and the material follows its fade twin while `alpha < 0.99999` (`0x821a20`), its steady material at 1
/// (`0x95fb40` -> model `+0x178`, folded into `+0x19c` at `0x82f1ad`/`0x82f288`).
fn place_tile_part(
    tag: &mut MeshTag,
    visibility: &mut Visibility,
    material: Option<&mut MeshMaterial3d<WowModelMaterial>>,
    fm: Option<&FadeMaterials>,
    alpha: f32,
    tag_alpha: f32,
) {
    // The `A < 0.0001` cull: a batch keyed off in this sequence, or a frame at alpha 0, is skipped.
    let want = if benilla_formats::batch_draws(alpha) {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    if *visibility != want {
        *visibility = want;
    }
    let bits = benilla_world::mesh_tag::with_alpha(tag.0, tag_alpha);
    if tag.0 != bits {
        tag.0 = bits;
    }
    if let (Some(fm), Some(material)) = (fm, material) {
        fm.apply(
            material,
            benilla_world::model_render::is_partial_alpha(alpha),
        );
    }
}

/// [`sync_tiles`]'s second half, over the trees [`keep_tiles`] built: aim every drawing tile's
/// camera at its pane's rect, place the tile and its play head, and park what does not draw.
#[allow(clippy::type_complexity)] // a Bevy system's full input set
fn place_tiles(
    In(kept): In<Option<KeptTiles>>,
    mut commands: Commands,
    mut state: NonSendMut<TileState>,
    mut bridge: ResMut<UiModelTiles>,
    assets: TileAssets,
    mut render: TileRender,
    windows: Query<&Window, With<PrimaryWindow>>,
    pass: Option<Res<crate::ui_host::script::UiPassState>>,
    mut cams: Query<
        (
            Entity,
            &mut Camera,
            &mut Projection,
            &mut Transform,
            &TileFrameCamera,
            Option<&ModelSlotView>,
        ),
        Without<benilla_session::net::ObjectStore>,
    >,
    mut roots: Query<
        (
            &mut Transform,
            &mut Visibility,
            Option<&mut AnimPlayer>,
            Option<&benilla_assets::ModelAnimations>,
            Option<&mut GlobalSeqDrive>,
        ),
        (
            With<TileRoot>,
            Without<TileFrameCamera>,
            Without<benilla_session::net::ObjectStore>,
        ),
    >,
    mut parts: Query<
        (
            &mut MeshTag,
            &mut Visibility,
            Option<&mut MeshMaterial3d<WowModelMaterial>>,
            Option<&FadeMaterials>,
        ),
        (Without<TileRoot>, Without<TileFrameCamera>),
    >,
    mut emitters: Query<&mut ParticleEmitter>,
) {
    let Some(KeptTiles { live, names }) = kept else {
        // No VM: draw nothing and leave no camera live.
        bridge.cells.clear();
        for (_, mut cam, ..) in &mut cams {
            if cam.is_active {
                cam.is_active = false;
            }
        }
        return;
    };
    let name_of = |h: &FrameHandle| names.get(h).map_or("", |n| n.0.as_str());
    // The pane rects were converted against the tick's raster, so the viewport clamps to the
    // same frame's window size and scale, not a window written since.
    let screen = crate::ui_host::script::frame_raster(pass.as_deref(), windows.single().ok())
        .map(|r| (r.scale_factor, r.physical));
    bridge.cells.clear();

    // ── 4. Place every drawing tile: its frame, unit ladder, facing, play head ──────────
    let mut aimed = [false; UI_MODEL_FRAMES];
    for (handle, req, pane) in &live {
        let Some(tile) = state.tiles.get_mut(handle) else {
            continue;
        };
        if !tile.built {
            continue;
        }
        // The pane's rect, each edge clamped to the screen (`0x95fe13`, `0x95fe37`, `0x95fe57`,
        // `0x95fe77`); an empty rect draws nothing (`0x95fea2`, `0x95feb5`).
        let Some(viewport) = screen.and_then(|(scale, size)| {
            crate::ui_host::model_frame::frame_viewport(req.rect, scale, size)
        }) else {
            continue;
        };
        let Some((cam_e, mut c, mut proj, mut ctf, _, view)) =
            cams.iter_mut().find(|q| q.4.slot == tile.frame_slot)
        else {
            continue;
        };
        let Ok((mut tf, mut vis, player, anims, drive)) = roots.get_mut(tile.root) else {
            continue;
        };
        let cell = Cell {
            origin: viewport.physical_position,
            size: viewport.physical_size,
        };
        bridge.cells.insert(*handle, cell);
        let slot = ModelSlot::Tile(*handle);
        if view.map(|v| v.0) != Some(slot) {
            commands.entity(cam_e).insert(ModelSlotView(slot));
        }
        aimed[tile.frame_slot] = true;
        crate::ui_host::model_frame::aim_frame(&mut c, Some(viewport));

        let (armed, cursor_s, seq_slot) = match pane.play {
            Some(ph) => {
                let slot = tile.clips.get(&ph.anim_id).map(|&(_, s)| s);
                (Some(ph.anim_id), ph.cursor_ms as f32 / 1000.0, slot)
            }
            None => (None, 0.0, None),
        };

        // ── The leg ────────────────────────────────────────────────────────────────────
        // Perspective: the file's camera frames the pane, and the eye and target ride the model's
        // root. Orthographic: one model unit is `1280 · modelScale · layoutScale` FrameXML units.
        let perspective = req
            .camera
            .and_then(|idx| assets.m2s.get(&tile.m2)?.cameras.get(idx as usize).cloned());
        let on_perspective = perspective.is_some();
        let mut leg_trace = String::from("ortho");
        if let Some(cam) = perspective {
            // Camera tracks read the file's absolute timeline and the play head is a cursor in
            // the armed band, so the band's start is added.
            let file_ms = seq_slot
                .and_then(|slot| assets.m2s.get(&tile.m2)?.sequences.get(slot))
                .map_or(0, |seq| seq.start_ms)
                + pane.play.map_or(0, |ph| ph.cursor_ms);
            let record = cam.at(file_ms);
            let aspect = req.size_px.x as f32 / req.size_px.y.max(1) as f32;
            let leg = perspective_rig(&record, req, aspect);
            *tf = leg.root;
            *vis = Visibility::Visible;
            *proj = Projection::custom(leg.projection.clone());
            *ctf = leg.camera;
            if trace_on() {
                use bevy::camera::CameraProjection;
                let m = leg.projection.get_clip_from_view();
                let eye = leg.camera.translation;
                let fwd = leg.camera.forward().as_vec3();
                leg_trace = format!(
                    "persp[cam {:?} slot {} t={file_ms}ms] fov={:.5} aspect={aspect:.4} near={:.4} far={:.3} eye={:.3},{:.3},{:.3} fwd={:.3},{:.3},{:.3} root(s={:.4} pos={:?}) m00={:.4} m11={:.4}",
                    req.camera,
                    tile.frame_slot,
                    record.fov,
                    record.near,
                    record.far,
                    eye.x,
                    eye.y,
                    eye.z,
                    fwd.x,
                    fwd.y,
                    fwd.z,
                    req.root_scale,
                    req.root_pos.to_array(),
                    m.x_axis.x,
                    m.y_axis.y,
                );
            }
        } else {
            // The camera looks down `−Z` at the frame's plane, centred on its `size_px`; a tile at
            // `(x, y)` lands at pixel `(x, H − y)` of the frame.
            let size = req.size_px.as_vec2();
            let fitted = matches!(
                &*proj,
                Projection::Orthographic(o) if matches!(
                    o.scaling_mode,
                    ScalingMode::Fixed { width, height } if width == size.x && height == size.y
                )
            );
            if !fitted {
                *proj = Projection::Orthographic(OrthographicProjection {
                    near: 0.1,
                    far: 2000.0,
                    scaling_mode: ScalingMode::Fixed {
                        width: size.x,
                        height: size.y,
                    },
                    ..OrthographicProjection::default_3d()
                });
            }
            let eye = Transform::from_xyz(size.x * 0.5, size.y * 0.5, 1000.0);
            if *ctf != eye {
                *ctf = eye;
            }
            // The root: the frame's bottom-left plus `SetPosition` (layout units), in camera space.
            let pos = Vec2::new(req.position.x, req.position.y) * req.pos_px_per_unit;
            let depth = req.position.z * req.pos_px_per_unit;
            // `T(pos) · R(facing about WoW +Z) · S(px per unit)`: the facing turns about bevy
            // `+Y` (WoW's `+Z`), then the axis fix, then the scale.
            *tf = Transform {
                translation: Vec3::new(pos.x, pos.y, depth),
                rotation: wow_to_screen() * Quat::from_rotation_y(req.facing),
                scale: Vec3::splat(req.px_per_unit),
            };
            *vis = Visibility::Visible;
        }
        if let Some(mut player) = player {
            let cursor_ms = pane.play.map_or(0, |ph| ph.cursor_ms as i32);
            if tile.armed != armed {
                player.stop_all();
                if let (Some((clip_idx, _)), Some(anims)) =
                    (armed.and_then(|id| tile.clips.get(&id)), anims)
                {
                    if let Some(clip) = anims.clip(*clip_idx) {
                        player.arm_held(0, *clip_idx, clip, cursor_ms, &AnimClock::default());
                    }
                }
                tile.armed = armed;
            } else if armed.and_then(|id| tile.clips.get(&id)).is_some() {
                player.seek_bone_ms(0, cursor_ms, 0);
            }
        }
        // The file slot the material tracks read: the armed clip's, or, when the armed id keys
        // no bone (the cooldown), the file's first sequence with that id.
        let seq_slot = seq_slot.or_else(|| {
            let id = armed?;
            let facts_slot = assets
                .m2s
                .get(&tile.m2)?
                .sequences
                .iter()
                .find(|s| s.anim_id == id)
                .map(|s| s.seq_index);
            facts_slot
        });
        let gseq_s = pane.clock_ms as f64 / 1000.0;
        // The bone global sequences read the pane's clock too: the kernel's cursor,
        // `[[model+0x2c]+0xc] − [model+0x68]`, is the owning scene's clock minus the attach
        // snapshot, and a `<Model>` owns a private scene (`+0x314` on the widget) that only its
        // `OnUpdate` advances. So the ping's 4833 ms spinner resumes where the last ping stopped;
        // the drive anchors on its first tick, the attach.
        if let Some(mut d) = drive {
            d.set_clock(gseq_s);
        }
        let light_trace = if trace_on() {
            let sc = &render.rig.lights[tile.light_slot].scene;
            format!(
                "slot{} enabled={} omni={} fog={:?}",
                tile.light_slot, sc.light.enabled, sc.light.omni, sc.fog
            )
        } else {
            String::new()
        };
        let mut trace_alphas: Vec<f32> = Vec::new();
        for part in &tile.parts {
            let (own, factor) = part.anim.as_ref().map_or((1.0, 1.0), |anim| {
                let own = anim.sample(seq_slot, cursor_s, gseq_s);
                (own, anim.instance_factor(own))
            });
            let a = req.alpha * own;
            if trace_on() {
                trace_alphas.push(a);
            }
            if let Ok((mut tag, mut pvis, mut mat, fm)) = parts.get_mut(part.entity) {
                place_tile_part(
                    &mut tag,
                    &mut pvis,
                    mat.as_deref_mut(),
                    fm,
                    a,
                    req.alpha * factor,
                );
            }
        }
        for part in &tile.uv_parts {
            part.write_rows(&mut render.table, seq_slot, cursor_s, gseq_s);
        }
        if trace_on() {
            let rows: Vec<String> = tile
                .uv_parts
                .iter()
                .map(|p| {
                    let t = p.trans.map(|(s, _)| render.table.row(s));
                    let a = p.affine.map(|s| render.table.row(s));
                    format!("t={t:?} a={a:?}")
                })
                .collect();
            info!(
                "tile-trace: {} {} leg={} frame=({},{} {}x{}) px/unit={:.2} pos_px/unit={:.2} armed={:?} cursor={:.3}s slot={:?} clock={}ms light={light_trace} alphas={:?} rows=[{}]",
                req.path,
                name_of(handle),
                leg_trace,
                cell.origin.x,
                cell.origin.y,
                cell.size.x,
                cell.size.y,
                req.px_per_unit,
                req.pos_px_per_unit,
                armed,
                cursor_s,
                seq_slot,
                pane.clock_ms,
                trace_alphas,
                rows.join(", ")
            );
        }
        // A particle's half-extent is in eye space: the ortho leg's is the frame's pixels at
        // `768·√(a²+1)` FrameXML units per model unit; the perspective leg's is 1.0.
        let star = if on_perspective {
            1.0
        } else {
            req.star_px_per_unit
        };
        // The frame the cloud may draw in; `Cell::origin` is window px, top-left, the framebuffer
        // coordinate the fragment tests.
        let clip = Vec4::new(
            cell.origin.x as f32,
            cell.origin.y as f32,
            (cell.origin.x + cell.size.x) as f32,
            (cell.origin.y + cell.size.y) as f32,
        );
        // The mesh half of the clip: the tile's row, read through `anim_slots.w`.
        if let Some(slot) = tile.clip_slot {
            render.table.set(slot, clip.to_array());
        }
        for &e in &tile.emitters {
            if let Ok(mut em) = emitters.get_mut(e) {
                em.set_size_scale(star);
                em.set_clip(Some(clip));
                // The pane alpha folds into the model's effective alpha, which its emitters take.
                em.set_alpha(req.alpha);
            }
        }
    }
    // ── 5. Park what is not drawing; thaw what is ──────────────────────────────────────
    // Drawing means holding a frame. Hiding the root stops neither the emitters nor the bone
    // global sequences, so `AnimParked` holds the rig and the freeze holds each emitter.
    for (handle, tile) in state.tiles.iter_mut() {
        let park = !draws_this_frame(&bridge, handle);
        // Compared, not edge-triggered off `tile.parked`: a tile can be built already parked,
        // and an emitter is born thawed. Reading through `Deref` touches no change tick.
        for &e in &tile.emitters {
            if let Ok(mut em) = emitters.get_mut(e) {
                if em.is_frozen() != park {
                    em.set_frozen(park);
                }
            }
        }
        if tile.parked == park {
            continue;
        }
        tile.parked = park;
        if trace_on() {
            info!(
                "tile-trace: tile {:?} {} — {} emitters",
                handle,
                if park { "PARKED" } else { "thawed" },
                tile.emitters.len()
            );
        }
        if park {
            if let Ok((_, mut vis, _, _, _)) = roots.get_mut(tile.root) {
                *vis = Visibility::Hidden;
            }
            commands.entity(tile.root).insert(AnimParked);
        } else {
            // Removed in `Update`, ahead of `AnimationSystems` in `PostUpdate`, so the first
            // thawed frame evaluates the pose before anything reads it.
            commands.entity(tile.root).remove::<AnimParked>();
        }
    }
    for (_, mut cam, _, _, marker, _) in &mut cams {
        if !aimed[marker.slot] && cam.is_active {
            cam.is_active = false;
        }
    }
}

/// The perspective leg's rig, pure so the reference's worked numbers test without a world.
struct PerspectiveRig {
    /// The model's root, `T(pos · layoutScale) · R(facing, +Z) · S(s)` in Bevy model space: the
    /// reference's `model+0xbc` without the orthographic leg's pixel ladder.
    root: Transform,
    /// The camera, `lookAt(eye, target, up)`, with the eye as the view origin.
    camera: Transform,
    /// The record's projection at the pane's own width/height.
    projection: WowPortraitProjection,
}

/// Build the rig. The authored eye and target ride the root transform (the camera publish computes
/// `eye = (position_base + posTrack) · M_root`), so `SetModelScale` and `SetPosition` cancel for
/// framing. Scale still matters: near and far are copied unscaled while eye depth scales with `s`,
/// so a large scale pushes it through the far plane, a small one the near.
///
/// The reference builds up from camera fields the publish never writes, as
/// `(sin(a₆)·sin(roll), −cos(a₆)·sin(roll), cos(roll))`; `a₆` has no writer and stays 0, so at roll
/// 0 up is model-space `+Z`, the axis `SetFacing` turns about, and the facing cancels too.
///
/// Deviation: the reference's paint reads the eye before it rebuilds the root, so a facing change
/// draws one frame late; not reproduced, because it is an ordering quirk.
fn perspective_rig(
    record: &benilla_assets::PortraitCamera,
    req: &TileRequest,
    aspect: f32,
) -> PerspectiveRig {
    let root = Transform {
        translation: benilla_assets::coords::wow_to_bevy(req.root_pos.to_array()),
        rotation: Quat::from_rotation_y(req.facing),
        scale: Vec3::splat(req.root_scale),
    };
    let m = root.to_matrix();
    let (eye, target) = (
        m.transform_point3(record.eye),
        m.transform_point3(record.target),
    );
    // The camera's own up, not a roll about the view axis; the two agree at roll 0.
    let (sin_roll, cos_roll) = record.roll.sin_cos();
    let up = benilla_assets::coords::wow_to_bevy([0.0, -sin_roll, cos_roll]);
    PerspectiveRig {
        root,
        camera: Transform::from_translation(eye).looking_at(target, up),
        projection: pane_projection(record, aspect),
    }
}

/// Drop twin-cache entries whose world material died, as the booths do: the cache alone pins a
/// twin, which would outlive a map teardown; a live tile's `MeshMaterial3d` still holds its own.
fn reap_tile_variants(
    mut events: MessageReader<AssetEvent<WowModelMaterial>>,
    rig: Option<ResMut<TileRig>>,
) {
    let Some(mut rig) = rig else { return };
    for ev in events.read() {
        if let AssetEvent::Removed { id } = ev {
            for light in &mut rig.lights {
                light.variants.remove(id);
            }
        }
    }
}

/// A tile's render layer, its model frame camera's: on a shared one, every camera would draw every
/// other pane's model.
fn tile_layer(frame_slot: usize) -> RenderLayers {
    RenderLayers::layer(UI_MODEL_FRAME_LAYER_BASE + frame_slot)
}

/// The panes' model frames, placed in the UI pass's order at their panes' callback ranks: here,
/// not by the extract, whose memoized conversion would not re-run when a tile lands.
pub(crate) fn compose_tiles(bridge: Res<UiModelTiles>, mut quads: ResMut<UiQuads>) {
    quads.overlays.extend(composite_quads(&bridge));
}

/// Whether a tile draws this frame, the park verdict inverted: it holds a frame, the set
/// [`composite_quads`] places. [`sync_tiles`] inserts each placed pane's frame before any
/// `continue`, and a pane off the screen or past the pool has none, so no drawing pane parks.
fn draws_this_frame(bridge: &UiModelTiles, handle: &FrameHandle) -> bool {
    bridge.cells.contains_key(handle)
}

/// [`compose_tiles`]'s pure half: a model frame marker per tile drawing this frame, sorted by paint
/// key so the overlay diff sees a stable order.
pub(crate) fn composite_quads(bridge: &UiModelTiles) -> Vec<UiQuad> {
    let mut out: Vec<UiQuad> = bridge
        .cells
        .keys()
        .filter_map(|handle| {
            let req = bridge.requests.get(handle)?;
            Some(UiQuad {
                rect: req.rect,
                z_key: req.z_key,
                model: Some(ModelSlot::Tile(*handle)),
                ..default()
            })
        })
        .collect();
    out.sort_by_key(|q| q.z_key);
    out
}

/// The engine's facts for a resident file: its sequences, header bounds and camera count.
fn facts_of(model: &M2Model) -> ModelFileFacts {
    ModelFileFacts {
        sequences: model
            .sequences
            .iter()
            .map(|s| SequenceFacts {
                anim_id: s.anim_id,
                duration_ms: s.duration_ms,
                looping: s.looping,
            })
            .collect(),
        bbox: model
            .bounds
            .as_ref()
            .map_or(([0.0; 3], [0.0; 3]), |b| (b.bbox_min, b.bbox_max)),
        cameras: model.cameras.len() as u32,
    }
}

/// The table rows a tile material's UV transform reads, allocated per material.
#[derive(Clone, Copy, Default)]
struct UvRows {
    trans: Option<(u16, [f32; 2])>,
    affine: Option<u16>,
}

/// Clones a tile batch's relit material with its frame-clip row and, when animated, its own UV
/// rows; `None` when the source is not resident.
fn tile_material(
    materials: &mut Assets<WowModelMaterial>,
    table: &mut MatAnimTable,
    base: &Handle<WowModelMaterial>,
    clip_slot: Option<u16>,
    sub: &benilla_assets::ModelSubmesh,
    animated: bool,
) -> Option<(Handle<WowModelMaterial>, Option<UvRows>)> {
    let mut own = materials.get(base).cloned()?;
    own.extension.anim_slots.w = clip_slot.map_or(0.0, f32::from);
    let seed = [own.extension.sun_scale.z, own.extension.sun_scale.w];
    let trans = (animated && (sub.uv_anim.is_some() || sub.uv_seq.is_some()))
        .then(|| table.alloc())
        .flatten()
        .map(|slot| {
            own.extension.anim_slots.x = f32::from(slot);
            (slot, seed)
        });
    let affine = (animated && (sub.uv_rot_seq.is_some() || sub.uv_scale_seq.is_some()))
        .then(|| table.alloc())
        .flatten()
        .inspect(|&slot| own.extension.anim_slots.z = f32::from(slot));
    let handle = materials.add(own);
    Some((handle, animated.then_some(UvRows { trans, affine })))
}

/// Pushes the UV rows a tile material's clone owns into `uv_parts`.
fn push_uv_part(
    uv_parts: &mut Vec<UvPart>,
    material: &Handle<WowModelMaterial>,
    rows: UvRows,
    sub: &benilla_assets::ModelSubmesh,
) {
    uv_parts.push(UvPart {
        material: material.clone(),
        trans: rows.trans,
        affine: rows.affine,
        uv_anim: sub.uv_anim.clone(),
        uv_seq: sub.uv_seq.clone(),
        uv_rot: sub.uv_rot_seq.clone(),
        uv_scale: sub.uv_scale_seq.clone(),
    });
}

/// What [`build_tile`] made.
struct BuiltTile {
    clips: HashMap<u16, (u16, usize)>,
    clip_slot: Option<u16>,
    parts: Vec<TilePart>,
    uv_parts: Vec<UvPart>,
    emitters: Vec<Entity>,
}

/// Spawn a file's parts, rig and emitters under `root`, the booth bake's recipe for a file with
/// no unit. `None` until the batch materials are ready; the caller retries next frame.
fn build_tile(
    commands: &mut Commands,
    root: Entity,
    model: &M2Model,
    handle: &Handle<M2Model>,
    icon_tex: Option<Handle<Image>>,
    forms: &mut ModelForms,
    meshes: &mut Assets<Mesh>,
    render: &mut TileRender,
    light_slot: usize,
    layer: &RenderLayers,
) -> Option<BuiltTile> {
    if !render.mats.ready() {
        return None;
    }
    let light = render.rig.lights.get(light_slot)?.buffer.clone();
    let fogged = render.rig.lights[light_slot].scene.fog.is_some();
    let layer = layer.clone();
    // The render forms now, unpaced: one small model, on demand.
    forms.ensure_now_rigged(handle, &model.submeshes, meshes);
    let built = forms.slices(handle);
    let (stat_forms, skin_forms) = (built.stat, built.skin.unwrap_or(&[]));

    // The frame-clip row, `anim_slots.w` on every material: the clip is per pane and a twin per
    // (material, light), so every batch draws through a clone of its own.
    let clip_slot = render.table.alloc();
    // Materials first, so a `None` return leaves no half-built tree.
    let mut part_fades: Vec<FadeMaterials> = Vec::with_capacity(model.submeshes.len());
    let mut uv_parts: Vec<UvPart> = Vec::new();
    for (i, sub) in model.submeshes.iter().enumerate() {
        let texture = if sub.icon_slot {
            icon_tex.clone()
        } else {
            sub.texture.clone()
        };
        let world = render.mats.steady(sub, texture.clone(), (i + 1) as u16)?;
        // The twins a fade rides (`0x95fb40` -> model `+0x178`, folded into `+0x19c` at
        // `0x82f288`): the blend material under alpha 1 and the z-fill twin while translucent
        // (`alpha < 0.99999`, `0x821a20`).
        let (world_blend, world_zfill) = render.mats.steady_twins(sub, texture, (i + 1) as u16)?;
        // The twin: this rig's light buffer, and when the pane armed fog the batch's authored fog
        // policy, so an `UNFOGGED` material stays unfogged; no fog forces it off.
        let lane = if fogged {
            VariantLane::RigFogged
        } else {
            VariantLane::RigUnfogged
        };
        let twin = material_variant(
            &mut render.rig.lights[light_slot].variants,
            &light,
            &world,
            render.mats.materials(),
            lane,
        )?;
        let blend_twin = material_variant(
            &mut render.rig.lights[light_slot].variants,
            &light,
            &world_blend,
            render.mats.materials(),
            lane,
        )?;
        let zfill_twin = match &world_zfill {
            Some(z) => Some(material_variant(
                &mut render.rig.lights[light_slot].variants,
                &light,
                z,
                render.mats.materials(),
                lane,
            )?),
            None => None,
        };
        // An animated texture transform also gets its own table rows, off this pane's play head.
        let animated = sub.uv_anim.is_some()
            || sub.uv_seq.is_some()
            || sub.uv_rot_seq.is_some()
            || sub.uv_scale_seq.is_some();
        let (steady_mat, steady_rows) = tile_material(
            render.mats.materials(),
            &mut render.table,
            &twin,
            clip_slot,
            sub,
            animated,
        )?;
        if let Some(rows) = steady_rows {
            push_uv_part(&mut uv_parts, &steady_mat, rows, sub);
        }
        // A batch that already blends or multiplies is its own twin: one clone, one set of rows.
        let own_twin = blend_twin.id() == twin.id();
        let (blend_mat, blend_rows) = if own_twin {
            (steady_mat.clone(), steady_rows)
        } else {
            tile_material(
                render.mats.materials(),
                &mut render.table,
                &blend_twin,
                clip_slot,
                sub,
                animated,
            )?
        };
        if !own_twin {
            if let Some(rows) = blend_rows {
                push_uv_part(&mut uv_parts, &blend_mat, rows, sub);
            }
        }
        let zfill_mat = match &zfill_twin {
            Some(z) => Some(
                tile_material(
                    render.mats.materials(),
                    &mut render.table,
                    z,
                    clip_slot,
                    sub,
                    false,
                )?
                .0,
            ),
            None => None,
        };
        part_fades.push(FadeMaterials {
            cutout: steady_mat,
            blend: blend_mat,
            bake_blend: None,
            zfill: zfill_mat,
            always_transparent: sub.geometry.always_transparent,
            instance_alpha: 1.0,
        });
    }

    // The rig, when the file has bones: the collapsed pose and a palette slot. Bone billboards
    // are not applied, since the tile camera is not the world's; no shipped UI file has one.
    let mut pose: Option<RigPose> = None;
    let mut slot: u16 = 0;
    let mut clips: HashMap<u16, (u16, usize)> = HashMap::new();
    if !model.skeleton.joints.is_empty() {
        let p = RigPose::new(root, &model.skeleton).without_camera_billboards();
        slot = RigSkin::allocate_bones(
            &mut render.palettes,
            model.skeleton.joints.len() as u32,
            model.inverse_bindposes.clone(),
        )
        .map_or(0, |rig| {
            let s = rig.slot;
            commands.entity(root).insert(rig);
            render.palettes.mark_mirrored(s);
            s
        });
        if let Some(anims) = &model.animations {
            for (idx, c) in anims.clips.iter().enumerate() {
                clips.entry(c.anim_id).or_insert((idx as u16, c.seq_index));
            }
            // A held player, seeked every frame to the engine's play head.
            let player = AnimPlayer::default();
            commands.entity(root).insert((player, anims.clone()));
            if let Some(drive) = GlobalSeqDrive::new_rig(&anims.global_bones, p.locals.len()) {
                commands.entity(root).insert(drive);
            }
        }
        pose = Some(p);
    }

    // The parts.
    let mut parts = Vec::with_capacity(model.submeshes.len());
    for (i, sub) in model.submeshes.iter().enumerate() {
        let use_rig = slot != 0 && skin_forms.get(i).is_some();
        let mesh = if use_rig {
            skin_forms[i].clone()
        } else {
            stat_forms
                .get(i)
                .map(|(h, _)| h.clone())
                .unwrap_or_default()
        };
        let tag_slot = if use_rig { slot } else { 0 };
        let mut child = commands.spawn((
            Mesh3d(mesh),
            MeshMaterial3d(part_fades[i].cutout.clone()),
            MeshTag(benilla_world::mesh_tag::spawn_tag(tag_slot, 1.0)),
            Transform::IDENTITY,
            layer.clone(),
            ChildOf(root),
            // Skinned or not, a tile's part is framed by construction; there is no cull to lose.
            NoFrustumCulling,
            part_fades[i].clone(),
        ));
        if use_rig {
            child.insert(RigPart(root));
        }
        parts.push(TilePart {
            entity: child.id(),
            anim: sub.alpha_anim.clone(),
        });
    }

    // The emitters: on their bone's anchor, or the root for a boneless file; clocked by the
    // root's player, sized per frame, lit by the tile's buffer but not fogged by it (the effect
    // lane reads its own fog uniform), so a fogged pane's cloud draws unfogged.
    let mut emitters = Vec::new();
    for em in &model.emitters {
        let (owner, pivot) = match pose.as_mut() {
            Some(p) => p
                .anchor_for(commands, root, em.def.bone)
                .map_or((root, [0.0; 3]), |joint| (joint, em.bone_pivot)),
            None => (root, [0.0; 3]),
        };
        let Some(e) = spawn_emitter(
            commands,
            em,
            Transform::IDENTITY,
            EmitterFrames {
                owner: Some((owner, pivot)),
                anchor: Some(root),
                alpha: None,
                light_node: None,
                on_owner_loss: OwnerLoss::Free,
                // A tile's batches carry no sort key.
                sort_group: None,
                sort_host: None,
                // A UI model tile is not in the world's scene animate list.
                link_root: None,
            },
            EmitClock::Host(root),
        ) else {
            continue;
        };
        commands.entity(e).insert((
            layer.clone(),
            ChildOf(root),
            EffectLightOverride(light.clone()),
        ));
        emitters.push(e);
    }

    if let Some(p) = pose {
        commands.entity(root).insert((p, StageRig));
    }
    // Not `spawn_anim_host`, the world's placement recipe: a widget arms exactly what Lua asked.
    let _ = spawn_anim_host;
    Some(BuiltTile {
        clips,
        clip_slot,
        parts,
        uv_parts,
        emitters,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_ui::script::UiScript;

    /// A tile batch of an opaque material draws its blend twin while the pane alpha is below 1,
    /// and its steady material at 1 (`0x95fb40` -> model `+0x178`, folded into `+0x19c` at
    /// `0x82f288`).
    #[test]
    fn a_tile_part_at_pane_alpha_half_carries_the_blend_material() {
        let assets = Assets::<WowModelMaterial>::default();
        let cutout = assets.reserve_handle();
        let blend = assets.reserve_handle();
        let fm = FadeMaterials {
            cutout: cutout.clone(),
            blend: blend.clone(),
            bake_blend: None,
            zfill: None,
            always_transparent: false,
            instance_alpha: 1.0,
        };
        let mut tag = MeshTag(benilla_world::mesh_tag::spawn_tag(0, 1.0));
        let mut vis = Visibility::Inherited;
        let mut mat = MeshMaterial3d(cutout.clone());
        place_tile_part(&mut tag, &mut vis, Some(&mut mat), Some(&fm), 0.5, 0.5);
        assert_eq!(mat.0, blend, "a pane alpha below 1 draws the blend twin");
        place_tile_part(
            &mut tag,
            &mut vis,
            Some(&mut mat),
            Some(&fm),
            0.999_995,
            0.999_995,
        );
        assert_eq!(
            mat.0, cutout,
            "a hair under 1 stays opaque, the 0x821a20 alpha < 0.99999 threshold"
        );
        place_tile_part(&mut tag, &mut vis, Some(&mut mat), Some(&fm), 1.0, 1.0);
        assert_eq!(mat.0, cutout, "alpha 1 settles back to the steady material");
        place_tile_part(&mut tag, &mut vis, Some(&mut mat), Some(&fm), 0.0, 0.0);
        assert_eq!(vis, Visibility::Hidden, "A <= 0 hides the batch");
    }

    #[test]
    fn the_composite_places_the_bridges_frames_at_their_requests() {
        // Two real handles; the bridge only keys by them.
        let mut arena = benilla_ui::widget::WidgetArena::new();
        let handle = arena.create(benilla_ui::widget::FrameKind::Frame, None, None);
        let stray = arena.create(benilla_ui::widget::FrameKind::Frame, None, None);
        let req = TileRequest {
            path: r"Interface\Cooldown\UI-Cooldown-Indicator.mdx".into(),
            size_px: UVec2::new(63, 63),
            px_per_unit: 1680.75,
            pos_px_per_unit: 2742.62,
            star_px_per_unit: 2742.62,
            facing: 0.0,
            position: Vec3::ZERO,
            root_scale: 1.0,
            root_pos: Vec3::ZERO,
            camera: None,
            light: ModelLight::default(),
            fog: None,
            icon: None,
            rect: Rect::new(303.2, 767.1, 334.9, 798.8),
            z_key: 3_458_840_389_530_157_056,
            alpha: 0.5,
        };
        let mut bridge = UiModelTiles::default();
        bridge.requests.insert(handle, req.clone());
        assert!(composite_quads(&bridge).is_empty(), "no frame yet: nothing");
        bridge.cells.insert(
            handle,
            Cell {
                origin: UVec2::new(67, 2),
                size: UVec2::new(63, 63),
            },
        );
        // A frame the reaper's request drop orphaned: nothing to place it at.
        bridge.cells.insert(
            stray,
            Cell {
                origin: UVec2::new(2, 2),
                size: UVec2::new(63, 63),
            },
        );
        let quads = composite_quads(&bridge);
        assert_eq!(quads.len(), 1, "one frame with a request is placed once");
        let q = &quads[0];
        assert_eq!(q.rect, req.rect);
        assert_eq!(q.z_key, req.z_key);
        assert_eq!(
            q.model,
            Some(ModelSlot::Tile(handle)),
            "a model frame, no quad"
        );
        assert!(q.texture.is_none());
    }

    #[test]
    fn the_park_verdict_is_exactly_what_the_composite_places() {
        let mut arena = benilla_ui::widget::WidgetArena::new();
        let mut bridge = UiModelTiles::default();
        // Three panes on the paint list; the first two hold a frame, the third is off the screen.
        let panes: Vec<FrameHandle> = (0..3)
            .map(|_| arena.create(benilla_ui::widget::FrameKind::Frame, None, None))
            .collect();
        for (i, &h) in panes.iter().enumerate() {
            bridge.requests.insert(
                h,
                TileRequest {
                    path: r"Interface\Buttons\UI-AutoCastButton.mdx".into(),
                    size_px: UVec2::new(63, 63),
                    px_per_unit: 1.0,
                    pos_px_per_unit: 1.0,
                    star_px_per_unit: 1.0,
                    facing: 0.0,
                    position: Vec3::ZERO,
                    root_scale: 1.0,
                    root_pos: Vec3::ZERO,
                    camera: None,
                    light: ModelLight::default(),
                    fog: None,
                    icon: None,
                    rect: Rect::new(0.0, 0.0, 63.0, 63.0),
                    z_key: 1_000 + i as u64,
                    alpha: 1.0,
                },
            );
            if i < 2 {
                bridge.cells.insert(
                    h,
                    Cell {
                        origin: UVec2::new(2 + 65 * i as u32, 2),
                        size: UVec2::new(63, 63),
                    },
                );
            }
        }
        let drawn: std::collections::HashSet<u64> =
            composite_quads(&bridge).iter().map(|q| q.z_key).collect();
        assert_eq!(drawn.len(), 2, "two hold a frame, so two are placed");
        for (i, &h) in panes.iter().enumerate() {
            assert_eq!(
                draws_this_frame(&bridge, &h),
                drawn.contains(&(1_000 + i as u64)),
                "pane {i}: the park verdict and the composite must agree"
            );
        }
    }

    /// `UI-Cooldown-Indicator.m2` as `benilla-extract m2seq` reads it: two clamped 1000 ms
    /// sequences, ids 0 (the sweep) and 1 (the flash).
    const COOLDOWN_FILE: &str = r"Interface\Cooldown\UI-Cooldown-Indicator.mdx";
    fn cooldown_facts() -> ModelFileFacts {
        ModelFileFacts {
            sequences: vec![
                SequenceFacts {
                    anim_id: 0,
                    duration_ms: 1000,
                    looping: false,
                },
                SequenceFacts {
                    anim_id: 1,
                    duration_ms: 1000,
                    looping: false,
                },
            ],
            bbox: ([0.0; 3], [0.0; 3]),
            cameras: 0,
        }
    }

    /// A fresh VM that builds a shown cooldown pane with `world` lent, the `CooldownFrameTemplate`
    /// (`Cooldown.xml`) every action button inherits.
    fn vm_with_a_cooldown_pane(world: &mut World) -> UiScript {
        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);
        crate::ui_host::script::live::lend_world(world, &mut s, |s| {
            s.run(&format!(
                r#"cd = CreateFrame("Model", "CD", UIParent) cd:SetWidth(36) cd:SetHeight(36)
                   cd:SetPoint("CENTER", UIParent, "CENTER", 0, 0) cd:SetModel("{}")"#,
                COOLDOWN_FILE.replace('\\', "\\\\")
            ))
        })
        .expect("build the pane");
        s.resolve();
        s
    }

    /// `SetModel` creates the file's model inside the call (`0x95f9c2` -> `0x81f8f0`), and a
    /// resident file's loaded callback runs in its registration (`0x960178` -> `0x8251b0`): a
    /// rebuilt VM's pane on a file the host holds is seeded before `SetModel` returns.
    #[test]
    fn a_rebuilt_vm_is_told_about_a_file_the_host_already_loaded() {
        let key = benilla_ui::widget::model_key(COOLDOWN_FILE);
        let mut world = World::new();
        world.init_resource::<ModelFiles>();

        // Session 1: nothing is resident, so the file is loading.
        let mut first = vm_with_a_cooldown_pane(&mut world);
        assert!(
            first.visible_model_panes().is_empty(),
            "no facts yet ⇒ the pane is not on the paint list (the reference's draw gate)"
        );
        assert!(
            first.waiting_model_files().is_empty(),
            "asked inside the call"
        );
        // …the asset lands: the facts are handed over and kept beside the handle.
        world
            .resource_mut::<ModelFiles>()
            .loaded
            .insert(key.clone(), (Handle::default(), cooldown_facts()));
        first.set_model_facts(COOLDOWN_FILE, cooldown_facts());
        assert_eq!(first.visible_model_panes().len(), 1);

        // Session 2, the logout/login (or `/reload`) rebuild: a fresh VM, the same file.
        let second = vm_with_a_cooldown_pane(&mut world);
        assert!(
            second.waiting_model_files().is_empty(),
            "the file is resident: nothing waits and nothing loads"
        );
        assert!(
            second.has_model_facts(COOLDOWN_FILE),
            "answered inside the `SetModel` call"
        );
        assert_eq!(
            second.visible_model_panes().len(),
            1,
            "the second session's cooldown pane must paint exactly like the first's"
        );
    }

    /// A VM built out of the world, as a sliced in-game UI load builds it, names a file that lands
    /// while another VM holds the world: the landing answers that VM, so the new one is handed the
    /// facts when its load ends, or its pane never takes a rect (the world map's player arrow on
    /// the first login of a session).
    #[test]
    fn a_vm_built_while_its_file_landed_is_handed_the_facts() {
        let key = benilla_ui::widget::model_key(COOLDOWN_FILE);
        let mut world = World::new();
        world.init_resource::<ModelFiles>();

        let mut building = vm_with_a_cooldown_pane(&mut world);
        assert_eq!(building.model_files_awaited(), vec![key.clone()]);
        // The file lands with the world's VM answered, not this one.
        world
            .resource_mut::<ModelFiles>()
            .loaded
            .insert(key.clone(), (Handle::default(), cooldown_facts()));
        assert!(building.visible_model_panes().is_empty());

        deliver_resident_files(&world, &mut building);
        assert_eq!(building.visible_model_panes().len(), 1);
        assert!(building.model_files_awaited().is_empty());
    }

    #[test]
    fn a_new_vm_inherits_nothing_keyed_by_a_frame_handle() {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let mut table = MatAnimTable::default();
        let mut bridge = UiModelTiles::default();
        let mut state = TileState::default();

        let mut arena = benilla_ui::widget::WidgetArena::new();
        let handle = arena.create(benilla_ui::widget::FrameKind::Frame, None, None);
        let clip_slot = table.alloc().expect("a fresh table has rows");
        state.tiles.insert(
            handle,
            Tile {
                root,
                key: benilla_ui::widget::model_key(COOLDOWN_FILE),
                icon: None,
                m2: Handle::default(),
                built: true,
                light_slot: 0,
                frame_slot: 0,
                clips: HashMap::new(),
                armed: None,
                clip_slot: Some(clip_slot),
                parts: Vec::new(),
                uv_parts: Vec::new(),
                emitters: Vec::new(),
                last_seen: 1,
                parked: false,
            },
        );
        bridge.requests.insert(
            handle,
            TileRequest {
                path: COOLDOWN_FILE.into(),
                size_px: UVec2::new(36, 36),
                px_per_unit: 1.0,
                pos_px_per_unit: 1.0,
                star_px_per_unit: 1.0,
                facing: 0.0,
                position: Vec3::ZERO,
                root_scale: 1.0,
                root_pos: Vec3::ZERO,
                camera: None,
                light: ModelLight::default(),
                fog: None,
                icon: None,
                rect: Rect::new(0.0, 0.0, 36.0, 36.0),
                z_key: 1,
                alpha: 1.0,
            },
        );
        bridge.cells.insert(
            handle,
            Cell {
                origin: UVec2::splat(2),
                size: UVec2::splat(36),
            },
        );

        let one = UiScript::new().expect("VM");
        let two = UiScript::new().expect("VM");
        assert_ne!(one.session(), two.session(), "each VM has its own identity");

        let mut apply = |state: &mut TileState, bridge: &mut UiModelTiles, s: Option<&UiScript>| {
            let mut queue = bevy::ecs::world::CommandQueue::default();
            {
                let mut commands = Commands::new(&mut queue, &world);
                state.adopt_vm(
                    s.map_or(0, UiScript::session),
                    bridge,
                    &mut commands,
                    &mut table,
                );
            }
            queue.apply(&mut world);
        };

        // Adopting the VM these tiles belong to changes nothing…
        state.session = one.session();
        apply(&mut state, &mut bridge, Some(&one));
        assert_eq!(state.tiles.len(), 1);
        assert_eq!(bridge.requests.len(), 1);

        // …and the rebuild drops the lot.
        apply(&mut state, &mut bridge, Some(&two));
        assert!(
            state.tiles.is_empty(),
            "a dead VM's tiles must not be reused"
        );
        assert!(bridge.requests.is_empty() && bridge.cells.is_empty());
        assert!(
            world.get_entity(root).is_err(),
            "the tile's tree goes with it — a live root would keep drawing in a pane"
        );
        assert_eq!(
            table.alloc(),
            Some(clip_slot),
            "the tile's mat-anim rows go back to the table"
        );
    }

    /// The tile pass runs behind the paint's walk, so a pane draws in its `SetModel`'s frame
    /// (`0x95f9c2`, `0x960240` -> `0x95fc30`): the walk adopts a rebuilt VM ahead of its first
    /// requests, and the pass's own edge behind it keeps them.
    #[test]
    fn a_new_vms_first_requests_outlive_the_tile_pass_behind_the_walk() {
        let mut world = World::new();
        let mut table = MatAnimTable::default();
        let mut bridge = UiModelTiles::default();
        let mut state = TileState::default();
        let mut arena = benilla_ui::widget::WidgetArena::new();
        let handle = arena.create(benilla_ui::widget::FrameKind::Frame, None, None);
        let req = || persp_req(UVec2::splat(36), 1.0, Vec3::ZERO, 0.0);
        let mut pass = |state: &mut TileState, bridge: &mut UiModelTiles, session: u64| {
            let mut queue = bevy::ecs::world::CommandQueue::default();
            {
                let mut commands = Commands::new(&mut queue, &world);
                state.adopt_vm(session, bridge, &mut commands, &mut table);
            }
            queue.apply(&mut world);
        };

        // The first VM's walk, then its pass.
        bridge.adopt_vm(1);
        bridge.requests.insert(handle, req());
        pass(&mut state, &mut bridge, 1);
        assert_eq!(bridge.requests.len(), 1);

        // The rebuilt VM's first walk drops the old VM's request and publishes its own, once…
        bridge.adopt_vm(2);
        assert!(bridge.requests.is_empty(), "the handle names another frame");
        bridge.requests.insert(handle, req());
        // …and the pass behind it, in that frame, still reads it.
        pass(&mut state, &mut bridge, 2);
        assert_eq!(
            bridge.requests.len(),
            1,
            "the pass behind the walk must not drop what the walk just published"
        );

        // No VM: no walk runs, and the pass's edge clears the map.
        pass(&mut state, &mut bridge, 0);
        assert!(bridge.requests.is_empty());
    }

    /// A perspective-leg `TileRequest` with only the terms the leg reads.
    fn persp_req(size: UVec2, root_scale: f32, root_pos: Vec3, facing: f32) -> TileRequest {
        TileRequest {
            path: String::new(),
            size_px: size,
            px_per_unit: 1.0,
            pos_px_per_unit: 1.0,
            star_px_per_unit: 1.0,
            facing,
            position: Vec3::ZERO,
            root_scale,
            root_pos,
            camera: Some(0),
            light: ModelLight::default(),
            fog: None,
            icon: None,
            rect: Rect::new(0.0, 0.0, 1.0, 1.0),
            z_key: 0,
            alpha: 1.0,
        }
    }

    /// `HumanMale`'s camera 1 as `benilla-extract m2cam` reads it, matching the reference to the
    /// digit.
    fn human_male_cam1() -> benilla_assets::PortraitCamera {
        let wow = benilla_assets::coords::wow_to_bevy;
        benilla_assets::PortraitCamera {
            eye: wow([3.6585, 0.0338, 0.9227]),
            target: wow([-0.3644, 0.0291, 0.9873]),
            roll: 0.0,
            fov: 0.97991,
            near: 0.222_222_22,
            far: 27.777_779,
        }
    }

    /// The client's projection, a diagonal fov: `t = tan(fovy / (2·√(aspect²+1)))`, `m11 = 1/t`,
    /// `m00 = m11/aspect`. The numbers are the reference's worked checks: `θ = 0.287938 · fov` at
    /// 318×224, `0.346523 · fov` at 233×224, and `t = 0.1449700` for the fallback camera's
    /// `fov = 0.5`.
    #[test]
    fn the_perspective_projection_is_the_clients_diagonal_fov_matrix() {
        use bevy::camera::CameraProjection;

        // The fallback camera's worked line: `fov = 0.5` at the pet pane's 318×224.
        let cam = benilla_assets::PortraitCamera {
            eye: Vec3::new(0.0, 0.0, 5.0),
            target: Vec3::ZERO,
            roll: 0.0,
            fov: 0.5,
            near: 1.0 / 36.0,
            far: 5000.0,
        };
        let aspect: f32 = 318.0 / 224.0;
        assert!((aspect - 1.419_642_9).abs() < 1e-6);
        let m = pane_projection(&cam, aspect).get_clip_from_view();
        let t = 1.0 / m.y_axis.y;
        assert!((t - 0.144_97).abs() < 1e-5, "t = {t}");
        assert!(
            (m.x_axis.x - m.y_axis.y / aspect).abs() < 1e-6,
            "m00 = m11/aspect: {} vs {}",
            m.x_axis.x,
            m.y_axis.y / aspect
        );
        // The two worked half-angles, as fractions of the record fov.
        for (w, h, want) in [(318.0, 224.0, 0.287_938), (233.0, 224.0, 0.346_523_f32)] {
            let a: f32 = w / h;
            let theta = (0.5_f32 * cam.fov / (a * a + 1.0).sqrt()) / cam.fov;
            assert!((theta - want).abs() < 1e-5, "{w}x{h}: {theta} vs {want}");
        }
    }

    /// The eye and target ride the root the geometry is drawn through, so a model point's
    /// clip-space `x/w` and `y/w` do not move with scale or offset.
    #[test]
    fn scale_and_position_cancel_on_the_perspective_leg() {
        use bevy::camera::CameraProjection;

        let cam = human_male_cam1();
        let aspect: f32 = 318.0 / 224.0;
        // Points spread over a character-sized body, in model space.
        let probes = [
            Vec3::ZERO,
            benilla_assets::coords::wow_to_bevy([0.0, 0.0, 1.8]),
            benilla_assets::coords::wow_to_bevy([0.3, -0.4, 1.0]),
            benilla_assets::coords::wow_to_bevy([-0.2, 0.5, 0.2]),
        ];
        let ndc = |req: &TileRequest| -> Vec<Vec2> {
            let leg = perspective_rig(&cam, req, aspect);
            let clip = leg.projection.get_clip_from_view() * leg.camera.to_matrix().inverse();
            probes
                .iter()
                .map(|p| {
                    let c = clip * leg.root.to_matrix() * p.extend(1.0);
                    Vec2::new(c.x / c.w, c.y / c.w)
                })
                .collect()
        };
        let base = ndc(&persp_req(UVec2::new(318, 224), 1.0, Vec3::ZERO, 0.0));
        for (label, req) in [
            (
                "SetModelScale(3)",
                persp_req(UVec2::new(318, 224), 3.0, Vec3::ZERO, 0.0),
            ),
            (
                "SetModelScale(0.25)",
                persp_req(UVec2::new(318, 224), 0.25, Vec3::ZERO, 0.0),
            ),
            (
                "SetPosition(0.4, -0.3, 0.9)",
                persp_req(UVec2::new(318, 224), 1.0, Vec3::new(0.4, -0.3, 0.9), 0.0),
            ),
            (
                "both at once",
                persp_req(UVec2::new(318, 224), 2.5, Vec3::new(-1.0, 2.0, 0.5), 0.0),
            ),
        ] {
            for (a, b) in base.iter().zip(ndc(&req)) {
                assert!(
                    (a.x - b.x).abs() < 2e-4 && (a.y - b.y).abs() < 2e-4,
                    "{label}: {a:?} vs {b:?} — the camera must ride the same root the model does"
                );
            }
        }

        // On the orthographic leg scale does not cancel: `px_per_unit` is the model's size.
        assert_ne!(
            persp_req(UVec2::new(318, 224), 1.0, Vec3::ZERO, 0.0).px_per_unit,
            0.0
        );
    }

    /// At roll 0 the up the reference builds is model-space `+Z`, the axis `SetFacing` turns about,
    /// so eye, target, geometry and up turn together; on `<PlayerModel>`'s frozen camera a facing
    /// does show.
    #[test]
    fn facing_cancels_on_the_perspective_leg_too() {
        use bevy::camera::CameraProjection;

        let cam = human_male_cam1();
        let aspect: f32 = 318.0 / 224.0;
        let probes = [
            benilla_assets::coords::wow_to_bevy([0.0, 0.0, 1.8]),
            benilla_assets::coords::wow_to_bevy([0.3, -0.4, 1.0]),
            benilla_assets::coords::wow_to_bevy([-0.2, 0.5, 0.2]),
        ];
        let ndc = |facing: f32| -> Vec<Vec2> {
            let req = persp_req(UVec2::new(318, 224), 1.0, Vec3::ZERO, facing);
            let leg = perspective_rig(&cam, &req, aspect);
            let clip = leg.projection.get_clip_from_view() * leg.camera.to_matrix().inverse();
            probes
                .iter()
                .map(|p| {
                    let c = clip * leg.root.to_matrix() * p.extend(1.0);
                    Vec2::new(c.x / c.w, c.y / c.w)
                })
                .collect()
        };
        let base = ndc(0.0);
        for facing in [0.61, 1.0, std::f32::consts::PI, -2.4] {
            for (a, b) in base.iter().zip(ndc(facing)) {
                assert!(
                    (a.x - b.x).abs() < 2e-4 && (a.y - b.y).abs() < 2e-4,
                    "facing {facing}: {a:?} vs {b:?} — the camera turns with the model"
                );
            }
        }
        // On the orthographic leg a facing turns the model in the screen plane.
        let turned = wow_to_screen()
            * Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)
            * benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]);
        assert!((turned - Vec3::Y).length() < 1e-5, "{turned}");
    }

    /// `HumanMale`'s camera 1: the eye 4.02 model units in front of the target on the model's own
    /// `+X`, at chest height, looking at it with WoW `+Z` up.
    #[test]
    fn the_perspective_camera_is_the_records_lookat() {
        let cam = human_male_cam1();
        let leg = perspective_rig(
            &cam,
            &persp_req(UVec2::new(318, 224), 1.0, Vec3::ZERO, 0.0),
            318.0 / 224.0,
        );
        assert!(
            (leg.camera.translation - cam.eye).length() < 1e-5,
            "the eye"
        );
        let fwd = leg.camera.forward().as_vec3();
        let want = (cam.target - cam.eye).normalize();
        assert!((fwd - want).length() < 1e-5, "{fwd:?} vs {want:?}");
        // Each shipped model's record authors its own eye distance: that is what normalizes panes.
        let d = (cam.target - cam.eye).length();
        assert!((d - 4.0234).abs() < 1e-3, "authored eye distance {d}");
        // Up is the model's own up, not the camera's roll-free default in some other frame.
        assert!(leg.camera.up().as_vec3().dot(Vec3::Y) > 0.9);
    }

    #[test]
    fn the_axis_fix_is_the_ortho_legs_frame() {
        let q = wow_to_screen();
        let wow = |v: [f32; 3]| q * benilla_assets::coords::wow_to_bevy(v);
        assert!((wow([1.0, 0.0, 0.0]) - Vec3::X).length() < 1e-6);
        assert!((wow([0.0, 1.0, 0.0]) - Vec3::Y).length() < 1e-6);
        assert!((wow([0.0, 0.0, 1.0]) - Vec3::Z).length() < 1e-6);
        // A facing of +90° about WoW +Z turns +X into +Y on screen (CCW).
        let turned = q
            * Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)
            * benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]);
        assert!((turned - Vec3::Y).length() < 1e-5, "{turned}");
    }
}
