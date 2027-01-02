//! Unit-frame portraits and the full-body model panes, baked off-screen.
//!
//! The 1.12 client renders a unit's model once into a 64² texture, frozen until the model changes,
//! and stamps a round stencil into it. A booth here bakes the same still and the UI cuts the circle
//! at draw time. The body panes run the same pipeline, square at 512², framed through the model's
//! `<PlayerModel>` camera ([`framing::body_frame`]) and spun to a yaw.
//!
//! A booth holds a copy of the unit in its frame's scene, built by the world's dressing code, and
//! takes it again when the unit's dressed look changes ([`PortraitPart`] is that look's key);
//! until the model loads the slot shows a 2D stand-in, where the reference leaves it blank and
//! loads a stand-in only for a unit it holds no object for. Framing is the model's authored
//! portrait camera, the one `cameraLookup[0]` selects, through the diagonal-FOV projection
//! ([`WowPortraitProjection`]); a camera-less model falls back to [`frame`]. The bake is a fresh
//! instance frozen at Stand.
//!
//! Deviation: the round portraits bake at 256², not 64², because the 64² still is a resolution
//! limit, not a look. Their light is the reference bake's own (`light::BoothLight`).
//!
//! The frozen Stand phase is t=0; the reference's sampling clock is untraced.
//!
//! `WOW_PORTRAIT_TEST=<Model\Path.mdx>` (with `WOW_PORTRAIT_TEST_SKIN=<blp>`) bakes that model into
//! every slot without a server.

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{PerspectiveProjection, Projection, RenderTarget, RenderTargetInfo};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::view::Msaa;

use crate::target::Selection;
use crate::units::entities::Creatures;
use benilla_assets::materials::WowModelMaterial;
use benilla_session::net::{NetEntity, SelfPlayer};

mod framing;
pub(crate) use framing::{
    attachment_point, pane_projection, PortraitAnchors, WowPortraitProjection,
};
use framing::{body_frame, frame, PORTRAIT_FOV};
mod booth;
#[cfg(test)]
pub(crate) use booth::stand_stage;
/// Translucency twins, one type for the preview and booth halves of a batch so they agree.
pub(crate) use booth::BoothTwins;
use booth::{
    clear_booth_rig, spawn_booth_model, spawn_booth_own_emitters, BoothBillboardSpec, BoothMotion,
    BoothPart,
};
mod dressup;
pub(crate) use dressup::DressUpPreview;
mod glue_booth;
pub(crate) use glue_booth::{
    CreateLook, GhostEffect, GhostKit, GlueCharWant, GlueLook, GluePetWant, GluePreview, GlueScene,
    GlueUnits, PaneLights, PetLook, PreviewLoops, SceneFog, SelectLook, GLUE_SLOT,
};
mod frame_units;
pub(crate) use frame_units::{batch_marks, FrameLoops, FrameRelit};
mod light;
pub(crate) use light::{material_variant, VariantLane};
use light::{model_pane_light, studio_light, BoothLight};
pub(crate) mod test_bake;

/// The round portrait slots, each with its own layer and camera. `"npc"` is an interaction
/// interact target ([`crate::windows::session::InteractTarget`]), `"questnpc"` the quest window's
/// giver ([`crate::windows::quest::QuestGiver::quest_npc`]); `"targettarget"` resolves only while
/// drawn, and so do a party member's pet, `"partypetN"`, the vehicle, the focus and the loot source
/// `SetLootPortrait` binds ([`benilla_ui::script::LOOT_PORTRAIT_UNIT`]).
///
/// Deviation: a fixed list. The binding (`0x6113e0`) resolves any token through the `Unit*`
/// resolver; a token off this list draws nothing.
const SLOTS: [&str; 17] = [
    "player",
    "target",
    "targettarget",
    "pet",
    "npc",
    "questnpc",
    "vehicle",
    "focus",
    "party1",
    "party2",
    "party3",
    "party4",
    "partypet1",
    "partypet2",
    "partypet3",
    "partypet4",
    benilla_ui::script::LOOT_PORTRAIT_UNIT,
];
/// The character window's full-body pane: the dressed player, sampled square.
pub(crate) const PAPERDOLL_SLOT: &str = "paperdoll";
/// The tabard designer's pane: the player, at a facing of its own (`0x9606e0` writes one
/// frame's).
const TABARD_SLOT: &str = "tabard";
/// The inspect window's full-body pane: the paper doll's bake pointed at another player.
const INSPECT_SLOT: &str = "inspect";
/// The pet paper doll's full-body pane, a booth of its own because the `"pet"` slot is a 256²
/// bust with no yaw.
const PETDOLL_SLOT: &str = "petdoll";
/// The stable window's pane, whose subject may be a stabled pet with no world object
/// ([`StableBooth`]).
const STABLE_SLOT: &str = "stable";
/// The companion page's pane, whose subject is a creature with no world object
/// ([`CompanionBooth`]).
const COMPANION_SLOT: &str = "companion";

/// Which booth a `<Model>`/`<PlayerModel>` pane samples, keyed by the pane's global name from the
/// stock file (`PaperDollFrame.xml`, `TabardFrame.xml`, `PetPaperDollFrame.xml`,
/// `InspectPaperDollFrame.xml`, `PetStable.xml`, `DressUpFrame.xml`,
/// `Blizzard_AuctionDressUp.xml`). A pane not in this table draws nothing.
const MODEL_PANE_BOOTHS: [(&str, &str); 8] = [
    ("CharacterModelFrame", PAPERDOLL_SLOT),
    ("TabardModel", TABARD_SLOT),
    ("PetModelFrame", PETDOLL_SLOT),
    ("InspectModelFrame", INSPECT_SLOT),
    ("PetStableModel", STABLE_SLOT),
    ("CompanionModelFrame", COMPANION_SLOT),
    ("DressUpModel", dressup::DRESSUP_SLOT),
    // Deviation: the auction house's dressing room shares the one dressing-room booth, because the
    // app's `TryOn`/`Dress` intents are not per-widget; the reference's two widgets each clone
    // their own model.
    ("AuctionDressUpModel", dressup::DRESSUP_SLOT),
];

/// The booth a named model pane samples, or `None` for a pane no window has claimed.
pub(crate) fn model_pane_booth(name: &str) -> Option<&'static str> {
    MODEL_PANE_BOOTHS
        .iter()
        .find(|(pane, _)| *pane == name)
        .map(|(_, slot)| *slot)
}

/// A body pane's slot token as the `'static` its [`crate::ui_host::pass::ModelSlot`] carries.
fn pane_slot(token: &str) -> Option<&'static str> {
    MODEL_PANE_BOOTHS
        .iter()
        .map(|(_, slot)| *slot)
        .find(|slot| *slot == token)
}

/// The model frame slot a booth render layer belongs to: every body pane and the glue scene is a
/// model frame drawn in place; the round portrait layers are not.
pub(crate) fn booth_slot_of_layer(
    layers: &RenderLayers,
) -> Option<crate::ui_host::pass::ModelSlot> {
    let layer = layers.iter().next()?;
    match layer {
        PAPERDOLL_LAYER => Some(crate::ui_host::pass::ModelSlot::Booth(PAPERDOLL_SLOT)),
        TABARD_LAYER => Some(crate::ui_host::pass::ModelSlot::Booth(TABARD_SLOT)),
        INSPECT_LAYER => Some(crate::ui_host::pass::ModelSlot::Booth(INSPECT_SLOT)),
        PETDOLL_LAYER => Some(crate::ui_host::pass::ModelSlot::Booth(PETDOLL_SLOT)),
        STABLE_LAYER => Some(crate::ui_host::pass::ModelSlot::Booth(STABLE_SLOT)),
        COMPANION_LAYER => Some(crate::ui_host::pass::ModelSlot::Booth(COMPANION_SLOT)),
        GLUE_LAYER => Some(crate::ui_host::pass::ModelSlot::GlueScene),
        DRESSUP_LAYER => Some(crate::ui_host::pass::ModelSlot::Booth(
            dressup::DRESSUP_SLOT,
        )),
        _ => None,
    }
}

/// A model frame's syncs take a model out of its frame's walk (a select record another one
/// replaced, `0x827560` at `0x4e3d1c`/`0x4e3d3e`) inside the click's own handler, ahead of the
/// frame's update and draw (`0x960280`, `0x95ff39`), so 12340 never draws that model's effects in
/// the click's frame. Benilla steps every scene's effects in the scene step, before the UI render
/// where these syncs run, so the draws a model that left its walk made this frame are withdrawn
/// here; from the next frame its effects neither step nor draw
/// ([`benilla_world::scene_list::FrameReach`]).
///
/// Only a frame scene's effect that passed its walk in this frame's step can have drawn, so only
/// those are walked again, once per model; the effect draws are read only when one of them has
/// left its walk since (a click's frame), and the world's effects cost nothing otherwise.
pub(crate) fn retract_unreached_frame_effects(
    mut quads: ResMut<benilla_world::particles::buffer::EffectQuads>,
    clouds: Query<
        (Entity, &benilla_world::particles::ParticleEmitter),
        With<benilla_world::scene_list::FrameSceneMember>,
    >,
    trails: Query<
        (Entity, &benilla_world::ribbons::RibbonTrail),
        With<benilla_world::scene_list::FrameSceneMember>,
    >,
    reach: benilla_world::scene_list::FrameReach,
    mut walks: Local<Vec<(Entity, bool)>>,
    mut gone: Local<Vec<Entity>>,
) {
    walks.clear();
    gone.clear();
    let walked = clouds
        .iter()
        .filter(|(_, c)| c.walked_in_frame())
        .map(|(e, c)| (e, c.frame_model()))
        .chain(
            trails
                .iter()
                .filter(|(_, t)| t.walked_in_frame())
                .map(|(e, t)| (e, t.frame_model())),
        );
    for (effect, model) in walked {
        let Some(model) = model else {
            continue;
        };
        let reached = match walks.iter().find(|(m, _)| *m == model) {
            Some(&(_, r)) => r,
            None => {
                let r = reach.reached(model);
                walks.push((model, r));
                r
            }
        };
        if !reached {
            gone.push(effect);
        }
    }
    if gone.is_empty() {
        return;
    }
    quads.retract(|e| gone.contains(&e));
}

/// The systems that write [`GluePreview`], the stock glue VM's feed; the glue booth reads it
/// after them, the same frame.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct GluePreviewFeed;

/// The system that turns [`GluePreview`]'s look into the units the glue booth stands
/// ([`GlueUnits`]), after the feed and before the booth, in the same pass.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct GlueUnitsPublish;

/// Orders [`GlueUnitsPublish`] between the feed and the booth's stage commit.
pub(crate) fn order_glue_units(app: &mut App) {
    app.configure_sets(
        PostUpdate,
        GlueUnitsPublish
            .after(GluePreviewFeed)
            .before(glue_booth::commit_glue_stage),
    );
}

/// The model frames' booths, drawn in their panels' strata (`0x495410` -> `0x960240`), which the UI
/// render walks after the world frame's (`0x494f30` at `0x495456`, looped at `0x495461`): after its
/// plates, marks, bubbles and world text, and after the minimap's.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ModelFrames;

/// World is layer 0, the UI pass layer 1; each portrait slot gets its own layer from here up.
const PORTRAIT_LAYER_BASE: usize = 2;
/// The paper-doll booth's layer, the first past the portrait slots.
const PAPERDOLL_LAYER: usize = PORTRAIT_LAYER_BASE + SLOTS.len();
const TABARD_LAYER: usize = PAPERDOLL_LAYER + 1;
const INSPECT_LAYER: usize = TABARD_LAYER + 1;
const PETDOLL_LAYER: usize = INSPECT_LAYER + 1;
const STABLE_LAYER: usize = PETDOLL_LAYER + 1;
const COMPANION_LAYER: usize = STABLE_LAYER + 1;
/// The glue booth's layer. Every booth layer is computed in this one ladder: two cameras on one
/// layer collide silently, in rendering and in the emitter-to-camera match (`particles::sim` takes
/// the first camera whose layers intersect).
pub(crate) const GLUE_LAYER: usize = COMPANION_LAYER + 1;
/// The dressing room's layer.
pub(crate) const DRESSUP_LAYER: usize = GLUE_LAYER + 1;
/// The warm pass's twin booth layer; only the warm menagerie rides it, only while the pass runs
/// ([`spawn_warm_booth`]).
pub(crate) const WARM_BOOTH_LAYER: usize = DRESSUP_LAYER + 1;
/// The warm pass's orthographic twin camera layer: bevy_pbr keys pipelines on the projection
/// class, and an orthographic model tile is a third class.
pub(crate) const WARM_ORTHO_LAYER: usize = WARM_BOOTH_LAYER + 1;
/// The minimap interior composite's layer: not a booth, but an offscreen camera on the ladder.
pub(crate) const MINIMAP_COMPOSITE_LAYER: usize = WARM_ORTHO_LAYER + 1;
/// The warm pass's twin model frame layer ([`spawn_warm_frame`]).
pub(crate) const WARM_FRAME_LAYER: usize = MINIMAP_COMPOSITE_LAYER + 1;
/// The first UI model tile layer (`crate::ui_host::models`): each `<Model>` widget's M2 draws in
/// place through a model frame camera of its own, and so on a layer of its own. The block tops the
/// ladder so it can widen.
pub(crate) const UI_MODEL_FRAME_LAYER_BASE: usize = WARM_FRAME_LAYER + 1;
/// How many `<Model>` widgets draw at once; one past it draws nothing.
/// Deviation: 12340 has no cap; the pool is fixed because the cameras spawn up front.
pub(crate) const UI_MODEL_FRAMES: usize = 32;

// A booth camera's layer is its identity, for rendering and for the emitter-to-camera match.
const _: () = assert!(
    PAPERDOLL_LAYER != INSPECT_LAYER
        && TABARD_LAYER > PAPERDOLL_LAYER
        && INSPECT_LAYER > TABARD_LAYER
        && INSPECT_LAYER != PETDOLL_LAYER
        && PETDOLL_LAYER != STABLE_LAYER
        && STABLE_LAYER != GLUE_LAYER
        && COMPANION_LAYER > STABLE_LAYER
        && GLUE_LAYER > COMPANION_LAYER
        && PAPERDOLL_LAYER != STABLE_LAYER
        && INSPECT_LAYER != STABLE_LAYER
        && PETDOLL_LAYER != GLUE_LAYER
        && PAPERDOLL_LAYER != PETDOLL_LAYER
        && PAPERDOLL_LAYER != GLUE_LAYER
        && INSPECT_LAYER != GLUE_LAYER
        && DRESSUP_LAYER > GLUE_LAYER
        && WARM_BOOTH_LAYER > DRESSUP_LAYER
        && WARM_ORTHO_LAYER > WARM_BOOTH_LAYER
        && MINIMAP_COMPOSITE_LAYER > WARM_ORTHO_LAYER
        && WARM_FRAME_LAYER > MINIMAP_COMPOSITE_LAYER
        && UI_MODEL_FRAME_LAYER_BASE > WARM_FRAME_LAYER,
    "booth render layers must be distinct — see GLUE_LAYER"
);
const _: () = assert!(
    PAPERDOLL_LAYER > PORTRAIT_LAYER_BASE + SLOTS.len() - 1,
    "booth layers must not overlap the per-slot portrait layers"
);
/// The round portraits' bake size, square (the reference bakes 64²); `ui_quad.wgsl`'s `circular`
/// cuts the circle at draw time.
const PORTRAIT_SIZE: u32 = 256;
/// What a frame's copy of a unit is re-taken on: the world's dressing code stamps these on the
/// world unit's parts, riders, cards and effect hosts, and [`LookKey`] and [`SnapKey`] read them to
/// see the unit's dressed look change. Nothing is built from them: the copy is dressed by the
/// world's own code ([`crate::units::entities::frame_scene`]). A frame's unit carries none.
///
/// On every unit-model part child: the part's static bind-pose mesh and its steady exterior
/// material.
#[derive(Component)]
pub(crate) struct PortraitPart {
    pub(crate) static_mesh: Handle<Mesh>,
    pub(crate) material: Handle<WowModelMaterial>,
}

/// On every bone-rider mesh child (helm, shoulder, held item), with its attachment id.
#[derive(Component)]
pub(crate) struct PortraitRider {
    pub(crate) static_mesh: Handle<Mesh>,
    pub(crate) material: Handle<WowModelMaterial>,
    /// The M2 attachment id the rider hangs from, for [`attach_reset`] and [`sheath_lane`];
    /// `None` for the host model's own geometry, which sits in no attachment node.
    pub(crate) attach: Option<u16>,
}

/// On an anchor child for each camera-facing batch a unit wears (the eye-glow, an item's gem or
/// halo, an item glow): the world card is root-spawned, outside the unit's tree.
#[derive(Component)]
pub(crate) struct PortraitBillboard {
    pub(crate) mesh: Handle<Mesh>,
    pub(crate) material: Handle<WowModelMaterial>,
    pub(crate) seat: PortraitSeat,
    /// The M2 attachment id, for [`attach_reset`]; `None` for the host model's own batch (the
    /// eye-glow), which the reset's attachment walk never reaches.
    pub(crate) attach: Option<u16>,
}

/// Whose model a camera-facing batch belongs to, which decides whether a mounted unit's key keeps
/// it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum PortraitSeat {
    /// A batch of the rigged host model (the eye-glow): a mount's own card prunes with the mount.
    Body,
    /// A batch of a rider (an item, an item glow): kept whatever the mount state.
    Rider,
}

/// On an effect-bearing model riding a unit (an item's emitters, a weapon's `ItemVisuals` glow):
/// where its emitters hang and how many there are, since they are not unit descendants.
#[derive(Component)]
pub(crate) struct PortraitEffects {
    /// The body bone the effect model's host hangs on.
    pub(crate) bone: u16,
    /// The M2 attachment id, for [`attach_reset`]; always `Some`, as every publisher is an item.
    pub(crate) attach: Option<u16>,
    /// The host's offset in the bone's joint frame: the attach point, plus the glow slot's offset.
    pub(crate) offset: Vec3,
    /// The effect model's emitter count.
    pub(crate) emitters: usize,
}

/// What a portrait slot shows: the booth's bake, or a 2D stand-in file, for a unit with no object
/// and while a unit's model streams in (the reference shows blank then).
#[derive(Clone, PartialEq)]
pub(crate) enum PortraitSource {
    /// The slot's off-screen render target (the model bake).
    Live(Handle<Image>),
    /// The slot's model frame draws its scene in place
    /// ([`crate::ui_host::pass::ModelSlot::Booth`]).
    Frame,
    /// A flat portrait BLP (`Interface\CharacterFrame\TemporaryPortrait-…`), resolved by the UI
    /// extract through the standard sprite path.
    File(String),
}

/// The GUID-keyed bake cache: `SetPortraitTexture` on a player the client does not hold binds the
/// cached bake on a hit and loads the stand-in only on a miss, so a party member who walks out of
/// range keeps their face. A booth losing its member hands its target in here ([`sync_portraits`]).
///
/// Deviation: only the four party slots hand over, capped at [`Self::CAP`], instead of every
/// portrait until the game is torn down, because a general cache would pay a texture per unit ever
/// seen.
#[derive(Resource, Default)]
pub(crate) struct PortraitBakes {
    faces: HashMap<u64, Handle<Image>>,
    order: Vec<u64>,
}

impl PortraitBakes {
    /// A full party, plus slack for a churning roster.
    const CAP: usize = 8;

    /// The bake standing for `guid`: the probe the reference makes before the stand-in.
    fn get(&self, guid: u64) -> Option<Handle<Image>> {
        self.faces.get(&guid).cloned()
    }

    /// Take a booth's target as `guid`'s face. A re-bake replaces in place, as the reference
    /// re-stores the handle at `+0x24`; only a new guid can evict.
    fn store(&mut self, guid: u64, face: Handle<Image>) {
        if self.faces.insert(guid, face).is_none() {
            self.order.push(guid);
            if self.order.len() > Self::CAP {
                let oldest = self.order.remove(0);
                self.faces.remove(&oldest);
            }
        }
    }
}

/// Unit token to what its portrait region shows: the booth writes it, and the UI extract
/// ([`crate::ui_host::script`]) reads it for a `SetPortraitTexture`-bound region.
#[derive(Resource, Default)]
pub(crate) struct PortraitImages(pub(crate) HashMap<String, PortraitSource>);

/// The paper-doll pane's yaw in radians, `Model:SetRotation`'s convention (rotate-left decrements;
/// `0.61` is `Model_OnLoad`'s default, `UIParent.lua:1422`). The booth re-poses only on a change.
#[derive(Resource)]
pub(crate) struct PaperDollBooth {
    pub(crate) yaw: f32,
}

impl Default for PaperDollBooth {
    fn default() -> Self {
        Self { yaw: 0.61 }
    }
}

/// The tabard designer pane's yaw, its own: `Model:SetFacing` writes the one frame it is called on
/// (`0x9606e0`), so turning this pane leaves the character pane still.
#[derive(Resource)]
pub(crate) struct TabardBooth {
    pub(crate) yaw: f32,
}

impl Default for TabardBooth {
    fn default() -> Self {
        // `Model_OnLoad`'s default facing (`UIParent.lua:1422`).
        Self { yaw: 0.61 }
    }
}

/// The pet paper doll's yaw and unit ([`crate::windows::pet_doll`]'s resolve); `None` empties the
/// booth.
#[derive(Resource)]
pub(crate) struct PetDollBooth {
    pub(crate) yaw: f32,
    pub(crate) unit: Option<Entity>,
}

impl Default for PetDollBooth {
    fn default() -> Self {
        Self {
            yaw: 0.61,
            unit: None,
        }
    }
}

/// The stable pane's input: the display of the creature record `SetPetStablePaperdoll` set on it
/// (`0x597840` at `0x5a1679`), the live pet's record included; `None` empties the booth. No size
/// ramp: the stable pane writes no scale, and the model setup applies only the texture variation.
#[derive(Resource)]
pub(crate) struct StableBooth {
    pub(crate) yaw: f32,
    pub(crate) display_id: Option<u32>,
    /// The pane's set calls so far ([`PaneUnit::build`]).
    pub(crate) call: u32,
    /// How the pane's kind dresses its creature
    /// ([`crate::units::entities::frame_scene::CreatureDress::of_pane`]).
    pub(crate) dress: crate::units::entities::frame_scene::CreatureDress,
}

impl Default for StableBooth {
    fn default() -> Self {
        Self {
            // `Model_OnLoad`'s default facing (`UIParent.lua:1422`).
            yaw: 0.61,
            display_id: None,
            call: 0,
            dress: crate::units::entities::frame_scene::CreatureDress::Skins,
        }
    }
}

/// The companion page's pane input: `SetCreature`'s creature (`0x597960`) by its cached display,
/// `None` empty. Like the stable's cached branch, no size ramp and no live unit.
#[derive(Resource)]
pub(crate) struct CompanionBooth {
    pub(crate) yaw: f32,
    pub(crate) display_id: Option<u32>,
    /// The pane's set calls so far ([`PaneUnit::build`]).
    pub(crate) call: u32,
    /// How the pane's kind dresses its creature
    /// ([`crate::units::entities::frame_scene::CreatureDress::of_pane`]).
    pub(crate) dress: crate::units::entities::frame_scene::CreatureDress,
}

impl Default for CompanionBooth {
    fn default() -> Self {
        Self {
            // `Model_OnLoad`'s default facing (`UIParent.lua:1422`).
            yaw: 0.61,
            display_id: None,
            call: 0,
            dress: crate::units::entities::frame_scene::CreatureDress::Skins,
        }
    }
}

/// What a booth has baked; any change to the unit's dressed look re-bakes.
#[derive(PartialEq)]
struct LookKey {
    draws: Vec<(AssetId<Mesh>, AssetId<WowModelMaterial>)>,
    /// Per mirrored effect: bone, offset bits, emitter count. An item glow lands after its meshes.
    effects: Vec<(u16, [u32; 3], usize)>,
}

impl LookKey {
    /// The key for one mirrored dressed look, in the order [`DressedLook::collect`] returns it.
    fn build(
        parts: &[&PortraitPart],
        riders: &[&PortraitRider],
        billboards: &[&PortraitBillboard],
        effects: &[&PortraitEffects],
    ) -> Self {
        LookKey {
            draws: parts
                .iter()
                .map(|p| (p.static_mesh.id(), p.material.id()))
                .chain(riders.iter().map(|r| (r.static_mesh.id(), r.material.id())))
                .chain(billboards.iter().map(|b| (b.mesh.id(), b.material.id())))
                .collect(),
            effects: effects
                .iter()
                .map(|e| (e.bone, e.offset.to_array().map(f32::to_bits), e.emitters))
                .collect(),
        }
    }
}

/// One booth: its render layer, model root, render target and the look it has baked.
struct Booth {
    layer: RenderLayers,
    root: Entity,
    /// Where the camera draws.
    target: BoothTarget,
    baked: Option<LookKey>,
    /// Whose face the bake is, for the handover into [`PortraitBakes`] (party slots only).
    baked_guid: Option<u64>,
    /// Body panes only: the last snapshot, in place of `baked` ([`SnapKey`]).
    snap: Option<SnapKey>,
    /// The pane was drawn last frame: the edge detector for the show override.
    shown: bool,
    show_rev: u32,
    /// Frames the camera stays active after a content edge; at 0 with nothing pending it sleeps
    /// and the target keeps the last render.
    wake: u32,
    /// A live widget (a body pane): it renders every frame its pane is drawn ([`BoothPanes`]).
    live: bool,
    /// Textures the bake referenced that were not yet resident; the camera waits for each.
    pending: Vec<Handle<Image>>,
    /// When the `pending` hold began (wall secs), released at [`PENDING_LANDING_SECS`].
    pending_since: Option<f64>,
    /// The bake has not yet drawn with every pipeline compiled: a batch whose variant is still
    /// building is skipped silently, and a still that slept then would keep the hole.
    pipes_settling: bool,
    /// When the `pipes_settling` hold began (wall secs), bounded at [`PIPELINE_SETTLING_SECS`].
    pipes_since: Option<f64>,
    /// The pane aspect the camera is framed for: 1.0 until first drawn, then sticky.
    aspect: f32,
    /// A rig stands in this booth, for the park gate.
    rigged: bool,
    turn: Turn,
    /// The scene is parked: its camera sleeps and [`benilla_world::rig_anim::AnimParked`] holds
    /// the pose; its emitters freeze, as the reference ticks only an emitter its frame draws.
    parked: bool,
    /// The frame's copy of its unit, a child of [`Self::root`] ([`FrameCopies`]).
    copy: Option<Entity>,
    /// [`Self::copy`] has been seen built: its rigs exist for the park gate.
    copy_built: bool,
    /// The last built copy, which stands until [`Self::copy`] is built ([`FrameCopies::replace`]).
    last_copy: Option<Entity>,
    /// The camera [`Self::copy`] is framed by, taken up as it replaces the last one.
    next_aim: Option<(Transform, Projection)>,
    /// The pane's own unit, when it builds one rather than copying a world unit
    /// ([`stand_pane_unit`]).
    own: Option<PaneUnitKey>,
    /// The scene's clock stands ([`hold_frame_scenes`]): a round portrait's always, a model
    /// frame's while its pane is hidden.
    held: bool,
}

/// Where a booth's camera draws.
#[derive(Clone, PartialEq)]
enum BoothTarget {
    /// A bake into an image the UI samples: a unit portrait (`SetPortraitTexture`).
    Image(Handle<Image>),
    /// A model frame's scene, drawn in place in its pane ([`crate::ui_host::model_frame`]).
    Frame,
    /// The glue screens' FFX scene, the UI pass's ground ([`crate::ui_host::world_backdrop`]).
    Ground,
}

impl Booth {
    /// A fresh booth on `layer` around `root`, drawing into `target`.
    fn new(layer: RenderLayers, root: Entity, target: BoothTarget) -> Self {
        Booth {
            layer,
            root,
            target,
            baked: None,
            baked_guid: None,
            snap: None,
            shown: false,
            show_rev: 0,
            wake: 0,
            live: false,
            pending: Vec::new(),
            pending_since: None,
            pipes_settling: false,
            pipes_since: None,
            aspect: 1.0,
            rigged: false,
            parked: false,
            turn: Turn::default(),
            copy: None,
            copy_built: false,
            last_copy: None,
            next_aim: None,
            own: None,
            held: false,
        }
    }

    /// What the booth's slot shows: its bake, or its scene drawn in place.
    fn live(&self) -> PortraitSource {
        match &self.target {
            BoothTarget::Image(image) => PortraitSource::Live(image.clone()),
            BoothTarget::Frame | BoothTarget::Ground => PortraitSource::Frame,
        }
    }

    /// A model frame, drawn in place while its pane draws.
    fn in_place(&self) -> bool {
        self.target == BoothTarget::Frame
    }
}

/// What a booth needs to stand a frame's copy of a world unit in its scene.
#[derive(SystemParam)]
struct FrameCopies<'w, 's> {
    sources: crate::units::entities::frame_scene::FrameSources<'w, 's>,
    built: Query<
        'w,
        's,
        (),
        (
            With<crate::units::entities::frame_scene::FrameBody>,
            With<crate::units::entities::VisualAttached>,
        ),
    >,
    cards: CopyCards<'w, 's>,
}

/// The billboard cards of a frame's models: roots of their own, each following a model or what
/// hangs on it, so neither a despawn nor a hide of the model reaches them through the hierarchy.
#[derive(SystemParam)]
struct CopyCards<'w, 's> {
    cards: Query<
        'w,
        's,
        (Entity, &'static benilla_world::billboard::BillboardCard),
        With<benilla_world::scene_list::FrameSceneMember>,
    >,
    parents: Query<'w, 's, &'static ChildOf>,
}

impl CopyCards<'_, '_> {
    /// The cards that follow `model` or anything under it.
    fn of(&self, model: Entity) -> impl Iterator<Item = Entity> + '_ {
        self.cards.iter().filter_map(move |(card, info)| {
            info.follows()
                .is_some_and(|o| o == model || self.parents.iter_ancestors(o).any(|a| a == model))
                .then_some(card)
        })
    }

    /// Takes `model` off the stage with its billboard cards, batches of the one model in 12340:
    /// their own placement pass would drop them only next frame, so this frame would draw them
    /// alone.
    fn retire(&self, commands: &mut Commands, model: Entity) {
        for card in self.of(model) {
            commands.entity(card).try_despawn();
        }
        commands.entity(model).try_despawn();
    }
}

impl FrameCopies<'_, '_> {
    /// Takes `copy` off the stage with its billboard cards ([`CopyCards::retire`]).
    fn retire(&self, commands: &mut Commands, copy: Entity) {
        self.cards.retire(commands, copy);
    }

    /// Takes the booth's copies off its stage.
    fn clear(&self, commands: &mut Commands, booth: &mut Booth) {
        for copy in [booth.copy.take(), booth.last_copy.take()]
            .into_iter()
            .flatten()
        {
            self.retire(commands, copy);
        }
        booth.copy_built = false;
        booth.next_aim = None;
    }

    /// Stands a fresh copy of `unit` in `booth`, framed by `aim` ([`Self::stand`]). The frame's
    /// set-unit call leaves the frame as it was for a unit that is not ready (`0x617a60` at
    /// `0x5975ee`) and waits out the copy's own load (`0x597616`-`0x597620`). `false` for a unit
    /// that is no world unit.
    fn replace(
        &self,
        commands: &mut Commands,
        booth: &mut Booth,
        unit: Entity,
        clock: crate::units::entities::frame_scene::FrameClock,
        aim: (Transform, Projection),
    ) -> bool {
        if !self.sources.is_unit(unit) {
            return false;
        }
        self.stand(commands, booth, Some(aim), |commands, layer, root| {
            self.sources
                .spawn_copy(commands, unit, layer, clock, root)
                .expect("a world unit is copied")
        });
        true
    }

    /// Stands a new frame unit, made by `spawn` on the booth's layer under its root, in place of
    /// the booth's last. The frame sets the new model and releases its old one in one call
    /// (`0x9600e0`: the old `[frame+0x2a0]` freed at `0x9600fb`); whatever else stood on an empty
    /// stage goes at once too.
    ///
    /// `in_hand` is the camera of a unit the frame sets with its load in hand, as its set-unit call
    /// does (`0x5975e0`: it waits out the model's load at `0x597616`-`0x597620`), so no frame is
    /// drawn empty between two models. Such a unit is built by the next frame's dressing pass, so
    /// the last built one stands, under the camera it was framed by, until [`Self::settle`] sees the
    /// new one built and aims by `in_hand`; one replaced before it was built goes at once. `None`
    /// is a unit set unloaded, as `SetCreature` sets its creature (`0x597700`: the new model to
    /// `0x9600e0` at `0x597794` with no load wait): the old one goes at once, and the caller aims.
    fn stand(
        &self,
        commands: &mut Commands,
        booth: &mut Booth,
        in_hand: Option<(Transform, Projection)>,
        spawn: impl FnOnce(&mut Commands, RenderLayers, Entity) -> Entity,
    ) -> Entity {
        if booth.copy.is_none() {
            commands.entity(booth.root).despawn_related::<Children>();
            clear_booth_rig(commands, booth.root);
        }
        let unit = spawn(commands, booth.layer.clone(), booth.root);
        let old = booth.copy.replace(unit);
        if in_hand.is_some() {
            if let Some(old) = old {
                if booth.copy_built {
                    booth.last_copy = Some(old);
                } else {
                    // Never drawn: whatever stood before it still stands.
                    self.retire(commands, old);
                }
            }
        } else {
            for old in [old, booth.last_copy.take()].into_iter().flatten() {
                self.retire(commands, old);
            }
        }
        booth.next_aim = in_hand;
        // The unit's rig stands in the scene: the gate parks it with the camera.
        booth.rigged = true;
        booth.parked = false;
        booth.copy_built = false;
        unit
    }

    /// Swaps the booth's copy in once it is built, the last one going in the same frame, and keeps
    /// the camera awake until then, so a still never sleeps on a stage that has not built.
    fn settle(
        &self,
        commands: &mut Commands,
        booth: &mut Booth,
        cams: &mut BoothCams,
        token: &str,
    ) {
        let Some(copy) = booth.copy else {
            return;
        };
        if !self.built.contains(copy) {
            booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
        } else if !booth.copy_built {
            booth.copy_built = true;
            // Its rigs are up now: a parked scene parks them too ([`gate_booth_cameras`]).
            booth.parked = false;
            if let Some(last) = booth.last_copy.take() {
                self.retire(commands, last);
            }
            if let Some(rig) = booth.next_aim.take() {
                aim(cams, token, &rig);
            }
        }
    }
}

/// The rigs of a frame's copy: the copy's own and each posed item's under it.
#[derive(SystemParam)]
struct CopyRigs<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    rigs: Query<'w, 's, (), With<benilla_world::rig_anim::RigPose>>,
}

impl CopyRigs<'_, '_> {
    /// Every rig in `copy`'s tree, `copy` first.
    fn of(&self, copy: Entity) -> Vec<Entity> {
        let mut out = Vec::new();
        let mut stack = vec![copy];
        while let Some(e) = stack.pop() {
            if self.rigs.contains(e) {
                out.push(e);
            }
            if let Ok(c) = self.children.get(e) {
                stack.extend(c.iter());
            }
        }
        out
    }
}

/// A body pane's turn animation. `PlayerModel:SetRotation` picks a turn-in-place shuffle by
/// direction, queues it with a 100 ms expiry, then writes the facing. The cross-fade and `> 0.5`
/// outgoing refusal live on the [`benilla_world::rig_anim::AnimPlayer`] of the frame's copy, or the
/// booth root's for a stand-in's mirror.
#[derive(Default)]
struct Turn {
    /// The facing the root is posed at (`[+0x39c]`); `None` until the first pose, so a fresh bake
    /// does not step.
    faced: Option<f32>,
    /// This frame's rotation: the id [`booth::turn_shuffle`] picked, taken by the driver.
    spun: Option<u16>,
    /// The shuffle stepping and the wall-clock second it expires; `None` on Stand.
    shuffle: Option<(u16, f64)>,
}

impl Turn {
    /// The bake replaced the [`benilla_world::rig_anim::AnimPlayer`]: drop the live turn state.
    /// [`Self::faced`] survives, since a re-bake is `RefreshUnit`, which never calls `SetRotation`.
    fn rebaked(&mut self) {
        *self = Turn {
            faced: self.faced,
            ..Default::default()
        };
    }
}

/// Frames a content edge keeps a booth camera rendering (spawn, re-face lag, upload).
const BOOTH_SETTLE_FRAMES: u32 = 4;

/// A rig on a booth stage: its `AnimParked` marker belongs to [`gate_booth_cameras`] alone, and
/// the world-view parker skips it, since a stage is outside every world frustum.
#[derive(bevy::prelude::Component)]
pub(crate) struct StageRig;

/// How long a [`Booth::pending`] hold may keep the camera awake (wall secs).
const PENDING_LANDING_SECS: f64 = 10.0;

/// How long a [`Booth::pipes_settling`] hold may keep the camera awake (wall secs).
const PIPELINE_SETTLING_SECS: f64 = 15.0;

/// `WOW_BOOTH_LOG=1`: is the booth instrument armed (read once)?
fn booth_log() -> bool {
    static LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOG.get_or_init(|| std::env::var_os("WOW_BOOTH_LOG").is_some())
}

/// `WOW_BOOTH_LOG=1`: one line per bake decision, with the counts and attach ids it saw.
fn log_bake(
    token: &str,
    verb: &str,
    parts: &[&PortraitPart],
    riders: &[&PortraitRider],
    billboards: &[&PortraitBillboard],
    effects: &[&PortraitEffects],
) {
    if booth_log() {
        // The attach ids the bake is dressed at: no id `attach_reset` cuts may appear.
        let mut at: Vec<u16> = riders
            .iter()
            .filter_map(|r| r.attach)
            .chain(billboards.iter().filter_map(|b| b.attach))
            .chain(effects.iter().filter_map(|f| f.attach))
            .collect();
        at.sort_unstable();
        at.dedup();
        eprintln!(
            "[booth] {token} {verb} parts={} riders={} billboards={} fx={}/{} at={at:?} grip={:?}",
            parts.len(),
            riders.len(),
            billboards.len(),
            effects.len(),
            effects.iter().map(|e| e.emitters).sum::<usize>(),
            hand_grip(riders, billboards, effects),
        );
    }
}

/// The framing anchors for a bake; `None` means the display is still loading, retry next frame.
/// A bake on made-up zero anchors would aim wrong and latch.
fn booth_anchors(
    creatures: Option<&Creatures>,
    display_id: Option<u32>,
) -> Option<PortraitAnchors> {
    let Some(display_id) = display_id else {
        return Some(PortraitAnchors {
            camera: None,
            camera_rejected: false,
            pane_camera: None,
            bbox_center: Vec3::ZERO,
            // No model to take a sphere from: a person's.
            stand_sphere: (Vec3::Y, 1.0),
        });
    };
    creatures?.display_anchors(display_id)
}

/// `WOW_BOOTH_LOG=1`: the resolved framing for a bake and where the camera ended up.
fn log_frame(token: &str, a: &PortraitAnchors, cam: &Transform) {
    if booth_log() {
        eprintln!(
            "[booth] {token} frame eye=({:.3},{:.3},{:.3}) authored_cam={} rejected={} stand_sphere={:?}",
            cam.translation.x,
            cam.translation.y,
            cam.translation.z,
            a.camera.is_some(),
            a.camera_rejected,
            a.stand_sphere,
        );
    }
}

/// `WOW_BOOTH_LOG=1`: each booth's posed skeleton extent, logged when it moves.
fn log_booth_pose(
    booths: Res<Booths>,
    rigs: Query<&benilla_world::rig_anim::RigPose>,
    mut last: Local<HashMap<String, [i32; 6]>>,
) {
    if !booth_log() {
        return;
    }
    for (token, booth) in &booths.0 {
        let Ok(pose) = rigs.get(booth.root) else {
            last.remove(token);
            continue;
        };
        let (mut mn, mut mx) = (Vec3::MAX, Vec3::MIN);
        for m in &pose.model {
            let t = Vec3::from(m.translation);
            mn = mn.min(t);
            mx = mx.max(t);
        }
        let cm = |v: Vec3| [v.x, v.y, v.z].map(|c| (c * 100.0).round() as i32);
        let ([a, b, c], [d, e, f]) = (cm(mn), cm(mx));
        let key = [a, b, c, d, e, f];
        if last.insert(token.clone(), key) == Some(key) {
            continue;
        }
        eprintln!(
            "[booth] {token} posed-bones n={} min=({:.3},{:.3},{:.3}) max=({:.3},{:.3},{:.3})",
            pose.model.len(),
            mn.x,
            mn.y,
            mn.z,
            mx.x,
            mx.y,
            mx.z,
        );
    }
}

/// Arm `booth` after a content edge: the settle window, plus every frame until each of `twins`'s
/// textures is resident.
fn wake_booth<'a>(
    booth: &mut Booth,
    mats: &Assets<WowModelMaterial>,
    twins: impl Iterator<Item = &'a Handle<WowModelMaterial>>,
) {
    booth.wake = BOOTH_SETTLE_FRAMES;
    booth.pending = twins
        .filter_map(|h| mats.get(h))
        .filter_map(|m| m.base.base_color_texture.clone())
        .collect();
    booth.pending_since = None;
    // A fresh bake owes a pipeline settle, judged once the settle window drains.
    booth.pipes_settling = true;
    booth.pipes_since = None;
}

#[derive(Resource, Default)]
struct Booths(HashMap<String, Booth>);

/// Where each booth is sampled on screen this frame: slot token to the region's aspect, from the
/// UI extract. A body pane frames at that aspect and renders only while drawn; one frame stale,
/// so the aspect latches into [`Booth::aspect`].
#[derive(Resource, Default)]
pub(crate) struct BoothPanes(pub(crate) HashMap<String, f32>);

/// Both directions of the booth-UI bridge: the bake a region samples and the pane geometry the
/// extract publishes.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct BoothBridge<'w> {
    pub(crate) images: Res<'w, PortraitImages>,
    pub(crate) panes: ResMut<'w, BoothPanes>,
    /// The model frames' rects, which aim their cameras ([`crate::ui_host::model_frame`]).
    pub(crate) rects: ResMut<'w, crate::ui_host::model_frame::ModelFrameRects>,
    /// The model frames' effective alphas, which scale their models
    /// ([`crate::ui_host::model_frame`]).
    pub(crate) alphas: ResMut<'w, crate::ui_host::model_frame::ModelFrameAlphas>,
    /// The file panes' half: a tile request per pane, drawn in place by its model frame.
    pub(crate) tiles: ResMut<'w, crate::ui_host::models::UiModelTiles>,
}

/// [`sync_portraits`]'s group inputs and overflow (it sits at Bevy's 16-parameter limit). The name
/// cache is the only race and sex for a member we hold no object for.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PartyBooths<'w, 's> {
    roster: Res<'w, crate::windows::party::GroupState>,
    index: Res<'w, benilla_session::net::GuidIndex>,
    names: Res<'w, crate::units::names::NameCache>,
    /// What the UI drew last frame, read by `"targettarget"` and the loot source.
    panes: Res<'w, BoothPanes>,
    /// The open loot, whose source `SetLootPortrait` bakes.
    loot: Option<Res<'w, crate::windows::loot::LootState>>,
    /// The guid-keyed bake cache, and a fresh target plus the camera's [`RenderTarget`] for the
    /// handover.
    bakes: ResMut<'w, PortraitBakes>,
    images: ResMut<'w, Assets<Image>>,
    targets: Query<'w, 's, (&'static BoothCam, &'static mut RenderTarget)>,
    /// The VM, whose focus `"focus"` bakes; absent in a UI-less harness.
    vm: Option<NonSend<'w, benilla_ui::script::UiScript>>,
}

/// Tags a booth camera with its slot token (not the M2 rig, `benilla_assets::PortraitCamera`).
#[derive(Component)]
pub(crate) struct BoothCam(pub(crate) String);

/// Neither a booth's camera nor its card: a world reader's filter, disjoint from the booths' writes.
pub(crate) type NotBooth = (Without<BoothCam>, Without<booth::BoothBillboard>);

/// The display aspect the client's `screencoord` scale uses: `gxResolution`'s width/height with
/// `widescreen` on (its default), `4/3` off. Read by [`framing::pane_model_scale`].
///
/// Deviation: this reads the window's aspect, not `gxResolution` (here only the windowed size)
/// under `widescreen` (not registered), because fullscreen is the monitor's own size with no mode
/// list, where the two agree. Defaults to `4/3`, where the factor is 1.0.
#[derive(Resource)]
pub(crate) struct GxAspect(pub(crate) f32);

impl Default for GxAspect {
    fn default() -> Self {
        Self(4.0 / 3.0)
    }
}

/// Track the primary window's aspect into [`GxAspect`].
fn feed_gx_aspect(
    mut gx: ResMut<GxAspect>,
    window: Query<&Window, With<bevy::window::PrimaryWindow>>,
    pass: Option<Res<crate::ui_host::script::UiPassState>>,
) {
    let Some(raster) = crate::ui_host::script::frame_raster(pass.as_deref(), window.single().ok())
    else {
        return;
    };
    let (px_w, px_h) = (raster.logical.x, raster.logical.y);
    if px_h > 0.0 {
        let a = px_w / px_h;
        if (a - gx.0).abs() > 1e-4 {
            gx.0 = a;
        }
    }
}

/// A body booth's framing inputs: the pane geometry and the display aspect.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct BoothFraming<'w> {
    pub(crate) panes: Res<'w, BoothPanes>,
    pub(crate) gx: Res<'w, GxAspect>,
}

/// Owns the portrait bake pipeline: the [`PortraitImages`] bridge and the per-slot booths.
pub(crate) struct PortraitPlugin;

impl Plugin for PortraitPlugin {
    fn build(&self, app: &mut App) {
        order_glue_units(app);
        app.init_resource::<PortraitImages>()
            .init_resource::<PortraitBakes>()
            .init_resource::<PaperDollBooth>()
            .init_resource::<TabardBooth>()
            .init_resource::<PetDollBooth>()
            .init_resource::<StableBooth>()
            .init_resource::<CompanionBooth>()
            .init_resource::<glue_booth::GluePreview>()
            .init_resource::<glue_booth::GlueUnits>()
            .init_resource::<glue_booth::GlueHost>()
            .init_resource::<dressup::DressUpPreview>()
            .init_resource::<Booths>()
            .init_resource::<BoothPanes>()
            .init_resource::<crate::ui_host::model_frame::ModelFrameRects>()
            .init_resource::<crate::ui_host::model_frame::ModelFrameAlphas>()
            .init_resource::<GxAspect>()
            .init_resource::<BoothLight>()
            .add_systems(Startup, setup_booths)
            // The variant-cache reaper: booth twins die with their world source material.
            .add_systems(
                PostUpdate,
                // A cache drop and the window's aspect, no 12340 counterpart: the portraits' render
                // inputs (`0x495410`), ahead of the booths that read them.
                (light::reap_dead_variants, feed_gx_aspect)
                    .in_set(crate::game_loop::RenderStep::UiRender)
                    .before(bump_model_revision),
            )
            // The chain orders the shared camera, booth and image access.
            .add_systems(
                PostUpdate,
                (
                    // First, so every pane reads one revision. A bump lands next frame, the
                    // reference's own latency (an event queued into the reference's per-frame
                    // drain).
                    bump_model_revision,
                    sync_portraits,
                    // After the character pane's facing is read as its model frame renders.
                    sync_paperdoll.after(crate::windows::char::sync_char_booth),
                    // After the tabard pane's, its own.
                    sync_tabard_pane.after(crate::windows::tabard::sync_tabard_booth),
                    sync_inspect_booth,
                    // After the page's facing and pet are read as its model frame renders.
                    sync_petdoll_booth.after(crate::windows::pet_doll::sync_pet_booth),
                    // After the stable's and the companion page's creature and facing are read
                    // as their model frames render.
                    sync_creature_panes
                        .after(crate::windows::companion::sync_companion_booth)
                        .after(crate::windows::stable::sync_stable_booth),
                    // The stage before the character standing in it: it commits once its art is
                    // in (`glue_booth::PendingSwap`), and the booth reads the stage off the scene.
                    glue_booth::commit_glue_stage,
                    glue_booth::sync_glue_scene,
                    glue_booth::sync_glue_units,
                    // A ghost's kit models, at the points its built model has.
                    glue_booth::hang_glue_ghost_kits,
                    // The glue screens' FFX state, off the same look every screen already writes.
                    glue_booth::sync_glue_ffx,
                    // After the scene's framing: the viewport and clear it decided.
                    glue_booth::pillarbox_glue_scene,
                    // After the shown pane's model and facing are read as its model frame renders.
                    dressup::sync_dressup_booth.after(crate::windows::dressup::sync_dressup_booth),
                    // The frames' light and alpha on the copies the dressing path built, before the
                    // gate reads the wakes they arm.
                    frame_units::frame_lights,
                    // After the syncs, the only writers of the yaw it spends.
                    booth::drive_booth_turn,
                    // Last: it reads the wake/pending state every sync above may have armed.
                    gate_booth_cameras,
                    // The scenes' clocks, on the park the gate decided.
                    hold_frame_scenes,
                )
                    .chain()
                    .after(GluePreviewFeed)
                    // A model frame draws in the UI render (`0x495410` -> `0x960240`).
                    .in_set(ModelFrames)
                    .in_set(crate::game_loop::RenderStep::UiRender),
            )
            // A frame scene's model the syncs above took out of its frame's walk drops the effect
            // draws it made in this frame's scene step.
            .add_systems(
                PostUpdate,
                retract_unreached_frame_effects
                    .after(ModelFrames)
                    .in_set(crate::game_loop::RenderStep::UiRender),
            )
            // A ghost record's glue character takes its kit's tint over the units' own tint pass,
            // which writes identity on each new rig slot; drawn with the model frames (`0x495410`).
            // The UI render's step follows the scene's, so the tint lands after the units'
            // pre-animate (`0x494f30` at `0x495456`).
            .add_systems(
                PostUpdate,
                glue_booth::tint_glue_ghosts
                    .in_set(ModelFrames)
                    .in_set(crate::game_loop::RenderStep::UiRender)
                    .run_if(
                        bevy::ecs::schedule::common_conditions::any_with_component::<
                            glue_booth::GlueGhostTint,
                        >,
                    ),
            )
            // Re-face each booth's eye-glow cards to its own camera, after the UI as the booths.
            .add_systems(
                PostUpdate,
                // The booths' own cards, drawn with the model frames (`0x495410`), facing the
                // cameras the syncs placed.
                booth::face_booth_billboards
                    .in_set(ModelFrames)
                    .in_set(crate::game_loop::RenderStep::UiRender)
                    .after(gate_booth_cameras),
            )
            // Push each booth part's sampled `MatAnim` alpha, after the sampler.
            .add_systems(
                PostUpdate,
                // The booths' material fades, drawn with the model frames (`0x495410`), on the
                // parts the syncs and the cards left.
                booth::push_booth_mat_alpha
                    .in_set(ModelFrames)
                    .in_set(crate::game_loop::RenderStep::UiRender)
                    .after(booth::face_booth_billboards),
            )
            // Scale each booth emitter's particles by its model frame's pane alpha.
            .add_systems(
                PostUpdate,
                booth::push_booth_pane_emitters
                    .in_set(ModelFrames)
                    .in_set(crate::game_loop::RenderStep::UiRender)
                    .after(booth::push_booth_mat_alpha),
            )
            // And its ribbons, drawn with the model frames (`0x495410`).
            .add_systems(
                PostUpdate,
                booth::push_booth_pane_ribbons
                    .in_set(ModelFrames)
                    .in_set(crate::game_loop::RenderStep::UiRender)
                    .after(booth::push_booth_pane_emitters),
            );
    }
}

/// The booths' instruments, none with a 12340 counterpart: each when its variable is set, or
/// `every` one for the slot census. The dev build alone registers them.
pub(crate) fn instruments(app: &mut App, every: bool) {
    let set = |k: &str| every || std::env::var_os(k).is_some_and(|v| !v.is_empty());
    // `WOW_PORTRAIT_TEST`: the test bake, which owns the booths while its variable is set
    // ([`test_mode`]).
    if set("WOW_PORTRAIT_TEST") {
        app.add_systems(
            PostUpdate,
            test_bake::sync_test_portraits
                .after(bump_model_revision)
                .before(sync_portraits)
                .in_set(ModelFrames)
                .in_set(crate::game_loop::RenderStep::UiRender),
        );
    }
    // `WOW_CREATE_TEST`: the create-screen preview.
    if set("WOW_CREATE_TEST") {
        app.add_systems(
            PostUpdate,
            (
                // Sets the preview as the create screen's calls do, ahead of the glue pane's read.
                glue_booth::drive_create_test
                    .in_set(crate::game_loop::RenderStep::UiRender)
                    .before(GluePreviewFeed),
                // The bake on screen, in the append lane after the drawn appenders and ahead of the
                // warm quads.
                glue_booth::show_create_test
                    .after(crate::ui_host::models::compose_tiles)
                    .before(crate::host::pipe_warm::warm_ui_quad_lane)
                    .in_set(crate::ui_host::pass::UiQuadAppend),
            ),
        );
    }
    // `WOW_BOOTH_DUMP=<token>:<path>:<secs>`: writes a booth's target to disk.
    if set("WOW_BOOTH_DUMP") {
        app.add_systems(
            PostUpdate,
            test_bake::dump_booth_target.in_set(crate::game_loop::RenderStep::Read),
        );
    }
    // `WOW_BOOTH_LOG=1`: the model half of the framing instrument.
    if set("WOW_BOOTH_LOG") {
        app.add_systems(
            PostUpdate,
            log_booth_pose
                .before(test_bake::dump_booth_target)
                .in_set(crate::game_loop::RenderStep::Read),
        );
    }
}

/// A fresh transparent render-target image of `size²`: a camera target the UI samples.
fn new_target_image(size: u32) -> Image {
    new_target_image_sized(size, size)
}

/// [`new_target_image`] at any size, for a warm twin's target (`crate::ui_host::models`).
pub(crate) fn new_target_image_sized(width: u32, height: u32) -> Image {
    let mut image = Image::new_fill(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0; 8],
        // Un-encoded: the UI composites in gamma bytes and decodes once at the end
        // (`ui_host::gamma`), so an `…Srgb` target would decode twice. Float: 8-bit un-encoded
        // values band visibly.
        TextureFormat::Rgba16Float,
        RenderAssetUsages::default(),
    );
    image.texture_descriptor.usage =
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | TextureUsages::RENDER_ATTACHMENT;
    image
}

/// The booth view shape, which sets a booth camera's pipeline key space. Every booth camera
/// spawns it, because the warm pass compiles against exactly this shape.
pub(crate) fn booth_view_shape() -> impl Bundle {
    (
        Camera3d::default(),
        bevy::render::view::Hdr,
        Tonemapping::None,
        Msaa::Off,
        // No Bevy light reaches a booth, so skip the per-view cluster rebuild.
        bevy::light::cluster::ClusterConfig::None,
        // A booth draws its own scene, never the world's shadows.
        bevy::light::NoDirectionalLightCascades,
    )
}

/// The warm pass's twin booth: the booth view shape with the custom projection class real bakes
/// install, a pipeline key space of its own. Real booths are never stamped for warming.
pub(crate) fn spawn_warm_booth(
    commands: &mut Commands,
    images: &mut Assets<Image>,
) -> (Entity, RenderLayers) {
    spawn_warm_twin(
        commands,
        images,
        WARM_BOOTH_LAYER,
        (booth_view_shape(), benilla_world::ffx_glow::FfxGlow::BOOTH),
        bevy::camera::CameraOutputMode::Skip,
    )
}

/// The warm pass's twin model frame: the model frame view key with the custom projection class a
/// pane's bake and a perspective `<Model>` tile install ([`crate::ui_host::model_frame`]).
pub(crate) fn spawn_warm_frame(
    commands: &mut Commands,
    images: &mut Assets<Image>,
) -> (Entity, RenderLayers) {
    spawn_warm_twin(
        commands,
        images,
        WARM_FRAME_LAYER,
        crate::ui_host::model_frame::model_frame_shape(),
        bevy::camera::CameraOutputMode::default(),
    )
}

/// A warm twin of view key `shape` on `layer`, drawing into an image of its own.
fn spawn_warm_twin(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    layer: usize,
    shape: impl Bundle,
    output_mode: bevy::camera::CameraOutputMode,
) -> (Entity, RenderLayers) {
    let order = -100 + layer as isize;
    let layer = RenderLayers::layer(layer);
    let image = images.add(new_target_image(PORTRAIT_SIZE));
    let cam = commands
        .spawn((
            shape,
            Camera {
                order,
                clear_color: ClearColorConfig::Custom(Color::srgb(0.055, 0.045, 0.04)),
                output_mode,
                ..default()
            },
            RenderTarget::Image(image.into()),
            Projection::custom(framing::WowPortraitProjection {
                fov: framing::PANE_FIXED_FOV,
                near: 0.02,
                far: 100.0,
                // The warm pass compiles pipelines, which the aspect does not key.
                aspect: 1.0,
            }),
            layer.clone(),
        ))
        .id();
    (cam, layer)
}

/// Startup: one booth per slot, with its image, a model root, and a camera rendering that slot's
/// layer before the world camera.
fn setup_booths(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut portraits: ResMut<PortraitImages>,
    mut booths: ResMut<Booths>,
    mut booth_light: ResMut<BoothLight>,
    mut mirrors: ResMut<benilla_world::rig_palette::RigPaletteMirrors>,
    mut anim_mirrors: ResMut<benilla_world::mat_anim_table::MatAnimMirrors>,
    device: Res<bevy::render::renderer::RenderDevice>,
    queue: Res<bevy::render::renderer::RenderQueue>,
) {
    // The studio-light buffer, written once. Sized to the full blob, which wgpu validates against
    // the shader's struct; the zeroed rest leaves `point_count = 0`.
    let light_buffer = |label: &'static str, blob: benilla_world::lighting::LightBlob| {
        let buffer = blob.create(&device, label);
        blob.write(&queue, &buffer);
        buffer
    };
    booth_light.studio.buffer = Some(light_buffer("wow_portrait_light", studio_light()));
    // The body panes' own light, the reference `<PlayerModel>` widget's.
    booth_light.pane.buffer = Some(light_buffer("wow_model_pane_light", model_pane_light()));
    // The panes' moving textures sample `matanim[slot]` from this buffer; a round portrait is a
    // still, and its zeroed region is the seed.
    if let Some(b) = &booth_light.pane.buffer {
        anim_mirrors.0.insert("pane", b.clone());
    }
    // Booth rigs skin from the palette regions of these buffers: register both
    // as mirrors so the palette upload keeps their regions live.
    for (key, buf) in [
        ("portrait", &booth_light.studio.buffer),
        ("pane", &booth_light.pane.buffer),
    ] {
        if let Some(b) = buf {
            mirrors.0.insert(key, b.clone());
        }
    }

    for (i, token) in SLOTS.iter().enumerate() {
        let image = images.add(new_target_image(PORTRAIT_SIZE));
        portraits
            .0
            .insert((*token).to_string(), PortraitSource::Live(image.clone()));
        let layer = RenderLayers::layer(PORTRAIT_LAYER_BASE + i);
        let root = commands
            .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
            .id();
        commands.spawn((
            booth_view_shape(),
            Camera {
                // Booths render first (negative order), one order per slot.
                order: -100 + i as isize,
                // Deviation: the reference widget draws only its model; a body pane clears to
                // near-black, the chosen look where nothing sits behind the pane.
                clear_color: ClearColorConfig::Custom(Color::srgb(0.055, 0.045, 0.04)),
                // `FfxGlow` decodes straight into the `Rgba16Float` booth image instead of
                // quantizing linear values into the 8-bit `ViewTarget` and blitting.
                output_mode: bevy::camera::CameraOutputMode::Skip,
                ..default()
            },
            RenderTarget::Image(image.clone().into()),
            // The FFXGlow combine owns the one gamma decode, at world parity.
            benilla_world::ffx_glow::FfxGlow::BOOTH,
            Projection::from(PerspectiveProjection {
                fov: PORTRAIT_FOV,
                near: 0.02,
                far: 100.0,
                ..default()
            }),
            layer.clone(),
            BoothCam((*token).to_string()),
        ));
        booths.0.insert(
            (*token).to_string(),
            Booth::new(layer, root, BoothTarget::Image(image)),
        );
    }

    // The body panes: the paper doll, the tabard designer, inspect, the pet paper doll, the stable
    // and the companion page, each a model frame drawn in place in its pane (`0x95fc30`), aimed
    // per bake by `sync_body_booth`.
    for (i, (slot, layer_index)) in [
        (PAPERDOLL_SLOT, PAPERDOLL_LAYER),
        (TABARD_SLOT, TABARD_LAYER),
        (INSPECT_SLOT, INSPECT_LAYER),
        (PETDOLL_SLOT, PETDOLL_LAYER),
        (STABLE_SLOT, STABLE_LAYER),
        (COMPANION_SLOT, COMPANION_LAYER),
    ]
    .into_iter()
    .enumerate()
    {
        portraits.0.insert(slot.to_string(), PortraitSource::Frame);
        let layer = RenderLayers::layer(layer_index);
        let root = commands
            .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
            .id();
        commands.spawn((
            crate::ui_host::model_frame::model_frame_view(-100 + (SLOTS.len() + i) as isize),
            crate::ui_host::pass::ModelSlotView(crate::ui_host::pass::ModelSlot::Booth(slot)),
            // A placeholder until the first bake.
            Projection::from(PerspectiveProjection {
                fov: PORTRAIT_FOV,
                near: 0.02,
                far: 100.0,
                ..default()
            }),
            layer.clone(),
            BoothCam(slot.to_string()),
        ));
        booths.0.insert(
            slot.to_string(),
            Booth::new(layer, root, BoothTarget::Frame),
        );
    }

    // The glue booth: its own slot and layer, framed per-bake, drawn as the UI pass's ground.
    glue_booth::spawn_glue_booth(&mut commands, &mut portraits, &mut booths);
    // The dressing room: tuple-driven like the glue booth, lit like the paper doll.
    dressup::spawn_dressup_booth(&mut commands, &mut portraits, &mut booths);
}

/// `true` while the `WOW_PORTRAIT_TEST` debug bake owns the booths (read once).
fn test_mode(cached: &mut Option<bool>) -> bool {
    *cached.get_or_insert_with(|| {
        crate::run_mode::dev_affordances()
            && std::env::var("WOW_PORTRAIT_TEST").is_ok_and(|s| !s.is_empty())
    })
}

/// benilla's `UNIT_MODEL_CHANGED` for the producers that are not a change of dress; a body pane
/// re-takes its snapshot when it moves ([`SnapKey`]).
///
/// - The manual sheath ceremony: `ToggleSheath` passes `bInstant = 0`, and the clip's `$SHL`/`$SHR`
///   event marks the unit. A snap sheath change (combat auto-draw) reaches the queue only through
///   the enchant-gated path.
/// - An item glow landing: not the reference's, whose widget duplicates a finished model.
#[derive(Component, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct ModelRevision(pub(crate) u32);

/// Bump [`ModelRevision`] for every unit one of its producers fired on this frame.
fn bump_model_revision(
    mut commands: Commands,
    mut swaps: MessageReader<crate::units::creature_anim::SheathSwapMessage>,
    glows: Query<
        &benilla_world::model_fade::ParentModel,
        Added<crate::units::entities::ItemGlowAttached>,
    >,
    revs: Query<&ModelRevision>,
) {
    let mut bumped = <bevy::platform::collections::HashSet<Entity>>::default();
    let units = swaps
        .read()
        .map(|m| m.entity)
        // A glow's root is chained to its wearer, the unit that gained geometry.
        .chain(glows.iter().map(|p| p.0));
    for unit in units {
        if !bumped.insert(unit) {
            continue;
        }
        let next = revs.get(unit).map_or(0, |r| r.0).wrapping_add(1);
        commands.entity(unit).try_insert(ModelRevision(next));
    }
}

/// The attach ids the sheath lane owns: the shield's forearm, the hands, the sheath points and the
/// shield's back slot. A stowed ranged weapon, a melee weapon with `SheatheType` 0 and the worn
/// quiver (`0x1a`) render nothing; [`SnapKey`] ignores the whole lane.
fn sheath_lane(attach: Option<u16>) -> bool {
    matches!(attach, Some(0..=2 | 26..=28 | 30..=33))
}

/// What a body pane re-takes its snapshot on. A `<PlayerModel>` duplicates the unit's model once
/// (which releases the source) and re-takes it on four things:
///
/// 1. The pane becoming visible ([`Self::show`]): the show override re-duplicates on every
///    hidden-to-visible edge; the hide override destroys it.
/// 2. A change of dress ([`Self::dress`], [`Self::stable`]): `UNIT_MODEL_CHANGED`, fired from one
///    site only, marked by equipping, a displayId change, a helm or cloak toggle and an enchant;
///    not by nocked ammo or combat.
/// 3. A model event ([`Self::rev`], [`ModelRevision`]).
/// 4. A resize ([`Self::aspect_bits`]): `DISPLAY_SIZE_CHANGED` → `RefreshUnit()`.
#[derive(PartialEq, Eq)]
struct SnapKey {
    /// A different body is a different `SetUnit`.
    unit: Entity,
    /// The mirrored geometry outside [`sheath_lane`]. The body's armour composite is shared by
    /// pointer in the reference, so a re-blit reaches an open doll.
    stable: Vec<(AssetId<Mesh>, AssetId<WowModelMaterial>)>,
    stable_fx: Vec<(u16, [u32; 3], usize)>,
    /// The weapon slots, resolved above the placement gate: sheath state can decide whether an
    /// item exists at all.
    dress: Option<crate::units::entities::DressKey>,
    rev: u32,
    show: u32,
    aspect_bits: u32,
}

impl SnapKey {
    /// The key for `unit`'s pane this frame.
    fn build(
        unit: Entity,
        parts: &[&PortraitPart],
        riders: &[&PortraitRider],
        billboards: &[&PortraitBillboard],
        effects: &[&PortraitEffects],
        dress: Option<crate::units::entities::DressKey>,
        rev: u32,
        show: u32,
        aspect: f32,
    ) -> Self {
        // Sorted, so sibling order cannot move the key.
        let mut stable: Vec<(AssetId<Mesh>, AssetId<WowModelMaterial>)> = parts
            .iter()
            .map(|p| (p.static_mesh.id(), p.material.id()))
            .chain(
                riders
                    .iter()
                    .filter(|r| !sheath_lane(r.attach))
                    .map(|r| (r.static_mesh.id(), r.material.id())),
            )
            .chain(
                billboards
                    .iter()
                    .filter(|b| !sheath_lane(b.attach))
                    .map(|b| (b.mesh.id(), b.material.id())),
            )
            .collect();
        stable.sort_unstable();
        let mut stable_fx: Vec<(u16, [u32; 3], usize)> = effects
            .iter()
            .filter(|f| !sheath_lane(f.attach))
            .map(|e| (e.bone, e.offset.to_array().map(f32::to_bits), e.emitters))
            .collect();
        stable_fx.sort_unstable();
        SnapKey {
            unit,
            stable,
            stable_fx,
            dress,
            rev,
            show,
            aspect_bits: aspect.to_bits(),
        }
    }
}

/// The reference's attach reset: does it detach a sub-model at this attachment id from a widget's
/// duplicate? The copy's strip ([`crate::units::entities::frame_scene::stripped_from_copy`]); the
/// host model's own batches hang at no attachment and stay.
fn attach_reset(attach: Option<u16>) -> bool {
    attach.is_some_and(crate::units::entities::frame_scene::stripped_from_copy)
}

/// The reference's hand grip for a widget's duplicate, `[right, left]`, from attachment occupancy
/// after the reset (attachment 2 closes hand 1, attachment 1 closes hand 0).
fn hand_grip(
    riders: &[&PortraitRider],
    billboards: &[&PortraitBillboard],
    effects: &[&PortraitEffects],
) -> [bool; 2] {
    // A wand can be a camera-facing batch and emitters alone, so probe every lane.
    let occupied = |id: u16| {
        riders.iter().any(|r| r.attach == Some(id))
            || billboards.iter().any(|b| b.attach == Some(id))
            || effects.iter().any(|f| f.attach == Some(id))
    };
    [
        occupied(crate::units::entities::attach_id::HAND_RIGHT),
        occupied(crate::units::entities::attach_id::HAND_LEFT),
    ]
}

/// The queries that read a unit's dressed look, sharing one descendants walk.
#[derive(SystemParam)]
struct DressedLook<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    parts: Query<'w, 's, &'static PortraitPart>,
    riders: Query<'w, 's, &'static PortraitRider>,
    billboards: Query<'w, 's, &'static PortraitBillboard>,
    effects: Query<'w, 's, &'static PortraitEffects>,
    mounts: Query<'w, 's, (), With<crate::units::entities::mount::MountBody>>,
    /// The re-snapshot inputs not on the mirrored tree ([`SnapKey`]).
    dress: Query<'w, 's, &'static crate::units::entities::DressKey>,
    revs: Query<'w, 's, &'static ModelRevision>,
    /// The frame copies the booths stand in place of the mirror.
    copies: FrameCopies<'w, 's>,
}

impl DressedLook<'_, '_> {
    /// Walk `unit`'s descendants once; empty while the model loads. A mount's parts and `Body`
    /// cards are pruned (`Model:SetUnit` binds the player), but riders, item cards and effects
    /// are kept: mounted, the rider's joints re-root inside the mount subtree.
    fn collect(
        &self,
        unit: Entity,
    ) -> (
        Vec<&PortraitPart>,
        Vec<&PortraitRider>,
        Vec<&PortraitBillboard>,
        Vec<&PortraitEffects>,
    ) {
        let mut parts = Vec::new();
        let mut riders = Vec::new();
        let mut billboards = Vec::new();
        let mut effects = Vec::new();
        let mut stack: Vec<(Entity, bool)> = vec![(unit, false)];
        while let Some((e, mut in_mount)) = stack.pop() {
            in_mount |= self.mounts.contains(e);
            if !in_mount {
                if let Ok(p) = self.parts.get(e) {
                    parts.push(p);
                }
            }
            if let Ok(r) = self.riders.get(e) {
                if !attach_reset(r.attach) {
                    riders.push(r);
                }
            }
            if let Ok(b) = self.billboards.get(e) {
                if (!in_mount || b.seat != PortraitSeat::Body) && !attach_reset(b.attach) {
                    billboards.push(b);
                }
            }
            // Never pruned: every publisher is an item's model.
            if let Ok(fx) = self.effects.get(e) {
                if !attach_reset(fx.attach) {
                    effects.push(fx);
                }
            }
            if let Ok(c) = self.children.get(e) {
                stack.extend(c.iter().map(|child| (child, in_mount)));
            }
        }
        (parts, riders, billboards, effects)
    }

    fn snapshot_inputs(&self, unit: Entity) -> (Option<crate::units::entities::DressKey>, u32) {
        (
            self.dress.get(unit).ok().copied(),
            self.revs.get(unit).map_or(0, |r| r.0),
        )
    }
}

/// Each frame, mirror each slot's unit's dressed look into its booth whenever it changes; a unit
/// whose model has not attached shows a 2D stand-in, where the reference shows blank.
fn sync_portraits(
    mut commands: Commands,
    mut booths: ResMut<Booths>,
    mut portraits: ResMut<PortraitImages>,
    creatures: Option<Res<Creatures>>,
    selection: Res<Selection>,
    self_q: Query<(Entity, Option<&crate::units::vehicle::Passenger>), With<SelfPlayer>>,
    ent_q: Query<&NetEntity>,
    stores_q: Query<&benilla_session::net::ObjectStore>,
    look: DressedLook,
    wow_mats: ResMut<Assets<WowModelMaterial>>,
    mut env_cache: Local<Option<bool>>,
    mut cams: BoothCams,
    (interact, index, quest_giver): (
        Res<crate::windows::session::InteractTarget>,
        Res<benilla_session::net::GuidIndex>,
        Option<NonSend<crate::windows::quest::QuestGiver>>,
    ),
    mut party: PartyBooths,
) {
    if test_mode(&mut env_cache) {
        return; // the test bake owns the booths
    }
    for token in SLOTS {
        // A unit the object manager does not hold draws the 2D stand-in, not the blank, which is
        // for a model not ready; `unseen` carries that art.
        let mut unseen: Option<String> = None;
        let mut occupant: Option<u64> = None;
        let unit: Option<Entity> = match token {
            "player" => self_q.single().ok().map(|(e, _)| e),
            "target" => {
                if selection.target.is_none() {
                    // A group member or pet selected by guid alone.
                    (occupant, unseen) = selection.guid.map_or((None, None), |g| {
                        unheld_subject(g, &party.names, &party.roster)
                    });
                }
                selection.target
            }
            // Gated on the UI drawing the slot: its frame ships hidden (`SHOW_TARGET_OF_TARGET`
            // defaults to `"0"`), and ungated it would re-bake on every target switch.
            "targettarget" => party
                .panes
                .0
                .contains_key("targettarget")
                .then(|| {
                    selection
                        .target
                        .and_then(|e| stores_q.get(e).ok())
                        .and_then(|s| s.0.unit_target())
                        .filter(|g| *g != 0)
                        .and_then(|g| party.index.0.get(&g).copied())
                })
                .flatten(),
            "pet" => {
                // The token's unit: our charm, else our summon (`0x60acc3`-`0x60acd3`).
                let guid = self_q
                    .iter()
                    .next()
                    .and_then(|(e, _)| stores_q.get(e).ok())
                    .and_then(|s| s.0.unit_pet_guid())
                    .unwrap_or(0);
                let entity = (guid != 0)
                    .then(|| party.index.0.get(&guid))
                    .flatten()
                    .copied();
                if entity.is_none() && guid != 0 {
                    unseen = Some(creature_temporary_portrait());
                }
                entity
            }
            // The interaction NPC, and the quest window's giver (`0x6081b0`), which
            // `QuestFrame_SetPortrait` binds. Only a unit bakes: the binding clears the texture
            // for a held GameObject or item, and draws an unheld player's stand-in (`0x6113e0`).
            "npc" | "questnpc" => {
                let guid = if token == "npc" {
                    interact.0
                } else {
                    quest_giver
                        .as_deref()
                        .and_then(crate::windows::quest::QuestGiver::quest_npc)
                };
                match guid
                    .filter(|g| *g != 0)
                    .map(|g| (g, index.0.get(&g).copied()))
                {
                    Some((_, Some(e))) => Some(e).filter(|e| {
                        ent_q.get(*e).is_ok_and(|n| {
                            matches!(
                                n.kind,
                                benilla_protocol::EntityKind::Player
                                    | benilla_protocol::EntityKind::Unit
                            )
                        })
                    }),
                    Some((g, None)) => {
                        (occupant, unseen) = unheld_subject(g, &party.names, &party.roster);
                        None
                    }
                    None => None,
                }
            }
            // The seated player's transport (`0x60ac87`) and the focus `[0xbd07d0]`, each gated on
            // the UI drawing it: the stock vehicle art and the focus frame ship hidden.
            "vehicle" | "focus" => {
                let (entity, key, stand_in) = drawn_unit_subject(
                    party.panes.0.contains_key(token),
                    if token == "vehicle" {
                        crate::windows::unit::tokens::seated_vehicle(
                            self_q.iter().next().and_then(|(_, p)| p.copied()),
                        )
                    } else {
                        party
                            .vm
                            .as_deref()
                            .map(benilla_ui::script::UiScript::focus_guid)
                    },
                    |g| party.index.0.get(&g).copied(),
                    &party.names,
                    &party.roster,
                );
                (occupant, unseen) = (key, stand_in);
                entity
            }
            // Gated on the UI drawing it, as `"targettarget"`: no stock file binds it.
            benilla_ui::script::LOOT_PORTRAIT_UNIT => party
                .panes
                .0
                .contains_key(token)
                .then(|| {
                    party
                        .loot
                        .as_ref()
                        .and_then(|l| l.source())
                        .and_then(|g| party.index.0.get(&g).copied())
                })
                .flatten(),
            // A party member's pet, gated on the UI drawing it as `"targettarget"` is: a slot's
            // frame ships hidden, and an undrawn one would bake for nothing.
            tok if tok.starts_with("partypet") => {
                let (entity, stand_in) = party_pet_subject(
                    &party.roster,
                    tok,
                    party.panes.0.contains_key(tok),
                    |g| party.index.0.get(&g).copied(),
                    |g| party.index.0.get(&g).and_then(|e| stores_q.get(*e).ok()),
                );
                unseen = stand_in.or(unseen);
                entity
            }
            // Out of range, the stand-in's race and sex come from the name cache.
            tok => {
                let member = tok
                    .strip_prefix("party")
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|n| party.roster.party_slots().nth(n - 1));
                // The key the handover files under and the cache probe uses.
                occupant = member.map(|m| m.guid);
                let entity = member.and_then(|m| party.index.0.get(&m.guid)).copied();
                if entity.is_none() {
                    unseen =
                        member.and_then(|m| unheld_subject(m.guid, &party.names, &party.roster).1);
                }
                entity
            }
        };
        let Some(booth) = booths.0.get_mut(token) else {
            continue;
        };
        let Some(unit) = unit else {
            // The bake handover: the target holds the standing face, so it moves into the guid
            // cache and the booth gets a fresh one; the UI keeps the same handle, the reference's
            // "bind the cached bake". Only a settled bake: a half-drawn one would freeze.
            if let Some(guid) = booth.baked_guid.filter(|_| {
                booth.baked.is_some()
                    && booth.wake == 0
                    && booth.pending.is_empty()
                    && !booth.pipes_settling
            }) {
                let fresh = party.images.add(new_target_image(PORTRAIT_SIZE));
                for (cam, mut target) in &mut party.targets {
                    if cam.0 == *token {
                        *target = RenderTarget::Image(fresh.clone().into());
                        // The camera takes the fresh target's size for this frame's bake.
                        let info =
                            benilla_world::camera_step::target_info(&target, None, &party.images);
                        fit_cam(&mut cams, token, info);
                    }
                }
                if let BoothTarget::Image(face) =
                    std::mem::replace(&mut booth.target, BoothTarget::Image(fresh))
                {
                    party.bakes.store(guid, face);
                }
            }
            booth.baked_guid = None;
            // No unit: empty the booth.
            if booth.baked.is_some() {
                look.copies.clear(&mut commands, booth);
                commands.entity(booth.root).despawn_related::<Children>();
                booth.baked = None;
                // Render the emptied stage, so the target holds the backdrop.
                booth.wake = BOOTH_SETTLE_FRAMES;
                booth.pending.clear();
                // The root's rig state needs its own strip.
                clear_booth_rig(&mut commands, booth.root);
                booth.rigged = false;
                booth.parked = false;
            }
            // No object: the cached bake on a hit, the 2D stand-in on a miss.
            let src = match unseen {
                Some(file) => occupant
                    .and_then(|g| party.bakes.get(g))
                    .map_or(PortraitSource::File(file), PortraitSource::Live),
                None => booth.live(),
            };
            if portraits.0.get(token) != Some(&src) {
                portraits.0.insert(token.to_string(), src);
            }
            continue;
        };
        let (parts, riders, billboards, effects) = look.collect(unit);
        if parts.is_empty() {
            // Not attached yet: a 2D stand-in. The reference blanks the widget and re-bakes once
            // the model is ready.
            let file = temporary_portrait(ent_q.get(unit).ok(), stores_q.get(unit).ok());
            let src = PortraitSource::File(file);
            if portraits.0.get(token) != Some(&src) {
                portraits.0.insert(token.to_string(), src);
            }
            continue;
        }
        let key = LookKey::build(&parts, &riders, &billboards, &effects);
        // A changed occupant re-bakes even at an identical look, or the handover files one
        // member's face under another's guid.
        if booth.baked.as_ref() != Some(&key) || booth.baked_guid != occupant {
            let display_id = ent_q.get(unit).ok().and_then(|n| n.display_id);
            // Resolve the anchors before any teardown; a still-loading display waits.
            let Some(anchors) = booth_anchors(creatures.as_deref(), display_id) else {
                booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
                log_bake(
                    token,
                    "wait-anchors",
                    &parts,
                    &riders,
                    &billboards,
                    &effects,
                );
                continue;
            };
            // The bake's copy of the unit (`0x6196d8`), a still (`0x61982c`).
            if !look.copies.replace(
                &mut commands,
                booth,
                unit,
                crate::units::entities::frame_scene::FrameClock::Still,
                frame(&anchors),
            ) {
                continue;
            }
            // No emitters: the round portrait is a one-shot bake, and a fresh particle pool
            // contributes nothing to one frame.
            log_frame(token, &anchors, &frame(&anchors).0);
            log_bake(token, "copy", &parts, &riders, &billboards, &effects);
            wake_booth(
                booth,
                &wow_mats,
                parts
                    .iter()
                    .map(|p| &p.material)
                    .chain(riders.iter().map(|r| &r.material))
                    .chain(billboards.iter().map(|b| &b.material)),
            );
            booth.baked = Some(key);
            booth.baked_guid = occupant;
        }
        look.copies.settle(&mut commands, booth, &mut cams, token);
        let live = booth.live();
        if portraits.0.get(token) != Some(&live) {
            portraits.0.insert(token.to_string(), live);
        }
    }
}

/// Each frame, bake the self player's dressed look into the paper-doll booth, full-body and spun
/// to [`PaperDollBooth::yaw`]. A [`SnapKey`] change re-bakes; a yaw change only re-rotates.
fn sync_paperdoll(
    mut commands: Commands,
    mut booths: ResMut<Booths>,
    mut portraits: ResMut<PortraitImages>,
    creatures: Option<Res<Creatures>>,
    self_q: Query<Entity, With<SelfPlayer>>,
    ent_q: Query<&NetEntity>,
    look: DressedLook,
    paperdoll: Res<PaperDollBooth>,
    materials: Res<Assets<WowModelMaterial>>,
    mut env_cache: Local<Option<bool>>,
    mut last_pose: Local<Option<(f32, f32)>>,
    mut cams: BoothCams,
    framing_in: BoothFraming,
) {
    if test_mode(&mut env_cache) {
        return; // the test bake owns the booths
    }
    sync_body_booth(
        PAPERDOLL_SLOT,
        self_q.single().ok(),
        paperdoll.yaw,
        &mut last_pose,
        framing_in.gx.0,
        &mut commands,
        &mut booths,
        &mut portraits,
        creatures.as_deref(),
        &ent_q,
        &look,
        &materials,
        &mut cams,
        &framing_in.panes,
    );
}

/// The subject a body pane hands its booth: a closed pane hands none, so its booth stays empty
/// and builds no rig of its own.
fn drawn_pane_unit(on_screen: bool, unit: Option<Entity>) -> Option<Entity> {
    if on_screen {
        unit
    } else {
        None
    }
}

/// The tabard designer's pane: the self player at [`TabardBooth::yaw`], in a booth of its own.
fn sync_tabard_pane(
    mut commands: Commands,
    mut booths: ResMut<Booths>,
    mut portraits: ResMut<PortraitImages>,
    creatures: Option<Res<Creatures>>,
    self_q: Query<Entity, With<SelfPlayer>>,
    ent_q: Query<&NetEntity>,
    look: DressedLook,
    tabard: Res<TabardBooth>,
    materials: Res<Assets<WowModelMaterial>>,
    mut env_cache: Local<Option<bool>>,
    mut last_pose: Local<Option<(f32, f32)>>,
    mut cams: BoothCams,
    framing_in: BoothFraming,
) {
    if test_mode(&mut env_cache) {
        return;
    }
    let unit = drawn_pane_unit(
        framing_in.panes.0.contains_key(TABARD_SLOT),
        self_q.single().ok(),
    );
    sync_body_booth(
        TABARD_SLOT,
        unit,
        tabard.yaw,
        &mut last_pose,
        framing_in.gx.0,
        &mut commands,
        &mut booths,
        &mut portraits,
        creatures.as_deref(),
        &ent_q,
        &look,
        &materials,
        &mut cams,
        &framing_in.panes,
    );
}

/// The inspect window's pane, pointed at the unit its `SetUnit` bound
/// ([`crate::windows::inspect::InspectPane`]).
fn sync_inspect_booth(
    mut commands: Commands,
    mut booths: ResMut<Booths>,
    mut portraits: ResMut<PortraitImages>,
    creatures: Option<Res<Creatures>>,
    ent_q: Query<&NetEntity>,
    look: DressedLook,
    inspect: crate::windows::inspect::InspectPane,
    materials: Res<Assets<WowModelMaterial>>,
    mut env_cache: Local<Option<bool>>,
    mut last_pose: Local<Option<(f32, f32)>>,
    mut cams: BoothCams,
    framing_in: BoothFraming,
) {
    if test_mode(&mut env_cache) {
        return;
    }
    let (unit, yaw) = inspect.unit_and_yaw();
    sync_body_booth(
        INSPECT_SLOT,
        unit,
        yaw,
        &mut last_pose,
        framing_in.gx.0,
        &mut commands,
        &mut booths,
        &mut portraits,
        creatures.as_deref(),
        &ent_q,
        &look,
        &materials,
        &mut cams,
        &framing_in.panes,
    );
}

/// The pet paper doll's pane, pointed at [`crate::windows::pet_doll`]'s pet.
fn sync_petdoll_booth(
    mut commands: Commands,
    mut booths: ResMut<Booths>,
    mut portraits: ResMut<PortraitImages>,
    creatures: Option<Res<Creatures>>,
    ent_q: Query<&NetEntity>,
    look: DressedLook,
    petdoll: Res<PetDollBooth>,
    materials: Res<Assets<WowModelMaterial>>,
    mut env_cache: Local<Option<bool>>,
    mut last_pose: Local<Option<(f32, f32)>>,
    mut cams: BoothCams,
    framing_in: BoothFraming,
) {
    if test_mode(&mut env_cache) {
        return;
    }
    sync_body_booth(
        PETDOLL_SLOT,
        petdoll.unit,
        petdoll.yaw,
        &mut last_pose,
        framing_in.gx.0,
        &mut commands,
        &mut booths,
        &mut portraits,
        creatures.as_deref(),
        &ent_q,
        &look,
        &materials,
        &mut cams,
        &framing_in.panes,
    );
}

/// What a pane builds as its own unit, with no world unit to copy: a creature display, or a
/// character look ([`crate::units::entities::frame_scene::FrameLook`]). `build` counts the frame's
/// calls that make a new model (`SetCreature`, `SetPetStablePaperdoll`, the dressing room's
/// `Dress`); the pane's show makes one too (`0x597870`), which the booth's show edge counts.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct PaneUnit {
    pub(crate) build: u64,
    pub(crate) what: PaneUnitKind,
}

/// The two kinds of [`PaneUnit`]. The look is held inline, not boxed: the dressing room copies
/// its pane's [`PaneUnit`] every frame to compare it with the booth's (`sync_dressup_booth`), one
/// value per pane, so a box would allocate each frame where the copy is a few hundred bytes.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum PaneUnitKind {
    Creature {
        display_id: u32,
        dress: crate::units::entities::frame_scene::CreatureDress,
    },
    Look(crate::units::entities::frame_scene::FrameLook),
}

impl PaneUnitKind {
    fn display_id(&self) -> u32 {
        match self {
            Self::Creature { display_id, .. } => *display_id,
            Self::Look(l) => l.display_id,
        }
    }
}

/// The unit a pane last built ([`stand_pane_unit`]): the build and show it was made for, and its
/// look as last given.
#[derive(Clone, Copy, PartialEq, Debug)]
struct PaneUnitKey {
    build: u64,
    show_rev: u32,
    display_id: u32,
    look: Option<crate::units::entities::frame_scene::FrameLook>,
}

/// How [`stand_pane_unit`] scales its model root: a `<PlayerModel>` pane by its framing, the
/// dressing room at 1.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PaneScale {
    Framed,
    Unit,
}

/// Stands a pane's own unit in its `slot` booth, built by the world's dressing path in the
/// frame's scene: a new unit whenever the frame makes a new model ([`PaneUnit::build`]) or the
/// pane is shown again (`0x597870`), its look re-dressed in place otherwise. A hidden pane builds
/// nothing (`0x5979de`: `SetCreature` builds only while `[frame+0xe0]` is set); its next show
/// builds what was set. `None` empties it.
#[allow(clippy::too_many_arguments)] // a pane booth's full input set
fn stand_pane_unit(
    commands: &mut Commands,
    booths: &mut Booths,
    portraits: &mut PortraitImages,
    cams: &mut BoothCams,
    panes: &BoothPanes,
    creatures: Option<&Creatures>,
    copies: &FrameCopies,
    display_aspect: f32,
    (slot, want, yaw, scale): (&str, Option<PaneUnit>, f32, PaneScale),
    last_pose: &mut Option<(f32, f32)>,
) {
    use crate::units::entities::frame_scene::{self, FrameClock};
    let Some(booth) = booths.0.get_mut(slot) else {
        return;
    };
    let aspect = panes.0.get(slot).copied().unwrap_or(booth.aspect);
    let on_screen = panes.0.contains_key(slot);
    if on_screen && !booth.shown {
        booth.show_rev = booth.show_rev.wrapping_add(1);
    }
    booth.shown = on_screen;
    let live = booth.live();
    if portraits.0.get(slot) != Some(&live) {
        portraits.0.insert(slot.to_string(), live);
    }
    let Some(want) = want else {
        if booth.own.take().is_some() {
            copies.clear(commands, booth);
            commands.entity(booth.root).despawn_related::<Children>();
            *last_pose = None;
            booth.wake = BOOTH_SETTLE_FRAMES;
            booth.live = false;
            booth.pending.clear();
            clear_booth_rig(commands, booth.root);
            booth.rigged = false;
            booth.parked = false;
        }
        return;
    };
    // A hidden pane draws, builds and re-dresses nothing.
    if !on_screen {
        return;
    }
    let display_id = want.what.display_id();
    let look = match want.what {
        PaneUnitKind::Look(l) => Some(l),
        PaneUnitKind::Creature { .. } => None,
    };
    let key = PaneUnitKey {
        build: want.build,
        show_rev: booth.show_rev,
        display_id,
        look,
    };
    let anchors = booth_anchors(creatures, Some(display_id));
    let model_scale = match (scale, anchors.as_ref()) {
        (PaneScale::Framed, Some(a)) => framing::pane_root_scale(a, display_aspect),
        _ => 1.0,
    };
    let same_model = booth.own.is_some_and(|k| {
        (k.build, k.show_rev, k.display_id) == (key.build, key.show_rev, key.display_id)
    });
    let rebuilt = !same_model;
    if rebuilt {
        booth.aspect = aspect;
        // The camera frames the display's model; until it is known nothing is built.
        let Some(anchors) = anchors else {
            booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
            return;
        };
        let framed = body_frame(&anchors, aspect);
        // A creature is set unloaded (`SetCreature`), a look as the frame's set-unit call sets a
        // unit, its load in hand (`Dress`: `0x5977e0` → `0x5975e0`).
        let in_hand = match want.what {
            PaneUnitKind::Creature { .. } => None,
            PaneUnitKind::Look(_) => Some(framed.clone()),
        };
        copies.stand(
            commands,
            booth,
            in_hand.clone(),
            |commands, layer, root| match want.what {
                PaneUnitKind::Creature { display_id, dress } => frame_scene::spawn_creature_unit(
                    commands,
                    frame_scene::FrameCreature {
                        display_id,
                        layer,
                        clock: FrameClock::Live,
                        dress,
                    },
                    root,
                ),
                PaneUnitKind::Look(look) => {
                    frame_scene::spawn_look_unit(commands, look, layer, FrameClock::Live, root)
                }
            },
        );
        booth.turn.rebaked();
        // Live: rendered every frame its pane is drawn.
        booth.live = true;
        if in_hand.is_none() {
            aim(cams, slot, &framed);
        }
        booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
        booth.own = Some(key);
    } else if booth.own.is_some_and(|k| k.look != key.look) {
        // A try-on or an undress edits the pane's component in place (`0x5980d0`, `0x597ba0`).
        if let (Some(unit), Some(look)) = (booth.copy, look) {
            commands.entity(unit).insert(look);
        }
        booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
        booth.own = Some(key);
    }
    copies.settle(commands, booth, cams, slot);
    pose_pane_root(commands, booth, yaw, model_scale, rebuilt, last_pose);
}

/// The two creature panes, the stable window's and the companion page's: each the record's
/// display, built anew by every call that sets it ([`PaneUnit`]), dressed as its frame's kind
/// dresses a creature ([`crate::units::entities::frame_scene::CreatureDress::of_pane`]): the
/// stable's `<PlayerModel>` by its skins and particle colour alone, the companion page's
/// `<DressUpModel>` by its extra row too when the row names a baked texture.
#[allow(clippy::too_many_arguments)] // a Bevy system's full input set
fn sync_creature_panes(
    mut commands: Commands,
    mut booths: ResMut<Booths>,
    mut portraits: ResMut<PortraitImages>,
    creatures: Option<Res<Creatures>>,
    (stable, companion): (Res<StableBooth>, Res<CompanionBooth>),
    look: DressedLook,
    mut env_cache: Local<Option<bool>>,
    mut last_pose: Local<[Option<(f32, f32)>; 2]>,
    mut cams: BoothCams,
    framing_in: BoothFraming,
) {
    if test_mode(&mut env_cache) {
        return;
    }
    let want = |display: Option<u32>, call: u32, dress| {
        display.map(|display_id| PaneUnit {
            build: u64::from(call),
            what: PaneUnitKind::Creature { display_id, dress },
        })
    };
    let subjects = [
        (
            STABLE_SLOT,
            want(stable.display_id, stable.call, stable.dress),
            stable.yaw,
        ),
        (
            COMPANION_SLOT,
            want(companion.display_id, companion.call, companion.dress),
            companion.yaw,
        ),
    ];
    for ((slot, want, yaw), last_pose) in subjects.into_iter().zip(last_pose.iter_mut()) {
        stand_pane_unit(
            &mut commands,
            &mut booths,
            &mut portraits,
            &mut cams,
            &framing_in.panes,
            creatures.as_deref(),
            &look.copies,
            framing_in.gx.0,
            (slot, want, yaw, PaneScale::Framed),
            last_pose,
        );
    }
}

/// Stand `unit` full-body in the `slot` booth at `yaw`, for every pane that shows a world unit:
/// the frame's copy of it ([`FrameCopies`]); `None` empties it.
fn sync_body_booth(
    slot: &str,
    unit: Option<Entity>,
    yaw: f32,
    last_pose: &mut Option<(f32, f32)>,
    display_aspect: f32,
    commands: &mut Commands,
    booths: &mut Booths,
    portraits: &mut PortraitImages,
    creatures: Option<&Creatures>,
    ent_q: &Query<&NetEntity>,
    look: &DressedLook,
    materials: &Assets<WowModelMaterial>,
    cams: &mut BoothCams,
    panes: &BoothPanes,
) {
    let copies = &look.copies;
    let Some(booth) = booths.0.get_mut(slot) else {
        return;
    };
    // Latch the pane's aspect while it is drawn.
    let aspect = panes.0.get(slot).copied().unwrap_or(booth.aspect);
    // The show edge: `BoothPanes` publishes a slot exactly while its pane is drawn.
    let on_screen = panes.0.contains_key(slot);
    if on_screen && !booth.shown {
        booth.show_rev = booth.show_rev.wrapping_add(1);
    }
    booth.shown = on_screen;
    let live = booth.live();
    if portraits.0.get(slot) != Some(&live) {
        portraits.0.insert(slot.to_string(), live);
    }
    let (parts, riders, billboards, effects) = match unit {
        Some(unit) => look.collect(unit),
        None => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
    };
    if parts.is_empty() {
        // Empty the booth and forget the applied yaw.
        if booth.snap.is_some() {
            copies.clear(commands, booth);
            commands.entity(booth.root).despawn_related::<Children>();
            booth.snap = None;
            *last_pose = None;
            // Render the emptied stage; with no emitters left it is not live.
            booth.wake = BOOTH_SETTLE_FRAMES;
            booth.live = false;
            booth.pending.clear();
            clear_booth_rig(commands, booth.root);
            booth.rigged = false;
            booth.parked = false;
        }
        return;
    }
    let unit = unit.expect("unit present — parts came from its descendants");
    let (dress, rev) = look.snapshot_inputs(unit);
    let key = SnapKey::build(
        unit,
        &parts,
        &riders,
        &billboards,
        &effects,
        dress,
        rev,
        booth.show_rev,
        aspect,
    );
    let display_id = ent_q.get(unit).ok().and_then(|n| n.display_id);
    // Anchors before any teardown; the root scale needs them on idle frames too.
    let anchors_now = booth_anchors(creatures, display_id);
    let model_scale = anchors_now
        .as_ref()
        .map_or(1.0, |a| framing::pane_root_scale(a, display_aspect));
    // The reference's re-`SetUnit` set (`SnapKey`), which a weapon draw is not in.
    let parts_changed = booth.snap.as_ref() != Some(&key);
    // The unit is copied into the frame's scene (`0x5975e0`).
    if parts_changed {
        booth.aspect = aspect;
        let Some(anchors) = anchors_now else {
            booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
            log_bake(slot, "wait-anchors", &parts, &riders, &billboards, &effects);
            return;
        };
        if !copies.replace(
            commands,
            booth,
            unit,
            crate::units::entities::frame_scene::FrameClock::Live,
            body_frame(&anchors, aspect),
        ) {
            return;
        }
        booth.turn.rebaked();
        // Live: rendered every frame its pane is drawn.
        booth.live = true;
        log_frame(slot, &anchors, &body_frame(&anchors, aspect).0);
        log_bake(slot, "copy", &parts, &riders, &billboards, &effects);
        wake_booth(
            booth,
            materials,
            parts
                .iter()
                .map(|p| &p.material)
                .chain(riders.iter().map(|r| &r.material))
                .chain(billboards.iter().map(|b| &b.material)),
        );
        booth.snap = Some(key);
    }
    copies.settle(commands, booth, cams, slot);
    pose_pane_root(commands, booth, yaw, model_scale, parts_changed, last_pose);
}

/// Poses a body pane's model root: the widget's `T(pos)·R(facing)·S(s)` with `pos` at the
/// origin. `s` (`framing::pane_root_scale`) is latched with the yaw: both move on a resize. The
/// last copy keeps its own scale while it stands in for one that is not built
/// ([`FrameCopies::stand`]).
///
/// The turn keys on the yaw alone, as the reference picks the shuffle before storing the angle,
/// and compares the Lua-facing scalar the reference passes to `SetRotation`.
fn pose_pane_root(
    commands: &mut Commands,
    booth: &mut Booth,
    yaw: f32,
    model_scale: f32,
    rebuilt: bool,
    last_pose: &mut Option<(f32, f32)>,
) {
    let model_scale = match *last_pose {
        Some((_, stood)) if booth.last_copy.is_some() => stood,
        _ => model_scale,
    };
    if booth.turn.faced != Some(yaw) {
        if let Some(prev) = booth.turn.faced {
            booth.turn.spun = Some(booth::turn_shuffle(prev, yaw));
        }
        booth.turn.faced = Some(yaw);
    }
    if rebuilt || *last_pose != Some((yaw, model_scale)) {
        commands
            .entity(booth.root)
            .insert(
                Transform::from_rotation(Quat::from_rotation_y(yaw))
                    .with_scale(Vec3::splat(model_scale)),
            )
            // The pose lands after the scene's animate, so it takes its place, rig rows and
            // anchor seats here for this paint (`0x82f0f0`).
            .queue(crate::ui_host::model_frame::pose_scene);
        *last_pose = Some((yaw, model_scale));
        booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
    }
}

/// What one frame owes a booth's pipeline settle ([`Booth::pipes_settling`]).
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub(crate) enum PipeSettle {
    /// Variants are still building, and dropping draws: keep the camera awake.
    Hold,
    /// Drained: spend the settle on one final rendered frame.
    Spend,
    /// Idle, but the settle window has not drained, so the reading predates the bake.
    Idle,
    /// [`PIPELINE_SETTLING_SECS`] ran out: spend it anyway.
    Expired,
}

/// A bake's variants are queued by the render world a frame after the spawn and counted a frame
/// later, so `Spend` waits for the [`BOOTH_SETTLE_FRAMES`] window to drain.
pub(crate) fn pipe_settle(compiling: bool, wake_drained: bool, held_for: f64) -> PipeSettle {
    if held_for > PIPELINE_SETTLING_SECS {
        PipeSettle::Expired
    } else if compiling {
        PipeSettle::Hold
    } else if wake_drained {
        PipeSettle::Spend
    } else {
        PipeSettle::Idle
    }
}

/// The demand-render gate. A model frame's camera (a body pane's, [`Booth::in_place`]) draws
/// exactly while its pane draws, at the pane's rect (`0x960240` -> `0x95fc30`); a bake's camera
/// renders only for [`Booth::wake`] frames after a content edge, while a texture or pipeline is
/// pending, or while its content is live (the glue scene). Every booth camera runs throughout the
/// warm pass, which compiles the booths' pipelines.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn gate_booth_cameras(
    mut commands: Commands,
    mut booths: ResMut<Booths>,
    preview: Res<GluePreview>,
    rects: Res<crate::ui_host::model_frame::ModelFrameRects>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    pass: Option<Res<crate::ui_host::script::UiPassState>>,
    images: Res<Assets<Image>>,
    warm: Res<crate::host::pipe_warm::WarmPass>,
    cover: Res<crate::glue::loading_screen::EntryCover>,
    pipes: Res<crate::host::pipe_warm::PipeWatch>,
    time: Res<Time<bevy::time::Real>>,
    mut cams: BoothCams,
    // `WOW_BOOTH_LOG` only: the marker's real state beside `booth.parked`.
    markers: Query<(), With<benilla_world::rig_anim::AnimParked>>,
    // A frame copy's rigs, parked with its scene.
    copy_rigs: CopyRigs,
    mut env_cache: Local<Option<bool>>,
) {
    let test = test_mode(&mut env_cache);
    // Only once the loading cover is on the glass: the flip frame owes it a loading screen,
    // not fifteen booth passes.
    let warming = !warm.satisfied() && cover.presented();
    // The pane rects were converted against the tick's raster, so the viewport clamps to the
    // same frame's window size and scale.
    let raster = crate::ui_host::script::frame_raster(pass.as_deref(), windows.single().ok());
    let screen = raster.map(|r| (r.scale_factor, r.physical));
    let window_target_info =
        crate::ui_host::model_frame::window_target(pass.as_deref(), windows.single().ok());
    for (BoothCam(token), _, mut lens, global, mut cam, mut frustum) in &mut cams {
        let Some(booth) = booths.0.get_mut(token.as_str()) else {
            continue;
        };
        let had_pending = !booth.pending.is_empty();
        booth.pending.retain(|h| !images.contains(h));
        if had_pending && booth.pending.is_empty() {
            booth.wake = booth.wake.max(1);
        }
        // Bound the hold: a texture that never lands must not keep the camera rendering.
        if booth.pending.is_empty() {
            booth.pending_since = None;
        } else {
            let now = time.elapsed_secs_f64();
            let since = *booth.pending_since.get_or_insert(now);
            if now - since > PENDING_LANDING_SECS {
                warn!(
                    "booth {}: {} texture(s) never landed after {PENDING_LANDING_SECS:.0}s — \
                     releasing the wake hold with the still as-is",
                    token.as_str(),
                    booth.pending.len(),
                );
                booth.pending.clear();
                booth.pending_since = None;
                booth.wake = booth.wake.max(1);
            }
        }
        // Judged only once the settle window drains, since the counters lag the bake by a frame.
        let settling = if booth.pipes_settling {
            let now = time.elapsed_secs_f64();
            let since = *booth.pipes_since.get_or_insert(now);
            match pipe_settle(pipes.compiling(), booth.wake == 0, now - since) {
                PipeSettle::Hold => true,
                PipeSettle::Idle => false,
                spent => {
                    if spent == PipeSettle::Expired {
                        warn!(
                            "booth {}: pipelines still compiling after \
                             {PIPELINE_SETTLING_SECS:.0}s — spending the settle with the still \
                             as-is",
                            token.as_str(),
                        );
                    }
                    booth.pipes_settling = false;
                    booth.wake = booth.wake.max(1);
                    false
                }
            }
        } else {
            booth.pipes_since = None;
            false
        };
        let live_scene = token.as_str() == GLUE_SLOT && preview.scene.is_some();
        // A model frame draws while its pane draws, at the pane's rect clamped to the screen.
        let frame = booth.in_place().then(|| {
            let slot = pane_slot(token.as_str())?;
            let rect = rects.0.get(&crate::ui_host::pass::ModelSlot::Booth(slot))?;
            let (scale, size) = screen?;
            crate::ui_host::model_frame::frame_viewport(*rect, scale, size)
        });
        let drawn = frame.as_ref().is_some_and(Option::is_some);
        let active = if booth.in_place() {
            test || warming || drawn
        } else {
            test || warming || live_scene || booth.wake > 0 || !booth.pending.is_empty() || settling
        };
        // `WOW_BOOTH_LOG=1`: every activity flip and armed frame.
        static LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *LOG.get_or_init(|| std::env::var_os("WOW_BOOTH_LOG").is_some())
            && (cam.is_active != active || active)
        {
            eprintln!(
                "[booth] t={:7.2} {} active={} drawn={} wake={} pending={} settling={} \
                 marker={}",
                time.elapsed_secs(),
                token.as_str(),
                active,
                drawn,
                booth.wake,
                booth.pending.len(),
                settling,
                markers.contains(booth.root),
            );
        }
        let turned_on = active && !cam.is_active;
        let moved = match frame {
            // Off its frame (the warm pass, the test bake) a model frame's camera keeps the window.
            Some(viewport) if drawn => crate::ui_host::model_frame::aim_frame(&mut cam, viewport),
            _ => {
                if cam.is_active != active {
                    cam.is_active = active;
                }
                false
            }
        };
        // A camera drawn into the window follows its size, moved or not (`0x95feef`).
        let target = (booth.in_place() || booth.target == BoothTarget::Ground)
            .then(|| window_target_info.clone())
            .flatten();
        let resized = target.is_some()
            && !benilla_world::camera_step::same_target(
                target.as_ref(),
                cam.computed.target_info.as_ref(),
            );
        // A model frame draws in this paint (`0x4a8720`), after Bevy's passes: a camera switched
        // on, moved or resized takes its lens and frustum here.
        if active && (turned_on || moved || resized) {
            crate::ui_host::model_frame::fit_view(
                &mut cam,
                &mut lens,
                &global,
                &mut frustum,
                target,
            );
        }
        // Park the scene with its camera; a woken rig takes its pose for the wake window's first
        // render at the sync point that unparks it.
        if booth.parked == active && booth.rigged {
            // A frame's copy is parked whole: its rig and each posed item's, as a frame's scene
            // runs on the frame's update alone (`0x960280`), which a hidden frame does not get.
            let copied = booth.copy.map(|copy| copy_rigs.of(copy));
            let items = copied.as_deref().unwrap_or_default();
            if active {
                for &item in items {
                    commands
                        .entity(item)
                        .try_remove::<benilla_world::rig_anim::AnimParked>();
                }
                // A pane shown again goes on from where its scene stood before the pose below:
                // 12340's first update after the show advances the scene from there
                // (`0x960313`) and draws it in the same paint.
                if booth.held && booth.in_place() {
                    let root = booth.root;
                    commands.queue(move |world: &mut World| {
                        let scene = booth_scene(world, root);
                        resume_frame_scene(world, &scene);
                    });
                    booth.held = false;
                }
                commands
                    .entity(booth.root)
                    .remove::<benilla_world::rig_anim::AnimParked>()
                    .queue(crate::ui_host::model_frame::pose_scene);
            } else {
                for &item in items {
                    commands
                        .entity(item)
                        .try_insert(benilla_world::rig_anim::AnimParked);
                }
                commands
                    .entity(booth.root)
                    .insert(benilla_world::rig_anim::AnimParked);
            }
            booth.parked = !active;
        }
        if active {
            booth.wake = booth.wake.saturating_sub(1);
        }
    }
}

/// Each model frame's scene clock. 12340 advances a frame's scene only on the frame's own update
/// (`0x960280`: `0x81c9c0` at `0x960313`), which runs only while the frame is shown (hidden at
/// `0x491871`, the frame leaves the update walk `0x494a10` through `0x493e90`), and a round
/// portrait's scene is walked at its time zero and never advanced (`0x6196bb`-`0x619d42`). So a
/// portrait's scene stands from its copy on, and a pane's stands while its scene is parked, the
/// pane not drawn ([`gate_booth_cameras`]), and goes on from there when it draws again: every
/// entity under the booth's root, and the cards that follow one, takes
/// [`benilla_world::rig_anim::SceneStopped`] and, on the pane's return,
/// [`resume_frame_scene`]. A model that joins a standing scene stands from the frame it joins.
/// The glue screens' scene is left on the world's clock: its frame shows while the screen does,
/// and it is torn down with it.
fn hold_frame_scenes(
    mut commands: Commands,
    mut booths: ResMut<Booths>,
    joined: Query<(), Added<benilla_world::scene_list::FrameSceneMember>>,
) {
    let joined = !joined.is_empty();
    for booth in booths.0.values_mut() {
        let still = matches!(booth.target, BoothTarget::Image(_));
        let hold = still || (booth.in_place() && booth.parked);
        if hold == booth.held && !(hold && joined) {
            continue;
        }
        let root = booth.root;
        if hold {
            commands.queue(move |world: &mut World| {
                let scene = booth_scene(world, root);
                benilla_world::rig_anim::stop_scene(world, &scene);
            });
        } else {
            commands.queue(move |world: &mut World| {
                let scene = booth_scene(world, root);
                resume_frame_scene(world, &scene);
            });
        }
        booth.held = hold;
    }
}

/// A booth's scene: every entity under its root, and the frame cards that follow one.
fn booth_scene(world: &mut World, root: Entity) -> Vec<Entity> {
    let mut scene = Vec::new();
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        scene.push(e);
        if let Some(c) = world.get::<Children>(e) {
            stack.extend(c.iter());
        }
    }
    let members: std::collections::HashSet<Entity> = scene.iter().copied().collect();
    let mut cards = world.query_filtered::<
        (Entity, &benilla_world::billboard::BillboardCard),
        With<benilla_world::scene_list::FrameSceneMember>,
    >();
    scene.extend(
        cards
            .iter(world)
            .filter(|(_, c)| c.follows().is_some_and(|o| members.contains(&o)))
            .map(|(e, _)| e),
    );
    scene
}

/// Starts a model frame's standing scene again ([`benilla_world::rig_anim::resume_scene`]), with
/// the clocks the game keeps on it: a posed item's or a pane's due Stand arm, and its effects'
/// tint clones.
pub(crate) fn resume_frame_scene(world: &mut World, scene: &[Entity]) {
    let resumed = benilla_world::rig_anim::resume_scene(world, scene);
    let now = world
        .get_resource::<Time>()
        .map_or(std::time::Duration::ZERO, Time::elapsed);
    for r in &resumed {
        if let Some(mut roll) = world.get_mut::<crate::units::entities::ItemIdleRoll>(r.entity) {
            roll.resume_clock(r.since_ms(), now.as_millis() as i64);
        }
    }
    if let Some(mut tints) =
        world.get_resource_mut::<crate::units::entities::spell_fx::FxTintAnims>()
    {
        for r in &resumed {
            tints.resume_host(r.entity, r.since.as_secs_f32(), now.as_secs_f32());
        }
    }
}

const TEMPORARY_PORTRAIT: &str = "Interface\\CharacterFrame\\TemporaryPortrait";

/// The 2D stand-in for a unit that is not yet renderable: the player file is the one the reference
/// loads.
fn temporary_portrait(
    net: Option<&NetEntity>,
    store: Option<&benilla_session::net::ObjectStore>,
) -> String {
    use benilla_protocol::EntityKind;
    if net.map(|n| n.kind) == Some(EntityKind::Player) {
        return match store {
            Some(s) => player_temporary_portrait(s.0.unit_race(), s.0.unit_gender()),
            None => format!("{TEMPORARY_PORTRAIT}.blp"),
        };
    }
    creature_temporary_portrait()
}

/// The player stand-in from race and sex bytes, which an out-of-area party member gets from the
/// name cache. An unknown race gives the plain file, as the reference's `%s-%s` format does.
fn player_temporary_portrait(race: Option<u8>, sex: Option<u8>) -> String {
    let sex = match sex {
        Some(1) => "Female",
        _ => "Male",
    };
    // The race's `ChrRaces` client file string (`0x6181e9`).
    let Some((_, race)) = race.and_then(crate::windows::unit::race_names) else {
        return format!("{TEMPORARY_PORTRAIT}.blp");
    };
    format!("{TEMPORARY_PORTRAIT}-{sex}-{race}.blp")
}

/// What `SetPortraitTexture` draws for a guid the object manager does not hold (`0x61152f`), as
/// the bake-cache key and the stand-in file: a player guid reads its name-cache record, the cached
/// bake else the race and sex stand-in, and no record draws blank; any other guid is a group pet,
/// whose record takes the pet stand-in.
fn unheld_subject(
    guid: u64,
    names: &crate::units::names::NameCache,
    roster: &crate::windows::party::GroupState,
) -> (Option<u64>, Option<String>) {
    if benilla_protocol::guid::is_player(guid) {
        return match names.player_traits(guid) {
            Some((race, _, sex)) => (
                Some(guid),
                Some(player_temporary_portrait(Some(race), Some(sex))),
            ),
            None => (None, None),
        };
    }
    (
        None,
        roster.pet_record(guid).map(|_| pet_temporary_portrait()),
    )
}

/// `"vehicle"`'s or `"focus"`'s subject, by the token's resolved guid, as the entity to bake, the
/// bake-cache key and the stand-in file: nothing while the UI is not drawing the slot, the held
/// entity, else what `SetPortraitTexture` draws for a guid the object manager does not hold
/// ([`unheld_subject`]). A focus naming nobody names no unit, so it draws blank.
fn drawn_unit_subject(
    drawn: bool,
    guid: Option<u64>,
    held: impl Fn(u64) -> Option<Entity>,
    names: &crate::units::names::NameCache,
    roster: &crate::windows::party::GroupState,
) -> (Option<Entity>, Option<u64>, Option<String>) {
    let Some(guid) = guid.filter(|&g| drawn && g != 0 && g != benilla_ui::script::focus::NOBODY)
    else {
        return (None, None, None);
    };
    match held(guid) {
        Some(e) => (Some(e), None, None),
        None => {
            let (key, stand_in) = unheld_subject(guid, names, roster);
            (None, key, stand_in)
        }
    }
}

/// What `"partypetN"`'s portrait shows, as the entity to bake and the stand-in file: the pet the
/// roster names for that party slot while the UI draws the slot. A pet the client does not hold
/// takes the roster pet's stand-in, and one with no pet record, blank, so neither.
///
/// Deviation: the reference probes a bake cache keyed by the record's display id before the
/// stand-in, so a pet out of view keeps its face. benilla holds no such cache, and
/// [`PortraitBakes`] is keyed by guid for the party slots alone: the stand-in shows.
fn party_pet_subject<'a>(
    roster: &crate::windows::party::GroupState,
    token: &str,
    drawn: bool,
    entity_of: impl Fn(u64) -> Option<Entity>,
    store_of: impl Fn(u64) -> Option<&'a benilla_session::net::ObjectStore>,
) -> (Option<Entity>, Option<String>) {
    if !drawn {
        return (None, None);
    }
    let Some(member) = token
        .strip_prefix("partypet")
        .and_then(|n| n.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1))
        .and_then(|n| roster.party_slots().nth(n))
    else {
        return (None, None);
    };
    let Some(pet) = roster.party_pet_guid(member.guid, store_of(member.guid).map(|s| &s.0)) else {
        return (None, None);
    };
    match entity_of(pet) {
        Some(entity) => (Some(entity), None),
        None => (
            None,
            roster.pet_record(pet).map(|_| pet_temporary_portrait()),
        ),
    }
}

/// The creature stand-in, benilla's own file: the reference's only creature stand-in is `-Pet`, for
/// a roster pet with no object, and a live creature not yet loaded shows blank.
fn creature_temporary_portrait() -> String {
    format!("{TEMPORARY_PORTRAIT}-Monster.blp")
}

/// A roster pet with no object and no bake under its display id: the reference's creature stand-in,
/// its only.
fn pet_temporary_portrait() -> String {
    format!("{TEMPORARY_PORTRAIT}-Pet.blp")
}

/// Set the named slot's camera transform and projection to `rig`.
fn aim(cams: &mut BoothCams, token: &str, rig: &(Transform, Projection)) {
    for (cam, mut t, mut p, mut g, mut c, mut f) in cams.iter_mut() {
        if cam.0 != token || (*t == rig.0 && same_lens(&p, &rig.1)) {
            continue;
        }
        *t = rig.0;
        *p = rig.1.clone();
        // A model frame draws in this paint (`0x4a8720`): the camera takes its place, fitted lens
        // and frustum here.
        *g = (*t).into();
        crate::ui_host::model_frame::fit_view(&mut c, &mut p, &g, &mut f, None);
    }
}

/// Fit the named slot's camera after the paint moved its viewport, target or switch
/// ([`crate::ui_host::model_frame::fit_view`]).
pub(crate) fn fit_cam(cams: &mut BoothCams, token: &str, target: Option<RenderTargetInfo>) {
    for (cam, _, mut p, g, mut c, mut f) in cams.iter_mut() {
        if cam.0 == token {
            crate::ui_host::model_frame::fit_view(&mut c, &mut p, &g, &mut f, target.clone());
        }
    }
}

/// Whether two lenses are the same before the camera's step fits their aspect and near clip plane.
fn same_lens(a: &Projection, b: &Projection) -> bool {
    match (a, b) {
        (Projection::Perspective(a), Projection::Perspective(b)) => {
            a.fov == b.fov && a.near == b.near && a.far == b.far
        }
        _ => false,
    }
}

/// A booth camera's pose and lens, with what its step derives from them.
pub(crate) type BoothCams<'w, 's> = Query<
    'w,
    's,
    (
        &'static BoothCam,
        &'static mut Transform,
        &'static mut Projection,
        &'static mut GlobalTransform,
        &'static mut Camera,
        &'static mut bevy::camera::primitives::Frustum,
    ),
>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::entities::ItemModelKind;

    /// A model frame's scene stands while its pane is hidden and goes on from where it stood when
    /// it shows, and a round portrait's stands from its copy on: 12340 advances a frame's scene on
    /// its shown frame's update alone (`0x960313`; hidden, `0x491871` takes it off the update walk
    /// `0x494a10`), and walks a portrait's at its time zero (`0x6196bb`-`0x619d42`). Every entity
    /// under the booth's root stands, and the cards that follow one; a model joining a standing
    /// scene stands from then on. The glue screens' scene keeps the world's clock.
    #[test]
    fn a_hidden_panes_scene_stands_and_goes_on_where_it_stood() {
        use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams, SceneStopped};
        use benilla_world::scene_list::FrameSceneMember;
        let clip = benilla_assets::AnimClip {
            anim_id: 0,
            seq_index: 0,
            looping: true,
            duration: 2.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency: 0x7fff,
            replay: (0, 0),
            poses_bones: true,
            outgoing_clamps: false,
        };
        let mut app = App::new();
        let at = |app: &mut App, ms: u64| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_to(std::time::Duration::from_millis(ms));
        };
        app.init_resource::<Time>()
            .init_resource::<Booths>()
            .add_systems(Update, hold_frame_scenes);
        at(&mut app, 10_000);
        let booth_of = |app: &mut App| {
            let root = app.world_mut().spawn(Transform::IDENTITY).id();
            let mut player = AnimPlayer::default();
            player.arm_bone(
                0,
                0,
                &clip,
                ArmParams::default(),
                &AnimClock::in_walk(10_000, 10_000),
            );
            let copy = app
                .world_mut()
                .spawn((FrameSceneMember, player, ChildOf(root)))
                .id();
            let item = app
                .world_mut()
                .spawn((FrameSceneMember, ChildOf(copy)))
                .id();
            let info = benilla_assets::BillboardInfo {
                pivot: Vec3::ZERO,
                bone: 0,
                kind: benilla_formats::BillboardKind::Spherical,
                scale_anim: None,
                seq_translations: Vec::new(),
            };
            let card = app
                .world_mut()
                .spawn((
                    FrameSceneMember,
                    benilla_world::billboard::BillboardCard::following(&info, item),
                ))
                .id();
            (root, [copy, item, card])
        };
        let (pane_root, pane) = booth_of(&mut app);
        let (still_root, still) = booth_of(&mut app);
        let (glue_root, glue) = booth_of(&mut app);
        for (token, root, target) in [
            ("pane", pane_root, BoothTarget::Frame),
            ("still", still_root, BoothTarget::Image(Handle::default())),
            ("glue", glue_root, BoothTarget::Ground),
        ] {
            app.world_mut().resource_mut::<Booths>().0.insert(
                token.into(),
                Booth::new(RenderLayers::layer(9), root, target),
            );
        }
        let stopped = |app: &App, e: Entity| app.world().get::<SceneStopped>(e).copied();
        let park = |app: &mut App, token: &str, parked: bool| {
            app.world_mut()
                .resource_mut::<Booths>()
                .0
                .get_mut(token)
                .expect("inserted above")
                .parked = parked;
        };
        app.update();
        for e in pane.iter().chain(&glue) {
            assert_eq!(stopped(&app, *e), None, "a drawn pane's scene runs");
        }
        for e in &still {
            assert!(stopped(&app, *e).is_some(), "a portrait's scene stands");
        }
        // Hidden at 11.3 s, 1.3 s into its Stand.
        at(&mut app, 11_300);
        park(&mut app, "pane", true);
        park(&mut app, "glue", true);
        app.update();
        for e in &pane {
            assert_eq!(
                stopped(&app, *e).map(|s| s.since_ms()),
                Some(11_300),
                "the hidden pane's scene stands, its card with it"
            );
        }
        for e in &glue {
            assert_eq!(
                stopped(&app, *e),
                None,
                "the glue scene keeps the world's clock"
            );
        }
        // A model joining the hidden pane's scene stands from the frame it joins.
        at(&mut app, 12_000);
        let joined = app
            .world_mut()
            .spawn((FrameSceneMember, ChildOf(pane[1])))
            .id();
        app.update();
        assert_eq!(stopped(&app, joined).map(|s| s.since_ms()), Some(12_000));
        // Shown again 5 s later: its Stand goes on from 1.3 s.
        at(&mut app, 16_300);
        park(&mut app, "pane", false);
        app.update();
        for e in pane.iter().chain([&joined]) {
            assert_eq!(stopped(&app, *e), None, "the shown pane's scene runs again");
        }
        let b = *app
            .world()
            .get::<AnimPlayer>(pane[0])
            .and_then(|p| p.bone(0))
            .expect("armed above");
        assert_eq!(b.current.sample_time_ms(16_300), 1_300);
        // The still's scene still stands, at its copy's time.
        for e in &still {
            assert_eq!(stopped(&app, *e).map(|s| s.since_ms()), Some(10_000));
        }
    }

    /// The camera gate parks a booth's stage rig when the booth stops drawing, and wakes it with
    /// the camera, so a view that is not drawn evaluates no pose.
    #[test]
    fn a_booth_parks_and_wakes_its_stage_with_its_camera() {
        use benilla_world::rig_anim::AnimParked;
        const TOKEN: &str = "item-park";
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        benilla_world::rig_anim::place_plugin(&mut app);
        let root = app.world_mut().spawn(Transform::IDENTITY).id();
        let mut booth = Booth::new(
            RenderLayers::layer(9),
            root,
            BoothTarget::Image(Handle::default()),
        );
        booth.rigged = true;
        let mut booths = Booths::default();
        booths.0.insert(TOKEN.to_string(), booth);
        // A cover up and not yet on the glass, so no warm pass holds the camera on.
        let mut cover = crate::glue::loading_screen::EntryCover::default();
        cover.tick(true);
        app.insert_resource(booths)
            .insert_resource(cover)
            .insert_resource(crate::host::pipe_warm::PipeWatch(std::sync::Arc::new(
                crate::host::pipe_warm::PipeShared {
                    created: 0.into(),
                    settled: 0.into(),
                    covered: false.into(),
                },
            )))
            .init_resource::<GluePreview>()
            .init_resource::<crate::ui_host::model_frame::ModelFrameRects>()
            .init_resource::<Assets<Image>>()
            .init_resource::<crate::host::pipe_warm::WarmPass>()
            .add_systems(Update, gate_booth_cameras);
        app.world_mut().spawn((
            BoothCam(TOKEN.to_string()),
            Transform::IDENTITY,
            Projection::default(),
            GlobalTransform::IDENTITY,
            Camera::default(),
            bevy::camera::primitives::Frustum::default(),
        ));
        let parked = |app: &App, e: Entity| app.world().entity(e).contains::<AnimParked>();

        // Nothing to draw: the stage parks.
        app.update();
        assert!(parked(&app, root), "the idle booth parks its stage");

        // A content edge wakes the camera, and both rigs with it.
        app.world_mut()
            .resource_mut::<Booths>()
            .0
            .get_mut(TOKEN)
            .expect("inserted above")
            .wake = 2;
        app.update();
        assert!(!parked(&app, root), "the woken booth unparks its stage");
    }

    /// A frame's copy is parked whole with its scene, its rig and each posed item's under it: a
    /// frame's scene runs on the frame's update alone (`0x960280`), which a frame that is not
    /// drawn does not get. A drawn frame's copy wakes with its camera.
    #[test]
    fn a_frames_copy_parks_and_wakes_whole_with_its_scene() {
        use benilla_world::rig_anim::AnimParked;
        const TOKEN: &str = "copy-park";
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        benilla_world::rig_anim::place_plugin(&mut app);
        let root = app.world_mut().spawn(Transform::IDENTITY).id();
        let copy = app
            .world_mut()
            .spawn((Transform::IDENTITY, ChildOf(root)))
            .id();
        let joint = app
            .world_mut()
            .spawn((Transform::IDENTITY, ChildOf(copy)))
            .id();
        let item = app
            .world_mut()
            .spawn((Transform::IDENTITY, ChildOf(joint)))
            .id();
        for e in [copy, item] {
            let pose = benilla_world::testing::test_rig_pose(e, &[Vec3::ZERO]);
            app.world_mut().entity_mut(e).insert(pose);
        }
        let mut booth = Booth::new(
            RenderLayers::layer(9),
            root,
            BoothTarget::Image(Handle::default()),
        );
        booth.rigged = true;
        booth.copy = Some(copy);
        let mut booths = Booths::default();
        booths.0.insert(TOKEN.to_string(), booth);
        let mut cover = crate::glue::loading_screen::EntryCover::default();
        cover.tick(true);
        app.insert_resource(booths)
            .insert_resource(cover)
            .insert_resource(crate::host::pipe_warm::PipeWatch(std::sync::Arc::new(
                crate::host::pipe_warm::PipeShared {
                    created: 0.into(),
                    settled: 0.into(),
                    covered: false.into(),
                },
            )))
            .init_resource::<GluePreview>()
            .init_resource::<crate::ui_host::model_frame::ModelFrameRects>()
            .init_resource::<Assets<Image>>()
            .init_resource::<crate::host::pipe_warm::WarmPass>()
            .add_systems(Update, gate_booth_cameras);
        app.world_mut().spawn((
            BoothCam(TOKEN.to_string()),
            Transform::IDENTITY,
            Projection::default(),
            GlobalTransform::IDENTITY,
            Camera::default(),
            bevy::camera::primitives::Frustum::default(),
        ));
        let parked = |app: &App, e: Entity| app.world().entity(e).contains::<AnimParked>();
        app.update();
        assert!(parked(&app, copy), "the idle scene parks its copy");
        assert!(parked(&app, item), "…and the item the copy holds");
        app.world_mut()
            .resource_mut::<Booths>()
            .0
            .get_mut(TOKEN)
            .expect("inserted above")
            .wake = 2;
        app.update();
        assert!(!parked(&app, copy), "the woken scene unparks its copy");
        assert!(!parked(&app, item), "…and its item");
    }

    /// The UV and tint lane, and what a pane's animate does.
    fn init_lane(app: &mut App) {
        benilla_world::rig_anim::place_plugin(app);
        app.init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::doodad_anim::TintAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
    }

    /// The stock pet frame binds `"partypetN"` (`PartyFrameTemplates.xml`, `UnitFrame_Initialize`),
    /// and `SetPortraitTexture` draws only a token a slot bakes.
    /// A closed tabard pane hands its booth no unit, so no tabard rig is built while the designer
    /// is closed; an open pane still builds its rig.
    #[test]
    fn a_closed_tabard_pane_builds_no_tabard_rig() {
        let build = |open: bool| -> App {
            let mut app = App::new();
            let layer = RenderLayers::layer(TABARD_LAYER);
            let root = app
                .world_mut()
                .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
                .id();
            let mut booths = Booths::default();
            booths.0.insert(
                TABARD_SLOT.to_string(),
                Booth::new(layer, root, BoothTarget::Frame),
            );
            app.insert_resource(booths);
            app.insert_resource(PortraitImages::default());
            app.insert_resource(BoothLight::default());
            app.insert_resource(TabardBooth::default());
            app.insert_resource(benilla_world::rig_palette::RigPalettes::default());
            app.insert_resource(Assets::<WowModelMaterial>::default());
            init_lane(&mut app);
            let mut panes = BoothPanes::default();
            if open {
                panes.0.insert(TABARD_SLOT.to_string(), 1.0);
            }
            app.insert_resource(panes);
            app.insert_resource(GxAspect::default());
            let unit = app
                .world_mut()
                .spawn((
                    benilla_session::net::SelfPlayer,
                    NetEntity {
                        kind: benilla_protocol::EntityKind::Player,
                        display_id: None,
                        scale: 1.0,
                    },
                ))
                .id();
            app.world_mut().spawn((
                PortraitPart {
                    static_mesh: Handle::default(),
                    material: Handle::default(),
                },
                ChildOf(unit),
            ));
            app.add_systems(Update, sync_tabard_pane);
            app
        };
        let mut closed = build(false);
        closed.update();
        let booths = closed.world().resource::<Booths>();
        let tabard = booths.0.get(TABARD_SLOT).expect("the tabard booth exists");
        assert!(tabard.snap.is_none(), "closed pane builds no tabard rig");
        assert!(
            closed
                .world()
                .get::<Children>(tabard.root)
                .is_none_or(|c| c.is_empty()),
            "closed pane spawns no tabard parts"
        );

        let mut open = build(true);
        open.update();
        let booths = open.world().resource::<Booths>();
        let tabard = booths.0.get(TABARD_SLOT).expect("the tabard booth exists");
        assert!(tabard.snap.is_some(), "an open pane builds its tabard rig");
    }

    #[test]
    fn every_party_pet_token_has_a_portrait_slot() {
        for token in crate::windows::party::PARTY_PET_TOKENS {
            assert!(SLOTS.contains(&token), "{token} has no slot");
        }
    }

    /// The stock player frame's vehicle art (`PlayerFrame.lua`) and the focus frame bind these
    /// (#1318), and `SetPortraitTexture` draws only a token a slot bakes.
    #[test]
    fn the_vehicle_and_the_focus_have_portrait_slots() {
        for token in ["vehicle", "focus"] {
            assert!(SLOTS.contains(&token), "{token} has no slot");
        }
    }

    /// The vehicle's and the focus's portrait: the held unit's bake; for a unit not held, a named
    /// player's race and sex stand-in under its guid and blank for a creature, as `0x61152f`; and
    /// nothing while undrawn, unseated, unfocused or focused on nobody.
    #[test]
    fn a_drawn_vehicle_or_focus_bakes_its_unit_else_the_unheld_stand_in() {
        const CART: u64 = 0xF150_0000_0000_0007;
        const FAR: u64 = 0x0000_0000_0000_0042;
        let mut world = World::new();
        let held = world.spawn_empty().id();
        let index = |g: u64| (g == CART).then_some(held);
        let mut names = crate::units::names::NameCache::default();
        names.insert_player(FAR, "Brisca".into(), Some((10, 2, 1)));
        let group = crate::windows::party::GroupState::default();
        let subject = |drawn, guid| drawn_unit_subject(drawn, guid, index, &names, &group);
        assert_eq!(subject(true, Some(CART)), (Some(held), None, None));
        assert_eq!(subject(true, Some(CART + 1)), (None, None, None));
        assert_eq!(
            subject(true, Some(FAR)),
            (
                None,
                Some(FAR),
                Some("Interface\\CharacterFrame\\TemporaryPortrait-Female-BloodElf.blp".into())
            )
        );
        assert_eq!(subject(false, Some(CART)), (None, None, None));
        assert_eq!(subject(true, None), (None, None, None));
        assert_eq!(subject(true, Some(0)), (None, None, None));
        assert_eq!(
            subject(true, Some(benilla_ui::script::focus::NOBODY)),
            (None, None, None)
        );
    }

    /// The party pet's portrait, by what the client holds: the pet's own model while it is held,
    /// the roster pet's stand-in while only its owner's record names it, blank with no record, and
    /// nothing while the UI is not drawing the slot.
    #[test]
    fn a_party_pets_portrait_is_its_bake_else_the_roster_pets_stand_in() {
        use benilla_protocol::messages::{
            member_status, GroupMemberEntry, ObjectFields, PartyMemberStatsInfo,
        };
        const MEMBER: u64 = 0x1001;
        const PET: u64 = 0xF140_0000_0000_0001;
        let mut world = World::new();
        let held = world.spawn_empty().id();
        let summon = |guid: u64| {
            benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_SUMMON, guid as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                    (guid >> 32) as u32,
                ),
            ]))
        };
        let group = |status: u8| {
            let mut g = crate::windows::party::GroupState::default();
            g.apply_list(
                0,
                0,
                vec![GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: MEMBER,
                    status,
                    flags: 0,
                    roles: 0,
                }],
                MEMBER,
                None,
                None,
            );
            g.stats.insert(
                MEMBER,
                PartyMemberStatsInfo {
                    status: Some(status.into()),
                    pet_guid: Some(PET),
                    ..Default::default()
                },
            );
            g
        };
        let subject = |g: &crate::windows::party::GroupState,
                       drawn: bool,
                       pet_held: bool,
                       owner: Option<&benilla_session::net::ObjectStore>| {
            party_pet_subject(
                g,
                "partypet1",
                drawn,
                |guid| (pet_held && guid == PET).then_some(held),
                |guid| owner.filter(|_| guid == MEMBER),
            )
        };
        let online = group(member_status::ONLINE);
        let stand_in = Some(pet_temporary_portrait());
        assert!(stand_in
            .as_deref()
            .is_some_and(|f| f.ends_with("TemporaryPortrait-Pet.blp")));

        assert_eq!(
            subject(&online, false, true, None),
            (None, None),
            "not drawn"
        );
        assert_eq!(
            subject(&online, true, true, None),
            (Some(held), None),
            "held"
        );
        assert_eq!(
            subject(&online, true, false, None),
            (None, stand_in.clone()),
            "the record"
        );
        // A held owner names its pet off its descriptor, whatever the record holds.
        let owner = summon(PET);
        assert_eq!(
            subject(&online, true, false, Some(&owner)),
            (None, stand_in)
        );
        let mut no_record = group(member_status::ONLINE);
        no_record.stats.clear();
        assert_eq!(
            subject(&no_record, true, false, Some(&owner)),
            (None, None),
            "a pet with no record is blank"
        );
        let offline = group(member_status::OFFLINE);
        assert_eq!(
            subject(&offline, true, true, None),
            (None, None),
            "an offline owner's pet"
        );
        assert_eq!(
            party_pet_subject(&online, "partypet2", true, |_| Some(held), |_| None),
            (None, None),
            "a slot with no member"
        );
    }

    #[test]
    fn the_bake_cache_replaces_in_place_and_evicts_oldest_first() {
        let mut bakes = PortraitBakes::default();
        let mut images = Assets::<Image>::default();
        let face = |images: &mut Assets<Image>| images.add(new_target_image(1));

        let faces: Vec<Handle<Image>> =
            (0..PortraitBakes::CAP).map(|_| face(&mut images)).collect();
        for (i, f) in faces.iter().enumerate() {
            bakes.store(i as u64 + 1, f.clone());
        }
        // A replace does not move up the queue (the reference re-stores `+0x24`).
        let rebaked = face(&mut images);
        bakes.store(1, rebaked.clone());
        assert_eq!(bakes.get(1), Some(rebaked));
        assert_eq!(
            bakes.order.len(),
            PortraitBakes::CAP,
            "a replace is not an insert"
        );

        let newcomer = face(&mut images);
        bakes.store(99, newcomer.clone());
        assert_eq!(bakes.get(1), None, "the oldest face went");
        assert_eq!(bakes.get(2), Some(faces[1].clone()), "and only the oldest");
        assert_eq!(bakes.get(99), Some(newcomer));
        assert_eq!(bakes.faces.len(), PortraitBakes::CAP);
    }

    fn body_part() -> PortraitPart {
        PortraitPart {
            static_mesh: Handle::default(),
            material: Handle::default(),
        }
    }

    fn card(seat: PortraitSeat) -> PortraitBillboard {
        card_at(seat, Some(SHOULDER))
    }

    fn card_at(seat: PortraitSeat, attach: Option<u16>) -> PortraitBillboard {
        PortraitBillboard {
            mesh: Handle::default(),
            material: Handle::default(),
            seat,
            attach,
        }
    }

    /// A worn attach id the reset keeps (the right pauldron).
    const SHOULDER: u16 = 5;

    fn rider() -> PortraitRider {
        rider_at(SHOULDER)
    }

    fn rider_at(attach: u16) -> PortraitRider {
        PortraitRider {
            static_mesh: Handle::default(),
            material: Handle::default(),
            attach: Some(attach),
        }
    }

    fn effects(bone: u16, offset: Vec3, count: usize) -> PortraitEffects {
        effects_at(bone, offset, count, SHOULDER)
    }

    fn effects_at(bone: u16, offset: Vec3, count: usize, attach: u16) -> PortraitEffects {
        PortraitEffects {
            bone,
            offset,
            attach: Some(attach),
            emitters: count,
        }
    }

    #[derive(Resource, Default)]
    struct Collected {
        parts: usize,
        riders: usize,
        billboards: Vec<PortraitSeat>,
        effects: Vec<(u16, usize)>,
        grip: [bool; 2],
    }

    fn walk(app: &mut App, unit: Entity) -> Collected {
        app.init_resource::<Collected>();
        app.insert_resource(Unit(unit));
        app.add_systems(
            Update,
            |unit: Res<Unit>, look: DressedLook, mut out: ResMut<Collected>| {
                let (parts, riders, billboards, effects) = look.collect(unit.0);
                *out = Collected {
                    parts: parts.len(),
                    riders: riders.len(),
                    billboards: billboards.iter().map(|b| b.seat).collect(),
                    effects: effects.iter().map(|e| (e.bone, e.emitters)).collect(),
                    grip: hand_grip(&riders, &billboards, &effects),
                };
            },
        );
        app.update();
        std::mem::take(app.world_mut().resource_mut::<Collected>().as_mut())
    }

    #[derive(Resource)]
    struct Unit(Entity);

    #[test]
    fn a_mounts_own_glow_card_prunes_but_the_riders_gear_does_not() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let unit = app.world_mut().spawn(body_part()).id();
        app.world_mut()
            .spawn((card(PortraitSeat::Body), ChildOf(unit)));
        let mount = app
            .world_mut()
            .spawn((
                body_part(),
                crate::units::entities::mount::MountBody { host: unit },
                ChildOf(unit),
            ))
            .id();
        app.world_mut()
            .spawn((card(PortraitSeat::Body), ChildOf(mount)));
        // The seated rider's gear, re-rooted under the mount.
        let seat = app.world_mut().spawn(ChildOf(mount)).id();
        app.world_mut().spawn((rider(), ChildOf(seat)));
        app.world_mut()
            .spawn((card(PortraitSeat::Rider), ChildOf(seat)));
        app.world_mut()
            .spawn((effects(4, Vec3::new(0.21, 1.42, 0.06), 2), ChildOf(seat)));

        let got = walk(&mut app, unit);
        assert_eq!(got.parts, 1, "the character's body, never the mount's");
        assert_eq!(
            got.riders, 1,
            "the rider's shoulder survives the mount subtree"
        );
        let (body, rider): (Vec<PortraitSeat>, Vec<PortraitSeat>) = got
            .billboards
            .iter()
            .partition(|s| **s == PortraitSeat::Body);
        assert_eq!(
            body.len(),
            1,
            "the character's eye-glow, not the mount's lantern"
        );
        assert_eq!(
            rider,
            vec![PortraitSeat::Rider],
            "the item's card survives the mount subtree, like the rider it belongs to",
        );
        assert_eq!(
            got.effects,
            vec![(4, 2)],
            "an item's emitters are never pruned"
        );
    }

    fn mesh(n: u64) -> Handle<Mesh> {
        Handle::Uuid(
            bevy::asset::uuid::Uuid::from_u128(0xb324_0000 | u128::from(n)),
            std::marker::PhantomData,
        )
    }
    fn mat(n: u64) -> Handle<WowModelMaterial> {
        Handle::Uuid(
            bevy::asset::uuid::Uuid::from_u128(0xb324_1000 | u128::from(n)),
            std::marker::PhantomData,
        )
    }

    fn geom_rider(attach: u16, n: u64) -> PortraitRider {
        PortraitRider {
            static_mesh: mesh(n),
            material: mat(n),
            attach: Some(attach),
        }
    }

    fn dress_of(held: [Option<(u32, ItemModelKind, i32)>; 3]) -> crate::units::entities::DressKey {
        crate::units::entities::DressKey {
            display_id: Some(57),
            held,
            held_ready: true,
        }
    }

    fn hunter() -> crate::units::entities::DressKey {
        dress_of([None, None, Some((3026, ItemModelKind::Weapon, 0))])
    }

    fn key(
        riders: &[PortraitRider],
        dress: crate::units::entities::DressKey,
        rev: u32,
        show: u32,
    ) -> SnapKey {
        let body = [body_part()];
        let body: Vec<&PortraitPart> = body.iter().collect();
        let riders: Vec<&PortraitRider> = riders.iter().collect();
        SnapKey::build(
            Entity::PLACEHOLDER,
            &body,
            &riders,
            &[],
            &[],
            Some(dress),
            rev,
            show,
            1.0,
        )
    }

    /// The combat auto-draw is a snap (`bInstant != 0`), reaching `UNIT_MODEL_CHANGED` only through
    /// the enchant-gated path.
    #[test]
    fn drawing_a_bow_in_combat_does_not_re_snapshot_the_pane() {
        use crate::units::entities::attach_id::HAND_LEFT;
        let bow = [geom_rider(HAND_LEFT, 1)];
        let stowed = key(&[], hunter(), 0, 1);
        let drawn = key(&bow, hunter(), 0, 1);
        assert!(
            stowed == drawn,
            "the world drew the bow; the widget's duplicate must not notice"
        );

        // The control: the mirrored-geometry key does move on the draw.
        let body = [body_part()];
        let body: Vec<&PortraitPart> = body.iter().collect();
        let bow: Vec<&PortraitRider> = bow.iter().collect();
        assert!(
            LookKey::build(&body, &[], &[], &[]) != LookKey::build(&body, &bow, &[], &[]),
            "the mirrored-geometry key moved on the draw — which is the bug"
        );
    }

    #[test]
    fn stowing_a_sword_does_not_re_snapshot_the_pane() {
        use crate::units::entities::attach_id::{HAND_RIGHT, HIP_MAIN};
        let sword = dress_of([Some((1234, ItemModelKind::Weapon, 0)), None, None]);
        let drawn = key(&[geom_rider(HAND_RIGHT, 7)], sword, 0, 1);
        let hipped = key(&[geom_rider(HIP_MAIN, 7)], sword, 0, 1);
        assert!(drawn == hipped);
    }

    /// `ToggleSheath` passes `bInstant = 0`, and the ceremony's keyframe marks the unit.
    #[test]
    fn the_manual_sheath_ceremony_re_snapshots_the_pane() {
        use crate::units::entities::attach_id::HAND_LEFT;
        let before = key(&[], hunter(), 0, 1);
        let after = key(&[geom_rider(HAND_LEFT, 1)], hunter(), 1, 1);
        assert!(
            before != after,
            "the ceremony's own keyframe is a model event"
        );
    }

    /// The show override, not a Lua event.
    #[test]
    fn showing_the_pane_re_snapshots_it() {
        use crate::units::entities::attach_id::HAND_LEFT;
        let open_stowed = key(&[], hunter(), 0, 1);
        let reopened_drawn = key(&[geom_rider(HAND_LEFT, 1)], hunter(), 0, 2);
        assert!(open_stowed != reopened_drawn);
    }

    /// Equipping marks the unit.
    #[test]
    fn equipping_a_stowed_weapon_still_re_snapshots_the_pane() {
        let empty = key(&[], dress_of([None, None, None]), 0, 1);
        let armed = key(&[], hunter(), 0, 1);
        assert!(
            empty != armed,
            "the dress moved even though nothing is drawn"
        );
    }

    #[test]
    fn a_helm_arriving_re_snapshots_the_pane() {
        use crate::units::entities::attach_id::HELM;
        let bare = key(&[], hunter(), 0, 1);
        let helmed = key(&[geom_rider(HELM, 9)], hunter(), 0, 1);
        assert!(bare != helmed);
    }

    /// The reference detaches the nocked arrow (`0x23`) and keeps the hand points.
    #[test]
    fn the_nocked_arrow_never_reaches_a_booth_but_the_bow_in_hand_does() {
        use crate::units::entities::attach_id::{HAND_ARROW, HAND_LEFT};
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let unit = app.world_mut().spawn(body_part()).id();
        app.world_mut().spawn((rider_at(HAND_LEFT), ChildOf(unit)));
        app.world_mut().spawn((rider_at(HAND_ARROW), ChildOf(unit)));

        let got = walk(&mut app, unit);
        assert_eq!(
            got.riders, 1,
            "the arrow is detached from the duplicate; the bow is not"
        );
        assert_eq!(
            got.grip,
            [false, true],
            "a bow at HandLeft closes the LEFT hand (the reference's occupancy probe), \
             and nothing closes the right"
        );
    }

    #[test]
    fn the_attach_reset_cuts_the_transient_family_and_keeps_equipment() {
        for kept in [
            0, 1, 2, // the forearm and the two hands
            3, 4, 5, 6, 7, 8, 9, 10, // elbows, shoulders, knees, hips
            0xb, 0xd, 0xe, // helm and the two shoulder flaps
            0x1a, 0x1b, 0x1c, // sheath main/off, sheath shield (also the worn quiver, 0x1a)
            0x1e, 0x1f, 0x20, 0x21, // the large-weapon and hip-weapon sheath pairs
            0x24, 0x25, 0x27, // the bullet, the omni spell hand, and past the cut ids
        ] {
            assert!(
                !attach_reset(Some(kept)),
                "the reference keeps attach {kept:#x}"
            );
        }
        for cut in [
            0xf, 0x10, 0x11, 0x12, 0x1d, 0x13, 0x14, 0x26, 0x15, 0x16, 0x17, 0x18, 0x19, 0x22,
            0x23, 0xc,
        ] {
            assert!(
                attach_reset(Some(cut)),
                "the reference detaches attach {cut:#x}"
            );
        }
        assert!(
            !attach_reset(None),
            "the host model's OWN batches sit in no attachment node — the reset walks the \
             attachment list and cannot reach them"
        );
    }

    /// The copy's strip (`0x4eaf70`) detaches what hangs at the back (12) and at the directed
    /// spell hand (38) too, before the pane closes a hand or the portrait bakes: a frame shows
    /// neither, while a sheathed weapon (26) and the hand's item stay.
    #[test]
    fn a_frames_copy_drops_what_hangs_at_the_back_and_the_directed_spell_hand() {
        use crate::units::entities::attach_id::HAND_RIGHT;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let unit = app.world_mut().spawn(body_part()).id();
        for at in [0xc, 0x26, 0x1a, HAND_RIGHT] {
            app.world_mut().spawn((rider_at(at), ChildOf(unit)));
        }
        let rider_card = PortraitSeat::Rider;
        app.world_mut()
            .spawn((card_at(rider_card, Some(0x26)), ChildOf(unit)));
        app.world_mut()
            .spawn((effects_at(4, Vec3::ZERO, 1, 0xc), ChildOf(unit)));

        let got = walk(&mut app, unit);
        assert_eq!(
            got.riders, 2,
            "the sheathed weapon and the hand's item stay"
        );
        assert!(got.billboards.is_empty(), "the spell hand's card goes");
        assert!(got.effects.is_empty(), "the back's effects go");
        assert_eq!(got.grip, [true, false]);
    }

    /// The reference closes hands on ids `1`/`2` alone.
    #[test]
    fn a_shield_on_the_forearm_closes_no_hand() {
        use crate::units::entities::attach_id::{HAND_RIGHT, SHIELD};
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let unit = app.world_mut().spawn(body_part()).id();
        app.world_mut().spawn((rider_at(SHIELD), ChildOf(unit)));
        app.world_mut().spawn((rider_at(HAND_RIGHT), ChildOf(unit)));

        assert_eq!(
            walk(&mut app, unit).grip,
            [true, false],
            "the sword's hand closes, the shield's does not"
        );
    }

    /// The reference probes the attachment node, which every lane hangs from.
    #[test]
    fn a_meshless_held_item_still_closes_its_hand() {
        use crate::units::entities::attach_id::{HAND_LEFT, HAND_RIGHT};
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let unit = app.world_mut().spawn(body_part()).id();
        app.world_mut().spawn((
            card_at(PortraitSeat::Rider, Some(HAND_RIGHT)),
            ChildOf(unit),
        ));
        app.world_mut()
            .spawn((effects_at(4, Vec3::ZERO, 1, HAND_LEFT), ChildOf(unit)));

        assert_eq!(walk(&mut app, unit).grip, [true, true]);
    }

    #[test]
    fn a_glow_arriving_after_its_item_still_changes_the_bake_key() {
        let parts = [body_part()];
        let riders = [rider()];
        let parts: Vec<&PortraitPart> = parts.iter().collect();
        let riders: Vec<&PortraitRider> = riders.iter().collect();

        let before = LookKey::build(&parts, &riders, &[], &[]);
        let glow = effects(4, Vec3::new(0.21, 1.42, 0.06), 1);
        let after = LookKey::build(&parts, &riders, &[], &[&glow]);
        assert!(before != after, "the glow's arrival is a content edge");

        // Two glow slots on one weapon differ by the seat alone.
        let moved = effects(4, Vec3::new(0.21, 1.55, 0.06), 1);
        assert!(
            LookKey::build(&parts, &riders, &[], &[&moved]) != after,
            "the seat is part of the key",
        );
        assert!(LookKey::build(&parts, &riders, &[], &[&glow]) == after);
    }

    /// A target the object manager does not hold, a group member or pet selected by guid alone,
    /// draws as `SetPortraitTexture` draws any unheld guid (`0x61152f`): a player off its name
    /// record (the bake key, then the race and sex stand-in), blank with no record; a pet off its
    /// owner's record, the pet stand-in; a stranger's creature guid, blank.
    #[test]
    fn an_unheld_target_draws_its_record_stand_in() {
        use benilla_protocol::messages::{member_status, GroupMemberEntry, PartyMemberStatsInfo};
        const MEMBER: u64 = 0x1001;
        const PET: u64 = 0xF140_0000_0000_0001;
        const MOB: u64 = 0xF130_0000_0000_0002;
        let mut names = crate::units::names::NameCache::default();
        let mut group = crate::windows::party::GroupState::default();
        group.apply_list(
            0,
            0,
            vec![GroupMemberEntry {
                name: "Brisca".into(),
                guid: MEMBER,
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            }],
            MEMBER,
            None,
            None,
        );
        group.stats.insert(
            MEMBER,
            PartyMemberStatsInfo {
                status: Some(member_status::ONLINE.into()),
                pet_guid: Some(PET),
                ..Default::default()
            },
        );
        assert_eq!(
            unheld_subject(MEMBER, &names, &group),
            (None, None),
            "no record"
        );
        names.insert_player(MEMBER, "Brisca".into(), Some((10, 2, 1)));
        assert_eq!(
            unheld_subject(MEMBER, &names, &group),
            (
                Some(MEMBER),
                Some("Interface\\CharacterFrame\\TemporaryPortrait-Female-BloodElf.blp".into())
            )
        );
        assert_eq!(
            unheld_subject(PET, &names, &group),
            (None, Some(pet_temporary_portrait()))
        );
        assert_eq!(unheld_subject(MOB, &names, &group), (None, None));
    }

    /// The stand-in's player arm.
    #[test]
    fn the_stand_in_names_the_sex_and_race_and_falls_back_without_them() {
        assert_eq!(
            player_temporary_portrait(Some(4), Some(1)),
            "Interface\\CharacterFrame\\TemporaryPortrait-Female-NightElf.blp",
        );
        assert_eq!(
            player_temporary_portrait(Some(6), Some(0)),
            "Interface\\CharacterFrame\\TemporaryPortrait-Male-Tauren.blp",
        );
        assert_eq!(
            player_temporary_portrait(Some(11), Some(0)),
            "Interface\\CharacterFrame\\TemporaryPortrait-Male-Draenei.blp",
        );
        // The plain file, as the reference's `%s-%s` format degenerates.
        assert_eq!(
            player_temporary_portrait(None, None),
            "Interface\\CharacterFrame\\TemporaryPortrait.blp",
        );
        assert_eq!(
            player_temporary_portrait(Some(9), Some(1)),
            "Interface\\CharacterFrame\\TemporaryPortrait.blp",
        );
    }

    /// A not-yet-built variant draws nothing, so a still committed then keeps the hole.
    #[test]
    fn a_bake_holds_its_camera_awake_while_pipelines_are_still_building() {
        assert_eq!(pipe_settle(true, true, 0.0), PipeSettle::Hold);
        assert_eq!(pipe_settle(true, false, 0.0), PipeSettle::Hold);
    }

    #[test]
    fn an_idle_reading_before_the_settle_window_drains_decides_nothing() {
        assert_eq!(pipe_settle(false, false, 0.0), PipeSettle::Idle);
        assert_eq!(pipe_settle(false, true, 0.0), PipeSettle::Spend);
    }

    #[test]
    fn the_settle_is_bounded_even_while_the_cache_keeps_filling() {
        assert_eq!(
            pipe_settle(true, false, PIPELINE_SETTLING_SECS + 0.1),
            PipeSettle::Expired,
        );
        assert_eq!(
            pipe_settle(true, true, PIPELINE_SETTLING_SECS + 0.1),
            PipeSettle::Expired,
        );
    }

    /// The round portrait's bake copies its unit into its scene (`0x6196d8`) as a still, armed at
    /// rate 0 (`0x61982c`), where the old booth mirrored the unit's parts. The camera takes the
    /// copy's framing as the copy is built, so the still before it is never drawn through it.
    #[test]
    fn a_portrait_bakes_a_still_copy_of_its_unit() {
        use crate::units::entities::frame_scene::{FrameBody, FrameClock};
        let token = "player";
        let i = SLOTS.iter().position(|s| *s == token).unwrap();
        let layer = RenderLayers::layer(PORTRAIT_LAYER_BASE + i);
        let mut app = App::new();
        let root = app
            .world_mut()
            .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
            .id();
        let mut booths = Booths::default();
        booths.0.insert(
            token.to_string(),
            Booth::new(layer, root, BoothTarget::Image(Handle::default())),
        );
        app.insert_resource(booths)
            .init_resource::<PortraitImages>()
            .init_resource::<PortraitBakes>()
            .init_resource::<Selection>()
            .init_resource::<crate::windows::party::GroupState>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<crate::units::names::NameCache>()
            .init_resource::<BoothPanes>()
            .init_resource::<Assets<Image>>()
            .init_resource::<crate::windows::session::InteractTarget>()
            .init_resource::<Assets<WowModelMaterial>>();
        let unit = app
            .world_mut()
            .spawn((
                benilla_session::net::SelfPlayer,
                NetEntity {
                    kind: benilla_protocol::EntityKind::Player,
                    display_id: None,
                    scale: 1.0,
                },
            ))
            .id();
        app.world_mut().spawn((body_part(), ChildOf(unit)));
        let cam = app
            .world_mut()
            .spawn((
                BoothCam(token.to_string()),
                Transform::IDENTITY,
                Projection::default(),
                GlobalTransform::IDENTITY,
                Camera::default(),
                bevy::camera::primitives::Frustum::default(),
            ))
            .id();
        let framed = |app: &App| *app.world().get::<Transform>(cam).unwrap() != Transform::IDENTITY;
        app.add_systems(Update, sync_portraits);
        app.update();
        assert!(!framed(&app), "not built yet");
        let world = app.world();
        let kids: Vec<Entity> = world
            .get::<Children>(root)
            .expect("the bake's stage")
            .iter()
            .collect();
        assert_eq!(kids.len(), 1, "one copy, no mirror");
        let body = world.get::<FrameBody>(kids[0]).expect("a frame's copy");
        assert_eq!(body.source, Some(unit));
        assert_eq!(world.get::<FrameClock>(kids[0]), Some(&FrameClock::Still));
        app.world_mut()
            .entity_mut(kids[0])
            .insert(crate::units::entities::VisualAttached);
        app.update();
        assert!(framed(&app), "framed as it is built");
    }

    /// A live pane copies its unit into its scene (`PlayerModel:SetUnit`, `0x5975e0`): one copy of
    /// the unit under the stage, on the pane's clock (`0x59768f`), where the old booth mirrored
    /// the unit's parts. A new model takes a fresh copy, and the old one stands until that is built,
    /// then goes in the same frame with its cards: 12340 sets a loaded copy (`0x597616`-`0x597620`)
    /// and frees the old one in one call (`0x9600fb`), so its pane is never drawn empty between two.
    /// A copy replaced before it was built goes at once. A closed pane leaves no copy behind, and a
    /// reopened one copies anew.
    #[test]
    fn a_pane_copies_its_unit_into_its_scene_and_leaves_no_copy_behind() {
        use crate::units::entities::frame_scene::{FrameBody, FrameClock};
        let mut app = App::new();
        let layer = RenderLayers::layer(TABARD_LAYER);
        let root = app
            .world_mut()
            .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
            .id();
        let mut booths = Booths::default();
        booths.0.insert(
            TABARD_SLOT.to_string(),
            Booth::new(layer.clone(), root, BoothTarget::Frame),
        );
        app.insert_resource(booths);
        app.insert_resource(PortraitImages::default());
        app.insert_resource(BoothLight::default());
        app.insert_resource(TabardBooth::default());
        app.insert_resource(benilla_world::rig_palette::RigPalettes::default());
        app.insert_resource(Assets::<WowModelMaterial>::default());
        init_lane(&mut app);
        app.insert_resource(GxAspect::default());
        app.insert_resource(Creatures::with_effects([
            (1130, Vec::new(), Vec::new()),
            (49, Vec::new(), Vec::new()),
        ]));
        let mut panes = BoothPanes::default();
        panes.0.insert(TABARD_SLOT.to_string(), 1.0);
        app.insert_resource(panes);
        let net = |display: u32| NetEntity {
            kind: benilla_protocol::EntityKind::Player,
            display_id: Some(display),
            scale: 1.0,
        };
        let unit = app
            .world_mut()
            .spawn((benilla_session::net::SelfPlayer, net(1130)))
            .id();
        app.world_mut().spawn((
            PortraitPart {
                static_mesh: Handle::default(),
                material: Handle::default(),
            },
            ChildOf(unit),
        ));
        app.add_systems(Update, sync_tabard_pane);
        // The stage's children: each copy's display and clock.
        let copies = |app: &App| -> Vec<(Entity, Option<u32>, FrameClock)> {
            let world = app.world();
            world
                .get::<Children>(root)
                .map(|c| c.iter().collect::<Vec<_>>())
                .unwrap_or_default()
                .into_iter()
                .map(|e| {
                    let body = world.get::<FrameBody>(e).expect("only a copy stands there");
                    assert_eq!(body.source, Some(unit), "a copy of the pane's unit");
                    (e, body.net.display_id, *world.get::<FrameClock>(e).unwrap())
                })
                .collect()
        };
        let build = |app: &mut App, e: Entity| {
            app.world_mut()
                .entity_mut(e)
                .insert(crate::units::entities::VisualAttached);
        };
        app.update();
        let first = copies(&app);
        assert_eq!(first.len(), 1, "one copy");
        assert_eq!((first[0].1, first[0].2), (Some(1130), FrameClock::Live));
        build(&mut app, first[0].0);
        app.update();
        assert_eq!(copies(&app).len(), 1, "a settled pane copies nothing more");

        // A card of the first copy's, a root that follows it.
        let card = app
            .world_mut()
            .spawn((
                benilla_world::billboard::BillboardCard::frame_following(
                    benilla_formats::BillboardKind::Spherical,
                    Vec3::ZERO,
                    first[0].0,
                ),
                benilla_world::scene_list::FrameSceneMember,
            ))
            .id();
        // Another model takes the unit, as a morph does, and another before that one is built.
        let mut fresh = first[0].0;
        for (display, rev) in [(1130, 1), (49, 2)] {
            app.world_mut()
                .entity_mut(unit)
                .insert((net(display), ModelRevision(rev)));
            app.update();
            let now = copies(&app);
            assert_eq!(now.len(), 2, "the last built copy and the one to build");
            assert_eq!(now[0].0, first[0].0, "the built one stands");
            assert_eq!(now[1].1, Some(display), "a copy of the new model");
            assert_ne!(now[1].0, fresh);
            fresh = now[1].0;
        }
        assert!(app.world().get_entity(card).is_ok());
        build(&mut app, fresh);
        app.update();
        let after: Vec<_> = copies(&app).into_iter().map(|c| c.0).collect();
        assert_eq!(
            after,
            vec![fresh],
            "the old copy goes as the new one is built"
        );
        assert!(
            app.world().get_entity(card).is_err(),
            "…and its card with it"
        );

        // A closed pane leaves no copy; a reopened one copies anew.
        app.world_mut().resource_mut::<BoothPanes>().0.clear();
        app.update();
        assert!(copies(&app).is_empty(), "a closed pane holds no copy");
        app.world_mut()
            .resource_mut::<BoothPanes>()
            .0
            .insert(TABARD_SLOT.to_string(), 1.0);
        app.update();
        let reopened = copies(&app);
        assert_eq!(reopened.len(), 1);
        assert_ne!(reopened[0].0, fresh, "a fresh copy");
    }

    /// An app with the stable's and the companion's booths, displays 31 and 32 built, and
    /// [`sync_creature_panes`]; the stable pane shown when `shown`.
    fn creature_panes(shown: bool) -> (App, Entity) {
        let mut app = App::new();
        let mut booths = Booths::default();
        let mut root = Entity::PLACEHOLDER;
        for (slot, layer) in [
            (STABLE_SLOT, STABLE_LAYER),
            (COMPANION_SLOT, COMPANION_LAYER),
        ] {
            let layer = RenderLayers::layer(layer);
            let r = app
                .world_mut()
                .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
                .id();
            if slot == STABLE_SLOT {
                root = r;
            }
            booths
                .0
                .insert(slot.to_string(), Booth::new(layer, r, BoothTarget::Frame));
        }
        app.insert_resource(booths)
            .init_resource::<PortraitImages>()
            .init_resource::<StableBooth>()
            .init_resource::<CompanionBooth>()
            .init_resource::<GxAspect>()
            .insert_resource(Creatures::with_effects([
                (31, Vec::new(), Vec::new()),
                (32, Vec::new(), Vec::new()),
            ]));
        let mut panes = BoothPanes::default();
        if shown {
            panes.0.insert(STABLE_SLOT.to_string(), 1.0);
        }
        app.insert_resource(panes);
        init_lane(&mut app);
        app.add_systems(Update, sync_creature_panes);
        (app, root)
    }

    /// What stands on a stage: each unit, its display and how it is dressed.
    fn stage(
        app: &App,
        root: Entity,
    ) -> Vec<(
        Entity,
        Option<u32>,
        crate::units::entities::frame_scene::CreatureDress,
    )> {
        let world = app.world();
        world
            .get::<Children>(root)
            .map(|c| c.iter().collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .map(|e| {
                let body = world
                    .get::<crate::units::entities::frame_scene::FrameBody>(e)
                    .expect("only a frame unit stands there");
                assert_eq!(body.source, None, "built from the display, no world unit");
                let dress = *world
                    .get::<crate::units::entities::frame_scene::CreatureDress>(e)
                    .expect("a creature's dress");
                (e, body.net.display_id, dress)
            })
            .collect()
    }

    fn set_stable(app: &mut App, display: u32, call: u32) {
        let mut b = app.world_mut().resource_mut::<StableBooth>();
        b.display_id = Some(display);
        b.call = call;
    }

    /// `SetCreature` builds a new model of the record's display on every call (`0x597700`: a
    /// fresh `0x81f8f0` at `0x597772`, no reuse by display), the same creature again too, and
    /// sets it unloaded (`0x9600e0` at `0x597794`, no load wait), so the old one is released at
    /// once (`0x9600fb`), built or not, where a unit's copy waits for the new one to build. The
    /// pane dresses it as a `<PlayerModel>` does, by its skins alone, and builds it in its own
    /// scene, not the world's.
    #[test]
    fn each_set_creature_call_builds_a_new_model() {
        use crate::units::entities::frame_scene::CreatureDress;
        let (mut app, root) = creature_panes(true);
        set_stable(&mut app, 31, 1);
        app.update();
        let first = stage(&app, root);
        assert_eq!(first.len(), 1);
        assert_eq!((first[0].1, first[0].2), (Some(31), CreatureDress::Skins));
        assert!(!app.world().entity(first[0].0).contains::<NetEntity>());
        app.update();
        assert_eq!(
            stage(&app, root)[0].0,
            first[0].0,
            "no call, the same model"
        );

        // Built, as the dressing pass marks it: still the old one goes at once.
        app.world_mut()
            .entity_mut(first[0].0)
            .insert(crate::units::entities::VisualAttached);
        app.update();
        set_stable(&mut app, 31, 2);
        app.update();
        let again = stage(&app, root);
        assert_eq!(again.len(), 1, "the built model went at once");
        assert_ne!(
            again[0].0, first[0].0,
            "the same creature set again is a new model"
        );
        assert_eq!(again[0].1, Some(31));

        set_stable(&mut app, 32, 3);
        app.update();
        let other = stage(&app, root);
        assert_eq!((other.len(), other[0].1), (1, Some(32)));

        app.world_mut().resource_mut::<StableBooth>().display_id = None;
        app.update();
        assert!(stage(&app, root).is_empty(), "no creature, an empty stage");
    }

    /// A creature pane's unit is dressed as its booth's pane kind dresses one (`0x597700` hands the
    /// model to the frame's `SetModel`, `0x597794`): by its skins alone for a `<PlayerModel>`, by
    /// its extra row too for a `<DressUpModel>` such as the companion page's.
    #[test]
    fn a_creature_panes_unit_takes_the_dress_of_its_panes_kind() {
        use crate::units::entities::frame_scene::CreatureDress;
        let (mut app, root) = creature_panes(true);
        set_stable(&mut app, 31, 1);
        app.update();
        assert_eq!(stage(&app, root)[0].2, CreatureDress::Skins);
        app.world_mut().resource_mut::<StableBooth>().dress = CreatureDress::Extra;
        set_stable(&mut app, 31, 2);
        app.update();
        let staged = stage(&app, root);
        assert_eq!(
            (staged.len(), staged[0].2),
            (1, CreatureDress::Extra),
            "a dressing-room kind dresses by the extra row"
        );
    }

    /// `SetCreature` on a hidden pane stores the record and builds nothing (`0x5979de`: the
    /// build only while `[frame+0xe0]` is set); the show builds it (`0x597870` → `0x597700`),
    /// and every later show builds it anew.
    #[test]
    fn a_creature_set_on_a_hidden_pane_builds_when_it_shows() {
        let (mut app, root) = creature_panes(false);
        set_stable(&mut app, 31, 1);
        app.update();
        assert!(stage(&app, root).is_empty(), "a hidden pane builds nothing");
        let show = |app: &mut App, on: bool| {
            let mut panes = app.world_mut().resource_mut::<BoothPanes>();
            if on {
                panes.0.insert(STABLE_SLOT.to_string(), 1.0);
            } else {
                panes.0.clear();
            }
        };
        show(&mut app, true);
        app.update();
        let shown = stage(&app, root);
        assert_eq!(
            (shown.len(), shown[0].1),
            (1, Some(31)),
            "the show builds it"
        );
        show(&mut app, false);
        app.update();
        show(&mut app, true);
        app.update();
        let again = stage(&app, root);
        assert_eq!(again.len(), 1);
        assert_ne!(again[0].0, shown[0].0, "each show builds a new model");
    }

    /// The dressing room's model is the pane's own, re-dressed in place by a try-on (`0x5980d0`
    /// edits the component `[+0x380]` and makes no model), so the same unit stands and its armed
    /// sequence runs on; a `Dress` makes a new one (`0x5977e0` → `0x5975e0`, `0x597e10`), set with
    /// its load in hand (`0x597616`-`0x597620`), so the last built one stands until the new one is
    /// built and then goes in the same frame (`0x9600fb`).
    /// `SetCreature` on the pane builds the creature dressed as the dressing room dresses one
    /// ([`crate::units::entities::frame_scene::CreatureDress::Extra`]).
    #[test]
    fn a_try_on_redresses_the_same_unit_without_rearming() {
        use crate::units::entities::frame_scene::{
            CreatureDress, FrameArmed, FrameBody, FrameLook,
        };
        let mut app = App::new();
        let layer = RenderLayers::layer(DRESSUP_LAYER);
        let root = app
            .world_mut()
            .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
            .id();
        let mut booths = Booths::default();
        booths.0.insert(
            dressup::DRESSUP_SLOT.to_string(),
            Booth::new(layer, root, BoothTarget::Frame),
        );
        let mut panes = BoothPanes::default();
        panes.0.insert(dressup::DRESSUP_SLOT.to_string(), 1.0);
        app.insert_resource(booths)
            .insert_resource(panes)
            .init_resource::<PortraitImages>()
            .init_resource::<GxAspect>()
            .init_resource::<DressUpPreview>()
            .insert_resource(Creatures::with_effects([
                (49, Vec::new(), Vec::new()),
                (31, Vec::new(), Vec::new()),
            ]));
        init_lane(&mut app);
        app.add_systems(Update, dressup::sync_dressup_booth);
        let mut look = FrameLook {
            display_id: 49,
            race: 1,
            sex: 0,
            class: 1,
            skin: 0,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
            equipment: Default::default(),
            held: [None; 3],
            bags_quiver: None,
            emblem: None,
        };
        let set = |app: &mut App, build: u64, what: PaneUnitKind| {
            app.world_mut().resource_mut::<DressUpPreview>().unit = Some(PaneUnit { build, what });
            app.update();
        };
        let units = |app: &App| -> Vec<Entity> {
            app.world()
                .get::<Children>(root)
                .map(|c| c.iter().collect())
                .unwrap_or_default()
        };
        set(&mut app, 1, PaneUnitKind::Look(look));
        let first = units(&app);
        assert_eq!(first.len(), 1);
        let unit = first[0];
        assert_eq!(app.world().get::<FrameLook>(unit), Some(&look));
        // Its arm ran.
        app.world_mut().entity_mut(unit).insert(FrameArmed);

        look.equipment[4].display_id = 700;
        set(&mut app, 1, PaneUnitKind::Look(look));
        assert_eq!(units(&app), vec![unit], "a try-on keeps the model");
        let e = app.world().entity(unit);
        assert_eq!(e.get::<FrameLook>(), Some(&look), "re-dressed in place");
        assert!(e.contains::<FrameArmed>(), "and not armed again");

        // Built, as the dressing pass marks it.
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::units::entities::VisualAttached);
        app.update();
        set(&mut app, 2, PaneUnitKind::Look(look));
        let both = units(&app);
        assert_eq!(
            both.len(),
            2,
            "the built model stands until the new one is built"
        );
        assert_eq!(both[0], unit);
        assert_ne!(both[1], unit, "a Dress makes a new model");
        app.world_mut()
            .entity_mut(both[1])
            .insert(crate::units::entities::VisualAttached);
        app.update();
        let dressed = units(&app);
        assert_eq!(
            dressed,
            vec![both[1]],
            "the old model goes as the new one is built"
        );

        set(
            &mut app,
            3,
            PaneUnitKind::Creature {
                display_id: 31,
                dress: CreatureDress::Extra,
            },
        );
        let creature = units(&app);
        assert_eq!(creature.len(), 1);
        let w = app.world();
        assert_eq!(
            w.get::<FrameBody>(creature[0])
                .and_then(|b| b.net.display_id),
            Some(31)
        );
        assert_eq!(
            w.get::<CreatureDress>(creature[0]),
            Some(&CreatureDress::Extra)
        );
    }
}
