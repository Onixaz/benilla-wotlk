//! The glue booth: one booth slot, with no wire entity, standing the glue screens' background
//! scene (`UI_MainMenu` at login, `UI_<Race>` at create and select) with a live, rotatable
//! character in it. The character and the select screen's pet are frame units of the glue
//! frame's scene, built by the world's dressing path from [`GlueUnits`]; this module seats, shows
//! and yaws them ([`sync_glue_units`]), and the scene lands in [`super::PortraitImages`] under
//! [`GLUE_SLOT`].

use benilla_assets::M2Model;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraMainTextureUsages, PerspectiveProjection};
use bevy::prelude::*;
use bevy::render::render_resource::TextureUsages;
use bevy::window::PrimaryWindow;

use crate::units::entities::Creatures;
use benilla_assets::m2_url;
use benilla_assets::materials::WowModelMaterial;

use super::framing::{
    attachment_point, diag_to_vert, glue_box_aspect, glue_box_physical, glue_scene_framing,
    stock_pane_view, ArtExtent, GLUE_AUTHORED_ASPECT, PORTRAIT_ASPECT,
};
use super::{
    aim, body_frame, spawn_booth_model, Booth, BoothBillboardSpec, BoothCam, BoothCams,
    BoothInstance, BoothLight, BoothMotion, BoothPart, BoothTwins, Booths, PortraitImages,
    PortraitSource, VariantLane, BOOTH_SETTLE_FRAMES, GLUE_LAYER,
};

/// The glue booth slot token (its key in [`super::PortraitImages`] / [`Booths`]).
pub(crate) const GLUE_SLOT: &str = "glue";
// `GLUE_LAYER` lives with the other booth layers in [`super`], so no two booths share one.

/// The create screen's look: race, sex, class and the five appearance dials. The body wears the
/// (race, class, sex) `CharStartOutfit`, so a class change re-dresses it, as the reference's class
/// pick does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct CreateLook {
    pub(crate) race: u8,
    pub(crate) sex: u8,
    pub(crate) class: u8,
    pub(crate) skin: u8,
    pub(crate) face: u8,
    pub(crate) hair_style: u8,
    pub(crate) hair_color: u8,
    pub(crate) facial_hair: u8,
}

/// The select screen's look: the roster entry's appearance and equipment, off `SMSG_CHAR_ENUM`.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct SelectLook {
    /// The roster record's character: the record keeps the model its first selection built
    /// ([`GlueModelKey::Select`]).
    pub(crate) guid: u64,
    pub(crate) race: u8,
    pub(crate) sex: u8,
    pub(crate) class: u8,
    pub(crate) skin: u8,
    pub(crate) face: u8,
    pub(crate) hair_style: u8,
    pub(crate) hair_color: u8,
    pub(crate) facial_hair: u8,
    /// `CHARACTER_FLAG_*` bits; the builder honours hide-helm and hide-cloak.
    pub(crate) flags: u32,
    pub(crate) equipment: [benilla_protocol::CharEnumItem; 19],
    /// The roster row's four bags, worn as a quiver when one has a model.
    pub(crate) bags: [benilla_protocol::CharEnumItem; 4],
    /// The roster row's pet triple; the level and family set its size through `CreatureFamily`'s
    /// ramp, so a freshly tamed wolf stands smaller than a level-60 one.
    pub(crate) pet_display_id: u32,
    pub(crate) pet_level: u32,
    pub(crate) pet_family: u32,
}

/// The select pet, as the booth needs it: which creature, and the two words that size it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct PetLook {
    /// `CreatureDisplayInfo` id, never 0 ([`GlueLook::pet`] filters that out).
    pub(crate) display_id: u32,
    pub(crate) level: u32,
    pub(crate) family: u32,
}

impl From<&benilla_protocol::Character> for SelectLook {
    fn from(c: &benilla_protocol::Character) -> Self {
        Self {
            guid: c.guid,
            race: c.race,
            sex: c.gender.min(1),
            class: c.class,
            skin: c.skin,
            face: c.face,
            hair_style: c.hair_style,
            hair_color: c.hair_color,
            facial_hair: c.facial_hair,
            flags: c.flags,
            equipment: c.equipment,
            bags: c.bags,
            pet_display_id: c.pet_display_id,
            pet_level: c.pet_level,
            pet_family: c.pet_family,
        }
    }
}

/// What stands on the glue stage: the create screen's dial tuple, or a select roster entry.
#[derive(Clone, Copy, PartialEq)]
// A `Copy` look diffed by value on change; boxing the roster entry would cost that.
#[allow(clippy::large_enum_variant)]
pub(crate) enum GlueLook {
    Create(CreateLook),
    Select(SelectLook),
}

impl GlueLook {
    /// The (race, sex) whose body model carries the look.
    pub(crate) fn body(&self) -> (u8, u8) {
        match self {
            GlueLook::Create(l) => (l.race, l.sex),
            GlueLook::Select(l) => (l.race, l.sex),
        }
    }

    /// The pet beside the character; only a select look carries one.
    pub(crate) fn pet(&self) -> Option<PetLook> {
        match self {
            GlueLook::Create(_) => None,
            GlueLook::Select(l) => (l.pet_display_id != 0).then_some(PetLook {
                display_id: l.pet_display_id,
                level: l.pet_level,
                family: l.pet_family,
            }),
        }
    }
}

/// Which glue background scene shows, by its model's token, `UI_<token>`: the login screen's main
/// menu (`AccountLogin.xml`'s `ModelFFX`), a race's stage, or any other model a pane loads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GlueScene {
    /// `UI_MainMenu`, the streaming trial's login scene.
    MainMenu,
    /// `UI_MainMenu_Northrend`, the login scene `AccountLogin_OnLoad` sets.
    MainMenuNorthrend,
    Human,
    Orc,
    Dwarf,
    NightElf,
    Scourge,
    Tauren,
    BloodElf,
    Draenei,
    /// The Death Knight's stage, whatever the race (`ChrClasses` row 6's file name).
    DeathKnight,
    /// The trial's select and create stage.
    CharacterSelect,
    /// A model the stock GlueXML never names, by the path the pane holds: `SetModel` loads
    /// whatever file it is given (`0x960530`), such as `UI_MainMenu_BurningCrusade`.
    Other(&'static str),
}

impl GlueScene {
    const ALL: [GlueScene; 12] = [
        GlueScene::MainMenu,
        GlueScene::MainMenuNorthrend,
        GlueScene::Human,
        GlueScene::Orc,
        GlueScene::Dwarf,
        GlueScene::NightElf,
        GlueScene::Scourge,
        GlueScene::Tauren,
        GlueScene::BloodElf,
        GlueScene::Draenei,
        GlueScene::DeathKnight,
        GlueScene::CharacterSelect,
    ];

    /// The model-name token, `Interface\Glues\Models\UI_<token>\UI_<token>.mdx`; another model's
    /// file stem, less any `UI_`.
    pub(crate) fn token(self) -> &'static str {
        match self {
            GlueScene::Other(path) => {
                let stem = file_stem(path);
                stem.get(..3)
                    .filter(|p| p.eq_ignore_ascii_case("UI_"))
                    .map_or(stem, |_| &stem[3..])
            }
            GlueScene::MainMenu => "MainMenu",
            GlueScene::MainMenuNorthrend => "MainMenu_Northrend",
            GlueScene::Human => "Human",
            GlueScene::Orc => "Orc",
            GlueScene::Dwarf => "Dwarf",
            GlueScene::NightElf => "NightElf",
            GlueScene::Scourge => "Scourge",
            GlueScene::Tauren => "Tauren",
            GlueScene::BloodElf => "BloodElf",
            GlueScene::Draenei => "Draenei",
            GlueScene::DeathKnight => "DeathKnight",
            GlueScene::CharacterSelect => "CharacterSelect",
        }
    }

    /// A race's stage, `GetCreateBackgroundModel`'s: Gnome stands in Dwarf's, Troll in Orc's, every
    /// other race in its `ChrRaces` file name's.
    pub(crate) fn of_race(race: u8) -> Self {
        match race {
            2 | 8 => GlueScene::Orc,
            3 | 7 => GlueScene::Dwarf,
            4 => GlueScene::NightElf,
            5 => GlueScene::Scourge,
            6 => GlueScene::Tauren,
            10 => GlueScene::BloodElf,
            11 => GlueScene::Draenei,
            _ => GlueScene::Human,
        }
    }

    /// The model file the scene loads.
    pub(crate) fn model_path(self) -> std::borrow::Cow<'static, str> {
        match self {
            GlueScene::Other(path) => path.into(),
            stock => {
                let token = stock.token();
                format!("Interface\\Glues\\Models\\UI_{token}\\UI_{token}.mdx").into()
            }
        }
    }

    /// The scene a model path names: a shipped scene by its file stem (`UI_<token>`, any case, any
    /// extension), else [`GlueScene::Other`]; `None` for a path with no file name.
    pub(crate) fn from_model_path(path: &str) -> Option<Self> {
        let stem = file_stem(path);
        if stem.is_empty() {
            return None;
        }
        let shipped = stem
            .get(..3)
            .filter(|p| p.eq_ignore_ascii_case("UI_"))
            .and_then(|_| {
                Self::ALL
                    .into_iter()
                    .find(|s| s.token().eq_ignore_ascii_case(&stem[3..]))
            });
        Some(shipped.unwrap_or_else(|| GlueScene::Other(intern_model_path(path))))
    }

    /// The fog the stock files give the scene, near 0: the race rows are `GlueParent.lua`'s
    /// `CharModelFogInfo`, whose `SetLighting` clears the fog for a scene with no row; the main
    /// menu's is `AccountLogin.xml`'s `<FogColor>` and `fogFar`.
    pub(crate) fn stock_fog(self) -> Option<SceneFog> {
        let (rgb, far) = match self {
            GlueScene::MainMenu | GlueScene::MainMenuNorthrend => ([0.25, 0.06, 0.015], 1200.0),
            GlueScene::Orc => ([0.5, 0.5, 0.5], 270.0),
            GlueScene::Dwarf => ([0.85, 0.88, 1.0], 500.0),
            GlueScene::NightElf => ([0.25, 0.22, 0.55], 611.0),
            GlueScene::Scourge => ([0.0, 0.22, 0.22], 26.0),
            GlueScene::Tauren => ([1.0, 0.61, 0.42], 153.0),
            GlueScene::Human | GlueScene::CharacterSelect => ([0.8, 0.65, 0.73], 222.0),
            GlueScene::BloodElf
            | GlueScene::Draenei
            | GlueScene::DeathKnight
            | GlueScene::Other(_) => return None,
        };
        Some(SceneFog {
            rgb,
            near: 0.0,
            far,
        })
    }
}

/// A model path's file name without its extension.
fn file_stem(path: &str) -> &str {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(stem, _)| stem)
}

/// `path` as a `'static` string, one allocation per distinct path (any case), so [`GlueScene`]
/// stays `Copy`. The glue screens load a handful of scene files, so the set stays small.
fn intern_model_path(path: &str) -> &'static str {
    static PATHS: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut paths = PATHS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(held) = paths.iter().find(|p| p.eq_ignore_ascii_case(path)) {
        return held;
    }
    let held: &'static str = Box::leak(path.into());
    paths.push(held);
    held
}

/// A scene's fog: the colour and the span the fog fill callback reads off the pane.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct SceneFog {
    pub(crate) rgb: [f32; 3],
    pub(crate) near: f32,
    pub(crate) far: f32,
}

/// The glue screens' input to the booth: the scene (`None` tears the booth down), the standing look
/// (`None` for an empty stage), the yaw in radians, which create resets to the reference's −15° and
/// select to 0 (a yaw change never re-bakes), and the scene's fog. The fog is the pane's while the
/// scene holds the fog fill callback `Model:SetModel` installs, and none once
/// `SetCharSelectBackground` put the select screen's in its place.
#[derive(Resource)]
pub(crate) struct GluePreview {
    pub(crate) scene: Option<GlueScene>,
    pub(crate) look: Option<GlueLook>,
    pub(crate) yaw: f32,
    pub(crate) fog: Option<SceneFog>,
    /// The stock screens' pane the scene fills, `[left, right, top, bottom]` as window fractions
    /// from the top-left ([`super::framing::stock_pane_view`]); `None` frames pane-less.
    pub(crate) pane: Option<[f32; 4]>,
    /// The stage's instance: a change starts the scene over, as each `SetModel` makes a new
    /// instance, the same file included.
    pub(crate) stage: u64,
    /// Bumped as a glue screen's scene shows: the `ModelFFX`'s OnShow pins the glow back to 0.30,
    /// which nothing else does ([`sync_glue_ffx`]).
    pub(crate) shown: u64,
    /// The pane's custom light sets ([`benilla_ui::script::GlueScenePane::lights`]).
    pub(crate) lights: PaneLights,
    /// The number of the roster's last free of every record
    /// ([`benilla_ui::script::UiScript::glue_roster_freed`]): a change frees every record's model,
    /// so an identical record is built again from Stand's start.
    pub(crate) roster: u64,
}

/// A `ModelFFX`'s custom light sets: the background's, the character's and the pet's, each live
/// then ghost.
pub(crate) type PaneLights = [[Vec<benilla_ui::widget::ModelLight>; 2]; 3];

impl Default for GluePreview {
    fn default() -> Self {
        Self {
            scene: None,
            look: None,
            yaw: 0.0,
            fog: None,
            pane: None,
            stage: 0,
            shown: 0,
            lights: Default::default(),
            roster: 0,
        }
    }
}

impl GluePreview {
    /// The create screen's stage: the race's scene, fogged as the create screen fogs it, with the
    /// dialled look standing in it.
    pub(crate) fn show_create(&mut self, race: u8, look: CreateLook) {
        let scene = GlueScene::of_race(race);
        self.scene = Some(scene);
        self.look = Some(GlueLook::Create(look));
        self.fog = scene.stock_fog();
    }
}

/// The glue background scene, the reference's fullscreen `ModelFFX`: `SetBackgroundModel` loads
/// `UI_<Race>.mdx`, plays sequence 0 and shows camera 0. Its root never yaws; the character
/// stands on its attachment 0, and its camera drives the booth camera while it shows.
#[derive(Resource)]
pub(crate) struct CreateScene {
    root: Entity,
    which: Option<GlueScene>,
    handle: Option<Handle<M2Model>>,
    spawned: bool,
    /// The authored camera 0, captured at spawn.
    cam: Option<benilla_assets::PortraitCamera>,
    /// The shipped scene's art extent ([`benilla_formats::shipped_glue_art_extent`]): caps how far
    /// [`glue_scene_framing`] opens upward on a narrow window. `None` with no scene.
    art: Option<ArtExtent>,
    /// `Some(aspect)` while the window is wider than [`super::framing::GLUE_BOX_ASPECT`] under the
    /// pane-less scene: the camera renders into a centred viewport of this aspect
    /// ([`pillarbox_glue_scene`]); a stock pane is its own viewport. Set from the window, not the
    /// scene, so the box never moves on a race change.
    viewport_aspect: Option<f32>,
    /// The character's stage spot, scene attachment 0 in Bevy model space (`ZERO` with no scene);
    /// the body seats on attachment 0 at select too.
    char_spot: Vec3,
    /// The stage's authored frame, attachment 0's bone rotation and uniform scale
    /// ([`stage_frame`]); identity and 1.0 with no scene.
    char_facing: Quat,
    char_scale: f32,
    /// The pet's spot, scene attachment 1 (seats the secondary model there). Every `UI_*` scene
    /// authors exactly attachments 0 and 1, both on parentless root bones.
    pet_root: Entity,
    pet_spot: Vec3,
    /// Attachment 1's bone frame, read like [`Self::char_facing`]. UI_Human's holds the same
    /// −16.5° yaw and 0.97 scale as attachment 0; UI_Tauren's holds 0.7324 on the pet's bone alone.
    pet_facing: Quat,
    pet_stage_scale: f32,
    /// The fog the spawn wrote; the scene rebuilds when it changes.
    fog: Option<SceneFog>,
    /// The [`GluePreview::stage`] the spawn stood; the scene rebuilds when it changes.
    stage: u64,
    /// Whether the buffer holds the ghost rig ([`ghost_rig`]); a flip rewrites the buffer in
    /// place, like the reference's per-frame fill callback, so the stage's emitters keep running.
    ghost: bool,
    /// The pane lights the buffer was written from; a change rewrites it in place, as the ghost
    /// flip does.
    lights: PaneLights,
    /// The scene's light buffer: its authored rig ([`SceneRig`]) plus [`GluePreview::fog`].
    light: Option<bevy::render::render_resource::Buffer>,
    /// Booth twins of the character's materials against the scene buffer (`BoothLight::variants`).
    variants: std::collections::HashMap<AssetId<WowModelMaterial>, Handle<WowModelMaterial>>,
    /// Bumped on every scene spawn and re-light; [`sync_glue_units`] re-seats on it.
    rev: u64,
    /// The requested stage not yet committed ([`PendingSwap`]).
    pending: Option<PendingSwap>,
    /// Set by [`Self::lit`] when a twin could not be built: no buffer yet, or a source material
    /// not resident.
    unready: bool,
}

impl CreateScene {
    /// No scene up, over its two roots.
    pub(super) fn empty(root: Entity, pet_root: Entity) -> Self {
        CreateScene {
            root,
            which: None,
            handle: None,
            spawned: false,
            cam: None,
            art: None,
            viewport_aspect: None,
            char_spot: Vec3::ZERO,
            char_facing: Quat::IDENTITY,
            char_scale: 1.0,
            pet_root,
            pet_spot: Vec3::ZERO,
            pet_facing: Quat::IDENTITY,
            pet_stage_scale: 1.0,
            fog: None,
            stage: 0,
            ghost: false,
            lights: Default::default(),
            light: None,
            variants: default(),
            rev: 0,
            pending: None,
            unready: false,
        }
    }

    /// The twin of a frame unit's batch material on the scene's light (`0x4e3a20` lights the
    /// background, the character and the pet alike), fog off as the scene's own batches. While the
    /// buffer is not up or the source is not resident, the source, with [`Self::take_unready`]
    /// set, so the batch stays hidden and is retried.
    pub(super) fn lit(
        &mut self,
        world: &Handle<WowModelMaterial>,
        materials: &mut Assets<WowModelMaterial>,
    ) -> Handle<WowModelMaterial> {
        let twin = self.light.as_ref().and_then(|buf| {
            super::material_variant(
                &mut self.variants,
                buf,
                world,
                materials,
                VariantLane::RigUnfogged,
            )
        });
        twin.unwrap_or_else(|| {
            self.unready = true;
            world.clone()
        })
    }

    /// A scene up on `light`, for a test of what it lights.
    #[cfg(test)]
    pub(super) fn lit_by(
        root: Entity,
        pet_root: Entity,
        light: bevy::render::render_resource::Buffer,
    ) -> Self {
        Self {
            light: Some(light),
            spawned: true,
            ..Self::empty(root, pet_root)
        }
    }

    /// Whether a twin could not be built since the last call.
    pub(super) fn take_unready(&mut self) -> bool {
        std::mem::take(&mut self.unready)
    }

    /// The scene's light buffer, which the frame units' emitters and trails draw with.
    pub(super) fn light_buffer(&self) -> Option<bevy::render::render_resource::Buffer> {
        self.light.clone()
    }
}

/// A requested stage swap, held until the stage's art is in. The background is set from the
/// screens' script (`SetCharCustomizeBackground` `0x4e0620` -> `0x4e0040`), whose model set waits
/// for its own load (`0x824fc0(1)` at `0x4e00d8` -> `0x4ba060`): the old stage, and the character
/// standing on it, stay on screen until the new stage's model is read, with no bound but the read's
/// own end. Nothing waits on the character, whose model loads on its own (`0x81f8f0`, flags 0): the
/// new stage shows with no character until that load lands. The load starts on the click; only the
/// commit waits.
struct PendingSwap {
    /// The requested scene.
    which: GlueScene,
    /// Its model, loading since the click.
    handle: Handle<M2Model>,
}

/// Whether the stage may swap this frame: nothing is `standing`, or the requested stage's model
/// read has ended (`art_ended`: loaded, or failed, which ends the reference's wait too).
fn may_swap(standing: bool, art_ended: bool) -> bool {
    !standing || art_ended
}

/// A glue scene's light rig, folded as a scene model's gather (`0x81e400`, `0x834f60`): directional
/// ambients sum, each directional keeps its diffuse × intensity until [`sun_fold`] merges them into
/// the one direct light a model takes, and point lights go to the point table with the model light
/// constructor's fixed falloff `1/(0.7·d + 0.03·d²)` (`0x834a40`); the authored
/// attenuation radii are not read.
#[derive(Debug)]
struct SceneRig {
    /// The summed directional ambient; a point light adds none (`0x834f60`).
    ambient: [f32; 3],
    /// The directionals, toward-light and committed; [`sun_fold`] leaves one, which goes to probe
    /// slot 0.
    suns: Vec<(Vec3, [f32; 3])>,
    /// The point lights: Bevy position and committed colour.
    points: Vec<(Vec3, [f32; 3])>,
}

/// Range packed with a scene point light. Only clutter reads one, and a glue scene has none: its
/// models take the four nearest lamps (`0x834fa9`) in their cells, as in the world.
const SCENE_POINT_RANGE: f32 = 1.0e6;

/// Fold the scene model's lights into a [`SceneRig`]. A directional's to-light direction is its
/// bone's local +Z: the model's animate step (`0x828a00`) sets the light's direction to the bone
/// matrix's −Z, never the def position.
fn scene_rig(lights: &[benilla_assets::ModelLight]) -> SceneRig {
    let mut ambient = [0.0f32; 3];
    let mut suns: Vec<(Vec3, [f32; 3])> = Vec::new();
    let mut points = Vec::new();
    for l in lights.iter().map(|l| &l.def) {
        let color = l.diffuse_color.map(|c| c * l.diffuse_intensity);
        if l.is_point() {
            // `LightBlob::point` commits the colour raw, as the device-light setup (`0x8353d0`)
            // hands the device the light's colour.
            points.push((benilla_assets::coords::wow_to_bevy(l.position), color));
        } else {
            for (a, c) in ambient.iter_mut().zip(l.ambient_color) {
                *a += c * l.ambient_intensity;
            }
            // Toward-light unit vector, as the probe fold expects (it re-normalizes).
            suns.push((benilla_assets::coords::wow_to_bevy(l.bone_z), color));
        }
    }
    SceneRig {
        ambient,
        suns,
        points,
    }
}

/// The ghost select screen's rig: the glue's lighting callback (`0x4e3a20`), on the scene, the
/// character and the pet, takes this fork for a selected record with flag `0x2000` off the create
/// screen, when the pane gave the set no ghost lights. It wipes the gather (`0x834900`: no authored
/// ambient, no point lights) and adds one directional travelling `(0,0,-1)` (`0x834ae0`), so the
/// light is overhead.
///
/// The colours are `LightParams` row 3, the death preset, through the day-night band load
/// (`0x7ebf30`) to `LightIntBand` 37 (diffuse) and 38 (ambient) at time 0. Both bands are
/// single-key in 3.3.5a, and the glue screens have no `LightParams` state to read, so they are
/// literals.
fn ghost_rig() -> SceneRig {
    SceneRig {
        // `LightIntBand` 38 = 0x001A3855 → (26, 56, 85).
        ambient: [26.0 / 255.0, 56.0 / 255.0, 85.0 / 255.0],
        // `LightIntBand` 37 = 0x005E99C6 → (94, 153, 198), on the to-light `(0,0,+1)`.
        suns: vec![(
            benilla_assets::coords::wow_to_bevy([0.0, 0.0, 1.0]),
            [94.0 / 255.0, 153.0 / 255.0, 198.0 / 255.0],
        )],
        // Wiped: the stage's own lamps do not survive.
        points: Vec::new(),
    }
}

/// A pane's custom set over the scene model's lights, as the glue's lighting callback (`0x4e3a20`)
/// lights a set with any: its reset (`0x4e2730`) clears the directional sums and the sun but keeps
/// the gathered point lights, and each set light is then added (`0x834f60`). A directional's vector
/// is its travel direction ([`benilla_ui::widget::ModelLight::vector`]), so the to-light is its
/// negation; a disabled light adds nothing.
fn custom_rig(set: &[benilla_ui::widget::ModelLight], scene: SceneRig) -> SceneRig {
    let mut rig = SceneRig {
        ambient: [0.0; 3],
        suns: Vec::new(),
        points: scene.points,
    };
    for l in set.iter().filter(|l| l.enabled) {
        if l.omni {
            rig.points
                .push((benilla_assets::coords::wow_to_bevy(l.vector), l.diffuse));
        } else {
            for (a, c) in rig.ambient.iter_mut().zip(l.ambient) {
                *a += c;
            }
            let to_light = l.vector.map(|v| -v);
            rig.suns
                .push((benilla_assets::coords::wow_to_bevy(to_light), l.diffuse));
        }
    }
    rig
}

/// The rig the glue scene's buffer holds: the scene model's lights, or under a pane's custom set
/// [`custom_rig`], or on a ghost's select screen the ghost array's set or [`ghost_rig`].
///
/// Deviation: one buffer lights the scene, the character and the pet, so the character's set
/// stands for all three; the stock `SetLighting` adds the same lights to all three sets.
fn stage_rig(model: &[benilla_assets::ModelLight], lights: &PaneLights, ghost: bool) -> SceneRig {
    let set = &lights[1][usize::from(ghost)];
    sun_fold(match (ghost, set.is_empty()) {
        (true, true) => ghost_rig(),
        (_, true) => scene_rig(model),
        (_, false) => custom_rig(set, scene_rig(model)),
    })
}

/// Fold a rig's directionals into the one sun a model's shader receives: the diffuse add
/// (`0x834dc0`) sums each light's travel direction per colour channel and weighted by luminance,
/// the sun setup (`0x835280`) takes the sun along the luminance sum (straight down with none), its
/// diffuse `1.25·proj − 0.25·sum` and adds `0.25·(sum − proj)` to the ambient, and the shader's
/// local-lighting upload (`0x873ca0`) caps the diffuse at 1 for the vertex constants `c10`-`c12`.
/// One light folds to itself; opposed lights cancel.
fn sun_fold(rig: SceneRig) -> SceneRig {
    let lum = |c: [f32; 3]| 0.212671 * c[0] + 0.71516 * c[1] + 0.072169 * c[2];
    let (mut per_channel, mut weighted, mut sum) = ([Vec3::ZERO; 3], Vec3::ZERO, [0.0f32; 3]);
    for &(to_light, color) in &rig.suns {
        let travel = -to_light.normalize_or_zero();
        for c in 0..3 {
            per_channel[c] += travel * color[c];
            sum[c] += color[c];
        }
        weighted += travel * lum(color);
    }
    // The sun setup's threshold on the squared length, then its default.
    let travel = if weighted.length_squared() <= 0.00001 {
        benilla_assets::coords::wow_to_bevy([0.0, 0.0, -1.0])
    } else {
        weighted.normalize()
    };
    let mut ambient = rig.ambient;
    let mut diffuse = [0.0f32; 3];
    for c in 0..3 {
        let proj = travel.dot(per_channel[c]);
        diffuse[c] = (1.25 * proj - 0.25 * sum[c]).min(1.0);
        ambient[c] += 0.25 * (sum[c] - proj);
    }
    SceneRig {
        ambient,
        suns: vec![(-travel, diffuse)],
        points: rig.points,
    }
}

/// Pack a [`SceneRig`] into the glue scene's light buffer. The core rows carry the plain ambient
/// with a zero sun for any non-rig lane; the directional fold lands in probe slot 0 (`MeshTag` 0).
fn scene_light_blob(rig: &SceneRig, fog: Option<SceneFog>) -> benilla_world::lighting::LightBlob {
    let span = fog.unwrap_or(SceneFog {
        rgb: [0.0; 3],
        near: 0.0,
        far: 1.0,
    });
    let mut blob = benilla_world::lighting::LightBlob::model(rig.ambient, [0.0; 3], Vec3::NEG_Y)
        .probe(rig.ambient, rig.suns.first().copied())
        .fog_span(span.rgb, span.near, span.far, fog.is_some())
        .dial(1.0);
    for (pos, color) in &rig.points {
        blob = blob.point(*pos, SCENE_POINT_RANGE, *color);
    }
    blob
}

/// A frame batch's moving material: its time-varying tint and its texture transform, each sampled
/// off its own model's sequence, as in the world (`0x82f0f0` at `0x82e6fd`).
#[derive(Clone, Default)]
pub(crate) struct PreviewLoops {
    /// The colour track's tint, only when it varies in time; a constant one is already in the
    /// material.
    pub(crate) rgb: Option<std::sync::Arc<benilla_formats::RgbAnim>>,
    /// The texture transform, only when it animates.
    pub(crate) uv: Option<std::sync::Arc<benilla_world::doodad_anim::UvLoops>>,
}

/// The select screen's ghost treatment of the body, applied by the reference for a record with flag
/// `0x2000` at `+0xfc`: `SpellVisualKit` 989, the state kit of spell 8326 "Ghost" that the world
/// ghost rides, resolved through [`crate::spell::aura_visual::node_for`]. There is no ramp: the
/// world's 1000 ms alpha ease is never reached, and the values go straight.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct GhostKit {
    /// The whole-model modulate colour (CharProc 1, `cc+0x184..0x18c`).
    pub(crate) tint: [u8; 3],
    /// The whole-model alpha (CharProc 14, `cc+0x180`), applied instantly.
    pub(crate) alpha: f32,
}

/// One model the ghost kit hangs on the select body (`0x4e2c30`, called per effect slot from
/// `0x4e2ce0` at `0x4e2d2a`-`0x4e2d8d`): made in the frame's scene (`0x95f650`/`0x81f8f0` at
/// `0x4e2c7d`/`0x4e2c84`) and attached at the body's point `attach` (`0x831630` at `0x4e2cc7`),
/// scaled by its `SpellVisualEffectName` row as is (`0x4e2c97`). The shipped kit's one model is
/// `Spells\Ghost_state.mdx`; it hangs as a copy's effect model hangs
/// ([`crate::units::entities::frame_scene::FrameKitModels`]), from the world's spell-effect model
/// cache.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct GhostEffect {
    pub(crate) path: String,
    pub(crate) attach: u16,
    pub(crate) scale: f32,
}

/// Which model a glue look stands as: the create screen's (race, sex, class), each change of which
/// builds a new model (`0x4e1540`, `0x4e1740`, `0x4e20b0` → `0x4e13a0`), or a roster record's, which
/// keeps the model it built the first time it was selected (`record+0x188`, `0x4e3d61`) until the
/// list frees its records ([`GluePreview::roster`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum GlueModelKey {
    Create { race: u8, sex: u8, class: u8 },
    Select { guid: u64 },
}

impl GlueLook {
    /// The model this look stands as ([`GlueModelKey`]).
    pub(crate) fn model_key(&self) -> GlueModelKey {
        match self {
            GlueLook::Create(l) => GlueModelKey::Create {
                race: l.race,
                sex: l.sex,
                class: l.class,
            },
            GlueLook::Select(l) => GlueModelKey::Select { guid: l.guid },
        }
    }
}

/// The glue character as the frame dresses it: its look through the world's character calls
/// (`0x4f0980`, `0x4f24d0`, `0x4f2880`, `0x4eacd0`, `0x4f2640`), and a ghost record's kit.
#[derive(Clone)]
pub(crate) struct GlueCharWant {
    pub(crate) key: GlueModelKey,
    pub(crate) look: crate::units::entities::frame_scene::FrameLook,
    /// The kit's whole-model tint and alpha ([`GhostKit`]) and its models ([`GhostEffect`]).
    pub(crate) ghost: Option<(GhostKit, Vec<GhostEffect>)>,
    /// The create screen arms Stand's first variation (`0x832ab0` with variation 0 at
    /// `0x4e1460`); the select build passes -1 (`0x4e3ee3`), which rolls it.
    pub(crate) first_variation: bool,
}

/// The select screen's pet as the frame builds it (`0x4e40e5`-`0x4e43d3`): its display's model,
/// dressed by the creature-display call (`0x4f20c0` at `0x4e434c`), at the `CreatureFamily` level
/// ramp's size, else the display's scale product (`0x4e428e`-`0x4e42e2`, into the model's matrix
/// at `0x4e435d`), with the display's `CreatureModelAlpha / 255` as its alpha
/// (`0x4e4396`-`0x4e43d3`, into `+0x178`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct GluePetWant {
    pub(crate) display_id: u32,
    pub(crate) scale: f32,
    pub(crate) alpha: f32,
}

/// What the glue screens' frame stands for the current look, built by the entities side from the
/// look and the tables: the look it was built for (a want not yet buildable leaves the last), the
/// character and the select screen's pet.
#[derive(Resource, Default)]
pub(crate) struct GlueUnits {
    pub(crate) look: Option<GlueLook>,
    pub(crate) char: Option<GlueCharWant>,
    pub(crate) pet: Option<GluePetWant>,
}

/// Stand up the glue booth (called from [`super::setup_booths`]).
pub(super) fn spawn_glue_booth(
    commands: &mut Commands,
    portraits: &mut PortraitImages,
    booths: &mut Booths,
) {
    portraits
        .0
        .insert(GLUE_SLOT.to_string(), PortraitSource::Frame);
    let layer = RenderLayers::layer(GLUE_LAYER);
    let root = commands
        .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
        .id();
    commands.spawn((
        // The shared booth view shape; [`super`] says why every booth camera spawns through it.
        super::booth_view_shape(),
        Camera {
            order: -100 + GLUE_LAYER as isize,
            // The FFX frame clears the screen before its scene (`0x6813b0` at `0x4e61ad`, mask 3):
            // black about a pillarboxed box, not Bevy's global `ClearColor`, the world's fog.
            clear_color: ClearColorConfig::Custom(Color::BLACK),
            // Its combine is the UI pass's ground ([`crate::ui::world_backdrop::SceneBackdrop`]).
            output_mode: bevy::camera::CameraOutputMode::Skip,
            ..default()
        },
        // The reference's glue FFX pass pair around the scene (`0x8c1770`, `0x8c1010`); the
        // GlueXML frames draw over it, so a ghost selection tints the scene and not the UI.
        benilla_world::ffx_glow::FfxGlow::GLUE_SCENE,
        crate::ui::world_backdrop::SceneBackdrop,
        // A main texture apart from the UI camera's, which samples this one while it draws: Bevy
        // shares one between the cameras of a target whose format, samples and usages agree.
        CameraMainTextureUsages(TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING),
        // Placeholder: `sync_glue_units` aims it at the first character, the scene after.
        Projection::from(bevy::camera::PerspectiveProjection {
            fov: super::PORTRAIT_FOV,
            near: 0.02,
            far: 100.0,
            ..default()
        }),
        layer.clone(),
        BoothCam(GLUE_SLOT.to_string()),
    ));
    booths.0.insert(
        GLUE_SLOT.to_string(),
        // `gate_booth_cameras` keeps the glue camera live while a scene shows.
        Booth::new(layer.clone(), root, super::BoothTarget::Ground),
    );
    // The background scene's own root; the character root yaws, this one never does.
    let scene_root = commands
        .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
        .id();
    // The pet's root never yaws: the reference's facing call turns only the character.
    let pet_root = commands
        .spawn((Transform::IDENTITY, Visibility::Visible, layer))
        .id();
    commands.insert_resource(CreateScene::empty(scene_root, pet_root));
}

/// Drive the glue FFX state ([`benilla_world::ffx_glow::GlueFfx`]) off the live look: the pass
/// installed and the pinned `LightParams.glow`.
///
/// | look | written by | pass | glow |
/// |---|---|---|---|
/// | none, from the show (login) | the pane's `OnShow` | glow | 0.30 |
/// | a create look | the same, no select build runs | glow | 0.30 |
/// | a living select record | the select build | glow | 0.40 |
/// | a ghost select record | the select build | death | 0.15 |
///
/// Only the OnShow and a select build write it. A select scene with nobody standing keeps what the
/// last build wrote: the list ask, the teardown and the load never touch it, and an empty account's
/// build exits before it. The screen's show ([`GluePreview::shown`]) puts it back.
pub(super) fn sync_glue_ffx(
    preview: Res<GluePreview>,
    mut ffx: ResMut<benilla_world::ffx_glow::GlueFfx>,
    mut shown: Local<Option<u64>>,
) {
    let held = if *shown != Some(preview.shown) {
        *shown = Some(preview.shown);
        benilla_world::ffx_glow::GlueFfx::Shown
    } else {
        *ffx
    };
    let want = glue_ffx(preview.look.as_ref(), held);
    if *ffx != want {
        *ffx = want;
    }
}

/// The glue FFX state a look leaves, over `held`, the state before it ([`sync_glue_ffx`]).
fn glue_ffx(
    look: Option<&GlueLook>,
    held: benilla_world::ffx_glow::GlueFfx,
) -> benilla_world::ffx_glow::GlueFfx {
    use benilla_world::ffx_glow::GlueFfx;
    match look {
        Some(GlueLook::Select(l)) if l.flags & benilla_protocol::CHARACTER_FLAG_GHOST != 0 => {
            GlueFfx::SelectGhost
        }
        Some(GlueLook::Select(_)) => GlueFfx::SelectLiving,
        Some(GlueLook::Create(_)) => GlueFfx::Shown,
        None => held,
    }
}

/// Commits the requested stage ([`PendingSwap`]): the swap waits for the stage's art, never for
/// the character, and [`sync_glue_scene`] then spawns it.
pub(super) fn commit_glue_stage(
    mut commands: Commands,
    preview: Res<GluePreview>,
    mut scene: ResMut<CreateScene>,
    booths: Res<Booths>,
    asset_server: Res<AssetServer>,
    m2s: Res<Assets<M2Model>>,
    host: Res<GlueHost>,
) {
    let Some(which) = preview.scene.filter(|_| booths.0.contains_key(GLUE_SLOT)) else {
        return; // off the glue screens: `sync_glue_scene` tears the scene down
    };
    if scene.which == Some(which) {
        // The requested stage is already standing: no swap pends.
        scene.pending = None;
        return;
    }
    let pending = match scene.pending.take() {
        Some(p) if p.which == which => p,
        _ => PendingSwap {
            which,
            handle: asset_server.load(m2_url(&which.model_path())),
        },
    };
    let art_ended =
        m2s.contains(&pending.handle) || asset_server.load_state(&pending.handle).is_failed();
    // An empty stage has no character to keep on it.
    let standing = host.shown_unit().is_some();
    if !may_swap(standing, art_ended) {
        scene.pending = Some(pending);
        return; // the old stage and its character stay
    }
    scene.which = Some(which);
    scene.handle = Some(pending.handle);
    scene.spawned = false;
    scene.cam = None;
    scene.art = None;
    // `viewport_aspect` stays: the frame is the window's, not the stage's.
    scene.char_spot = Vec3::ZERO;
    commands.entity(scene.root).despawn_related::<Children>();
    // The model may still be loading: strip the old rig state off the root now.
    super::clear_booth_rig(&mut commands, scene.root);
}

/// Drive the background scene ([`CreateScene`]): load and spawn the race's `UI_*` model, seat the
/// character, and hold the booth camera on the scene's camera 0.
#[allow(clippy::type_complexity)]
pub(super) fn sync_glue_scene(
    mut commands: Commands,
    preview: Res<GluePreview>,
    mut scene: ResMut<CreateScene>,
    booths: Res<Booths>,
    m2s: Res<Assets<M2Model>>,
    booth_light: Res<BoothLight>,
    mut mats: benilla_world::model_render::M2BatchMaterials,
    anim_data: Option<Res<crate::units::creature_anim::AnimData>>,
    mut cams: BoothCams,
    window: Query<&Window, With<PrimaryWindow>>,
    device: Res<bevy::render::renderer::RenderDevice>,
    queue: Res<bevy::render::renderer::RenderQueue>,
    // One tuple for the 16-SystemParam ceiling.
    particle_assets: (
        ResMut<benilla_world::rig_palette::RigPalettes>,
        ResMut<benilla_world::rig_palette::RigPaletteMirrors>,
        ResMut<benilla_world::model_forms::ModelForms>,
        ResMut<Assets<Mesh>>,
        ResMut<benilla_world::instance_tint::InstanceTintMirrors>,
        ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
        ResMut<benilla_world::doodad_anim::TintAnimMaterials>,
        ResMut<benilla_world::mat_anim_table::MatAnimTable>,
        ResMut<benilla_world::mat_anim_table::MatAnimMirrors>,
    ),
) {
    let (
        mut palettes,
        mut mirrors,
        mut forms,
        mut mesh_assets,
        mut tint_mirrors,
        mut uv_reg,
        mut tint_reg,
        mut anim_table,
        mut anim_mirrors,
    ) = particle_assets;
    let Some(booth) = booths.0.get(GLUE_SLOT) else {
        return;
    };
    let Some(which) = preview.scene else {
        // Off the glue screens: tear the scene down and free the model.
        if scene.which.is_some() {
            commands.entity(scene.root).despawn_related::<Children>();
            // Strip the rig state (pose buffer, player, palette slot): the root outlives its bakes.
            super::clear_booth_rig(&mut commands, scene.root);
            scene.which = None;
            scene.handle = None;
            scene.spawned = false;
            scene.cam = None;
            scene.art = None;
            scene.viewport_aspect = None;
            scene.char_spot = Vec3::ZERO;
            scene.char_facing = Quat::IDENTITY;
            scene.char_scale = 1.0;
        }
        return;
    };

    // The frame box is set from the window alone, before a token resolves, so it neither moves
    // with the race nor flickers during a swap.
    if let Ok(w) = window.single() {
        // A stock pane is its own frame ([`pillarbox_glue_scene`]).
        let box_aspect =
            glue_box_aspect(w.width() / w.height().max(1.0)).filter(|_| preview.pane.is_none());
        if scene.viewport_aspect != box_aspect {
            scene.viewport_aspect = box_aspect;
        }
    }

    let token = which.token();
    let fog = preview.fog;
    // The ghost light fork (`0x4e3a20`, [`ghost_rig`]), shared by the scene, character and pet.
    let ghost = matches!(
        preview.look,
        Some(GlueLook::Select(l)) if l.flags & benilla_protocol::CHARACTER_FLAG_GHOST != 0
    );
    if scene.which != Some(which) {
        // The requested stage is not committed yet ([`commit_glue_stage`]): the standing one holds.
        return;
    }
    if scene.spawned && (scene.fog != fog || scene.stage != preview.stage) {
        // Same scene, other screen or a new instance of it: rebuild in place (the handle is
        // cached, so it respawns now).
        scene.spawned = false;
        commands.entity(scene.root).despawn_related::<Children>();
    } else if scene.spawned && (scene.ghost != ghost || scene.lights != preview.lights) {
        // The selection crossed the ghost bit, or the pane's lights changed: re-light in place, as
        // the reference's per-frame fill callback does (`0x4e3a20`); a respawn would restart the
        // stage's emitters.
        if let (Some(model), Some(light)) = (
            scene.handle.as_ref().and_then(|h| m2s.get(h)),
            scene.light.clone(),
        ) {
            let rig = stage_rig(&model.lights, &preview.lights, ghost);
            scene_light_blob(&rig, fog).write(&queue, &light);
            scene.ghost = ghost;
            scene.lights = preview.lights.clone();
            // The character and the pet draw with the rewritten buffer as it is.
            scene.rev += 1;
            info!(
                "glue scene: re-lit{} — ambient {:?}, {} directional, {} point light(s)",
                if ghost { " (ghost)" } else { "" },
                rig.ambient,
                rig.suns.len(),
                rig.points.len(),
            );
        }
    }
    if !scene.spawned {
        let Some(model) = scene.handle.as_ref().and_then(|h| m2s.get(h)) else {
            return; // still loading (the flat page shows in the meantime)
        };
        if booth_light.studio.buffer.is_none() {
            return; // headless: no booth pipeline, no scene
        }
        // The scene's light, in its own buffer so the portraits' studio light is untouched.
        let stage = attachment_point(&model.skeleton, &model.attachments, 0).unwrap_or(Vec3::ZERO);
        // The stage's frame, not just its point ([`stage_frame`]).
        let (stage_facing, stage_scale) = model
            .attachments
            .iter()
            .find(|a| a.id == 0)
            .map_or((Quat::IDENTITY, 1.0), |a| stage_frame(model, a.bone));
        let rig = stage_rig(&model.lights, &preview.lights, ghost);
        let blob = scene_light_blob(&rig, fog);
        let light = scene
            .light
            .get_or_insert_with(|| blob.create(&device, "wow_create_scene_light"))
            .clone();
        // The scene's rigs skin from this buffer's palette region.
        mirrors.0.insert("glue_scene", light.clone());
        // The per-instance tint region: the glue character's modulate colour is read from here.
        tint_mirrors.0.insert("glue_scene", light.clone());
        // The mat-anim delta table: the scene's materials sample `matanim[slot]` from this buffer.
        // The round portraits stay off it ([`MatAnimMirrors`]): a bake photographs one instant.
        anim_mirrors.0.insert("glue_scene", light.clone());
        blob.write(&queue, &light);
        scene.fog = fog;
        scene.stage = preview.stage;
        scene.ghost = ghost;
        scene.lights = preview.lights.clone();
        let (ambient, direct) = blob.probe_light();
        info!(
            "create scene: UI_{token} rig — ambient {ambient:.2?}, direct {direct:.2?}, {} point \
             light(s)",
            blob.point_count(),
        );
        // Built now: one backdrop model, the booth-lane exception to the paced rule.
        let scene_handle = scene
            .handle
            .as_ref()
            .expect("scene.handle is Some — `model` above came from it");
        forms.ensure_now_rigged(scene_handle, &model.submeshes, &mut mesh_assets);
        let built = forms.slices(scene_handle);
        let (stat_forms, skin_forms) = (built.stat, built.skin.unwrap_or(&[]));
        // A batch on a split billboard bone is a card: its mesh is centred on the bone's pivot,
        // seated under the bone and faced to the booth camera (the snow sheets, `LockZ`).
        let mut scene_parts: Vec<BoothPart> = Vec::new();
        let mut scene_cards: Vec<BoothBillboardSpec> = Vec::new();
        for (pi, s) in model.submeshes.iter().enumerate() {
            // The authored order; the transparent pass ranks the scene's batches by their keys
            // (`benilla_world::model_render::M2BatchSort`).
            let order = u16::try_from(pi + 1).unwrap_or(u16::MAX);
            let batch = mats.off_world_variants(s, s.texture.clone(), order, &light, true);
            let (material, blend, zfill) = (batch.steady, batch.blend, batch.zfill);
            // Texture transforms and M2Color tints run live, as in the reference's per-frame
            // animate kernel. Every glue model's loops are shared, none per-placement, so
            // `host: None` is exact. The blend twin is on the same lane, registered with it.
            let loops = benilla_world::doodad_anim::UvLoops::of(s);
            let mut mat_anim = false;
            // A batch that already blends or multiplies is its own twin: register its id once.
            let (steady_id, blend_id) = (material.id(), blend.id());
            let ids = [steady_id, blend_id];
            let id_count = if steady_id == blend_id { 1 } else { 2 };
            if loops.animates() {
                for &id in &ids[..id_count] {
                    benilla_world::doodad_anim::register_entity_uv(
                        &mut uv_reg,
                        &mut anim_table,
                        mats.materials(),
                        id,
                        &loops,
                        None,
                    );
                }
                mat_anim = true;
            }
            if let Some(rgb) = s.rgb_anim.as_ref().filter(|a| a.period > 0.0) {
                for &id in &ids[..id_count] {
                    benilla_world::doodad_anim::register_tint(
                        &mut tint_reg,
                        &mut anim_table,
                        mats.materials(),
                        id,
                        benilla_world::doodad_anim::TintLoop::Shared(rgb.clone()),
                    );
                }
                mat_anim = true;
            }
            let twins = BoothTwins {
                blend: Some(blend),
                zfill,
            };
            let static_mesh = stat_forms
                .get(pi)
                .map(|(h, _)| h.clone())
                .unwrap_or_default();
            if let Some(bb) = &s.geometry.billboard {
                scene_cards.push(BoothBillboardSpec {
                    sort: s.geometry.sort,
                    attached: false,
                    mesh: static_mesh,
                    material,
                    bone: bb.bone,
                    offset: Vec3::ZERO,
                    kind: bb.kind,
                    twins: twins.clone(),
                    alpha_anim: s.alpha_anim.clone(),
                    mat_anim,
                });
                continue;
            }
            scene_parts.push(BoothPart {
                sort: s.geometry.sort,
                skinned: skin_forms.get(pi).cloned(),
                static_mesh,
                material,
                // The scene's authored per-batch alpha (UI_Tauren's 0.55 corner vignette).
                alpha_anim: s.alpha_anim.clone(),
                twins,
                mat_anim,
            });
        }
        info!(
            "create scene: UI_{token} material lane — {} of {} batches animate (UV/tint registered), \
             {} combine ({} with a second UV set)",
            scene_parts.iter().filter(|p| p.mat_anim).count()
                + scene_cards.iter().filter(|c| c.mat_anim).count(),
            scene_parts.len() + scene_cards.len(),
            model
                .submeshes
                .iter()
                .filter(|s| s.geometry.combiner.is_some())
                .count(),
            model
                .submeshes
                .iter()
                .filter(|s| !s.geometry.uvs2.is_empty())
                .count(),
        );
        let mut scene_rig = spawn_booth_model(
            &mut commands,
            &mut palettes,
            scene.root,
            booth.layer.clone(),
            &scene_parts,
            &[],
            Some((
                &model.skeleton,
                &model.inverse_bindposes,
                model.animations.as_ref(),
            )),
            anim_data.as_deref().map(|a| &a.0),
            BoothMotion::Loop, // sequence 0 loops: flags wave, clouds drift
            [false, false],    // the backdrop scene has no hands to grip
            &scene_cards,
            BoothInstance::default(),
        );
        // The scene's own emitters, fogged by the scene's buffer: the ModelFFX fog covers them.
        let (emitters, fx_frames) = super::spawn_booth_own_emitters(
            &mut commands,
            &mut scene_rig,
            scene.root,
            &booth.layer,
            Some(&light),
            // One authored clip loops forever, as a doodad's does.
            benilla_world::particles::EmitClock::Pinned,
            &model.emitters,
        );
        if emitters > 0 {
            info!(
                "create scene: UI_{token} — {emitters} particle emitter(s) up \
                 ({fx_frames} on a billboard frame)"
            );
        }
        scene_rig.finish(&mut commands);
        scene.spawned = true;
        scene.cam = model.camera0;
        scene.art = benilla_formats::shipped_glue_art_extent(token);
        if let (Some(art), Some(cam)) = (scene.art, model.camera0.as_ref()) {
            let t0 = benilla_formats::authored_half_height(cam.fov);
            // Where the frame's edge lands on this stage's art.
            let frame = super::framing::GLUE_BOX_ASPECT * super::framing::glue_zoom_floor(cam.fov);
            info!(
                "create scene: UI_{token} art extent — half_w {:.4} (widens to {:.2}:1), half_h {:.4} \
                 (opens to 1:{:.2}); the frame ends at {frame:.4} — {}",
                art.half_w,
                art.half_w / t0,
                art.half_h,
                art.half_h / (t0 * GLUE_AUTHORED_ASPECT),
                if frame <= art.half_w.max(t0 * GLUE_AUTHORED_ASPECT) {
                    "inside the art"
                } else {
                    "PAST the art (void at the frame's edges)"
                },
            );
        }
        scene.char_spot = stage;
        scene.char_facing = stage_facing;
        scene.char_scale = stage_scale;
        // The pet's seat: attachment 1, frame and all.
        scene.pet_spot =
            attachment_point(&model.skeleton, &model.attachments, 1).unwrap_or(Vec3::ZERO);
        let (pet_facing, pet_stage_scale) = model
            .attachments
            .iter()
            .find(|a| a.id == 1)
            .map_or((Quat::IDENTITY, 1.0), |a| stage_frame(model, a.bone));
        scene.pet_facing = pet_facing;
        scene.pet_stage_scale = pet_stage_scale;
        scene.rev += 1; // the character and pet re-seat (`sync_glue_units`' key)
        info!(
            "create scene: UI_{token} up — {} submeshes, camera {} stage {:?} facing {:.2}° \
             scale {:.3}",
            model.submeshes.len(),
            scene.cam.is_some(),
            scene.char_spot,
            scene.char_facing.to_euler(EulerRot::YXZ).0.to_degrees(),
            scene.char_scale,
        );
        // Seat the character at the current facing (the yaw path below runs only on a change).
        apply_yaw(
            &mut commands,
            booth.root,
            scene.char_spot,
            scene.char_facing,
            scene.char_scale,
            preview.yaw,
        );
    }
    // The authored camera owns the booth camera while the scene shows, every frame.
    if let Some(cam) = scene.cam {
        let aspect = window
            .single()
            .map(|w| w.width() / w.height().max(1.0))
            .unwrap_or(4.0 / 3.0);
        let fwd = (cam.target - cam.eye).normalize_or_zero();
        let up = Quat::from_axis_angle(fwd, cam.roll) * Vec3::Y;
        // The record fov is diagonal. A stock pane converts it at the pane's own aspect, as the
        // reference does; the pane-less [`glue_scene_framing`] holds the authored 4:3 view
        // box instead (the Deviation is stated there). Far is kept generous (27.8 authored on Orc).
        let pane = window
            .single()
            .ok()
            .zip(preview.pane)
            .and_then(|(w, pane)| stock_pane_view(w.physical_width(), w.physical_height(), pane));
        let vert_fov = scene_vert_fov(cam.fov, aspect, scene.art, pane);
        let rig = (
            Transform::from_translation(cam.eye).looking_at(cam.target, up),
            Projection::from(PerspectiveProjection {
                fov: vert_fov,
                near: cam.near,
                far: cam.far.max(1000.0),
                ..default()
            }),
        );
        aim(&mut cams, GLUE_SLOT, &rig);
    }
}

/// The scene camera's vertical opening for its record's diagonal `fov`: at a stock pane's own
/// aspect by the reference's law, else the pane-less [`glue_scene_framing`] for the window.
fn scene_vert_fov(
    fov: f32,
    window_aspect: f32,
    art: Option<ArtExtent>,
    pane: Option<super::framing::PaneView>,
) -> f32 {
    match pane {
        Some(view) => diag_to_vert(fov, view.aspect),
        None => glue_scene_framing(fov, window_aspect, art),
    }
}

/// Set the glue booth camera's viewport: a stock pane's rect ([`stock_pane_view`]), else the
/// pane-less pillarbox to [`CreateScene::viewport_aspect`], black either side; writes only on change.
pub(super) fn pillarbox_glue_scene(
    scene: Res<CreateScene>,
    preview: Res<GluePreview>,
    window: Query<&Window, With<PrimaryWindow>>,
    mut cams: BoothCams,
) {
    let Ok(w) = window.single() else {
        return;
    };
    let full_h = w.physical_height().max(1);
    let viewport = match preview.pane {
        Some(pane) => {
            stock_pane_view(w.physical_width(), full_h, pane).map(|view| bevy::camera::Viewport {
                physical_position: view.position,
                physical_size: view.size,
                ..default()
            })
        }
        // The centred box ([`glue_box_physical`]).
        None => glue_box_physical(w.physical_width(), full_h, scene.viewport_aspect).map(
            |(x, box_w)| bevy::camera::Viewport {
                physical_position: UVec2::new(x, 0),
                physical_size: UVec2::new(box_w, full_h),
                ..default()
            },
        ),
    };
    for (booth, _, mut lens, global, mut cam, mut frustum) in &mut cams {
        if booth.0 != GLUE_SLOT {
            continue;
        }
        // The box clamped to the window, the target of the UI camera that grounds on this scene.
        let target = benilla_world::camera_step::window_info(w);
        let mut viewport = viewport.clone();
        if let Some(v) = viewport.as_mut() {
            v.clamp_to_size(target.physical_size);
        }
        let resized = !benilla_world::camera_step::same_target(
            Some(&target),
            cam.computed.target_info.as_ref(),
        );
        let same = match (&cam.viewport, &viewport) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.physical_position == b.physical_position && a.physical_size == b.physical_size
            }
            _ => false,
        };
        if !same || resized {
            cam.viewport = viewport;
            // The model frame draws in this paint (`0x4a8720`), after Bevy's passes: the lens fits
            // the new box, and the frustum follows, here.
            crate::ui::model_frame::fit_view(
                &mut cam,
                &mut lens,
                &global,
                &mut frustum,
                Some(target),
            );
        }
    }
}

/// One model the glue frame stands, kept while its screen stands: the create screen's character,
/// or a roster record's character and pet, which the record keeps once built and reuses on its next
/// selection (`record+0x188`, `+0x18c`; `0x4e3d61` jumps over the build when `+0x188` is set).
struct GlueStanding {
    key: GlueModelKey,
    /// The look it was built for: a select record built for another look is built again; a
    /// create character takes a new look in place.
    built_for: GlueLook,
    /// The character's frame unit, under the booth's root, which yaws.
    unit: Entity,
    /// The look last given to [`Self::unit`].
    look: crate::units::entities::frame_scene::FrameLook,
    /// The pet's seat under [`CreateScene::pet_root`], which holds the pet's size, and its frame
    /// unit under the seat.
    pet: Option<(Entity, Entity)>,
    /// Hidden and parked while another record shows.
    parked: bool,
}

/// The glue frame's units ([`sync_glue_units`]): every model built for the screen, and the one
/// shown.
#[derive(Resource, Default)]
pub(crate) struct GlueHost {
    standing: Vec<GlueStanding>,
    shown: Option<GlueModelKey>,
    /// The roster free the standing records' models were built after ([`GluePreview::roster`]).
    roster: u64,
}

impl GlueHost {
    /// The shown model's character unit.
    pub(crate) fn shown_unit(&self) -> Option<Entity> {
        let key = self.shown?;
        self.standing.iter().find(|s| s.key == key).map(|s| s.unit)
    }
}

/// The ghost kit's whole-model tint on a glue character ([`GhostKit::tint`]), packed.
#[derive(Component, Clone, Copy)]
pub(crate) struct GlueGhostTint(u32);

/// A ghost record's kit models ([`GhostEffect`]), waiting for its character's model to be built
/// ([`hang_glue_ghost_kits`]).
#[derive(Component, Clone, PartialEq, Debug)]
pub(crate) struct GlueKitModels(Vec<GhostEffect>);

/// The visibility of a standing model's roots and billboard cards ([`set_shown`]).
type ShownVis<'w, 's> = Query<'w, 's, &'static Visibility>;

/// Despawns a standing model: its character and its pet, with their billboard cards in the same
/// frame, as a frame's copy goes ([`super::CopyCards::retire`]).
fn release(commands: &mut Commands, s: GlueStanding, cards: &super::CopyCards) {
    cards.retire(commands, s.unit);
    if let Some((seat, _)) = s.pet {
        cards.retire(commands, seat);
    }
}

/// Hides or shows a standing model, parking its rigs (the unit's and each posed item's) while
/// hidden. Its billboard cards are roots of their own, so they take the model's visibility here,
/// each frame, as the cards of a model still building appear. Only a visibility that differs is
/// written: an insert marks it changed, and every standing model's tree would be walked again each
/// frame by what follows a change (the parent-to-child visibility pass, the parking sweep). A
/// root not in the world yet (spawned this frame) takes it.
fn set_shown(
    commands: &mut Commands,
    s: &mut GlueStanding,
    shown: bool,
    rigs: &super::CopyRigs,
    (cards, vis_of): (&super::CopyCards, &ShownVis),
) {
    let vis = if shown {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    let roots = [Some(s.unit), s.pet.map(|(seat, _)| seat)];
    for root in roots.into_iter().flatten() {
        if vis_of.get(root).is_ok_and(|v| *v == vis) {
            continue;
        }
        commands.entity(root).try_insert(vis);
    }
    let models = [Some(s.unit), s.pet.map(|(seat, _)| seat)];
    for model in models.into_iter().flatten() {
        for card in cards.of(model) {
            if vis_of.get(card).is_ok_and(|v| *v != vis) {
                commands.entity(card).try_insert(vis);
            }
        }
    }
    let park = !shown;
    if s.parked == park {
        return;
    }
    s.parked = park;
    let mut all = rigs.of(s.unit);
    if let Some((_, pet)) = s.pet {
        all.extend(rigs.of(pet));
    }
    for rig in all {
        if park {
            commands
                .entity(rig)
                .try_insert(benilla_world::rig_anim::AnimParked);
        } else {
            commands
                .entity(rig)
                .try_remove::<benilla_world::rig_anim::AnimParked>();
        }
    }
}

/// Stands the glue screens' character and pet as frame units of the glue frame's scene, built by
/// the world's dressing path ([`GlueUnits`] holds what the look asks for):
///
/// - the character is a [`crate::units::entities::frame_scene::FrameLook`] unit under the booth's
///   root, which sits on the scene's attachment 0 and alone takes the facing (`0x4e0160`,
///   `0x4e2e70`: `0x8251d0` on the character model only);
/// - the select pet is a creature unit, dressed by its display (`0x4f20c0` at `0x4e434c`), under a
///   seat that holds its size, under the pet's root on attachment 1, which never turns;
/// - a dial step or randomize gives the create character its new look in place (`0x4e01f0`,
///   `0x4e17f0` -> `0x4e6ae0`); a race, sex or class change builds a new model (`0x4e1540`,
///   `0x4e1740`, `0x4e20b0` -> `0x4e13a0`), armed on Stand's first variation (`0x4e1460`);
/// - a roster record keeps the character and pet its first selection built, hidden while another
///   record shows, reused on its next (`0x4e3d61`); leaving the select screen, and every free of
///   the records (the list ask, the teardown and each load, an identical list's too:
///   `0x4e37e0(0)` at `0x4e4537`, `0x4e47f7`, `0x4e4622`), frees them all;
/// - a ghost record's character takes the kit's alpha and tint, and hangs its models
///   ([`crate::units::entities::frame_scene::FrameKitModels`]); a pet takes its display's alpha.
///
/// A new model is built at once but shown only once the stage it stands on is committed
/// ([`PendingSwap`]), which waits on the stage's art alone. The old model goes as the new one is
/// set and the new one draws once it is built, as the glue
/// builds free or detach the old model before an asynchronous load (`0x4e13df`, `0x4e3d1c`, then
/// `0x81f8f0`, flags 0): an uncached model leaves the frame without a character until it lands.
/// The look is published in the pass that reads it (`build_glue_units`), so a click's frame
/// releases or hides the old model and shows a kept record again; a new unit is built by the
/// world's build pass, which runs in the next frame's update.
/// A model's billboard cards hide, show and go with it ([`super::CopyCards`]); a hidden model, out
/// of its frame's walk, steps and draws no effects ([`benilla_world::scene_list::FrameReach`]).
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(super) fn sync_glue_units(
    mut commands: Commands,
    preview: Res<GluePreview>,
    units: Res<GlueUnits>,
    mut host: ResMut<GlueHost>,
    mut booths: ResMut<Booths>,
    scene: Option<Res<CreateScene>>,
    creatures: Option<Res<Creatures>>,
    mut cams: BoothCams,
    rigs: super::CopyRigs,
    (cards, vis_of): (super::CopyCards, ShownVis),
    mut last: Local<Option<(f32, u64, bool)>>,
) {
    use crate::units::entities::frame_scene::{self, FrameClock};
    let Some(booth) = booths.0.get_mut(GLUE_SLOT) else {
        return;
    };
    let host = &mut *host;
    // Off the glue screens: every model goes.
    if preview.scene.is_none() {
        for s in host.standing.drain(..) {
            release(&mut commands, s, &cards);
        }
        host.shown = None;
        booth.copy = None;
        booth.rigged = false;
        *last = None;
        return;
    }
    // Leaving the select screen, its list emptying, or any free of every record (the list ask,
    // the teardown, the load: `0x4e37e0(0)` at `0x4e4537`, `0x4e47f7`, `0x4e4622`, which releases
    // each record's pet at `0x4e38a0` and frees its character at `0x4e38b0`) frees the records'
    // models, so a record the new list holds as it was is built again from Stand's start.
    let refreshed = host.roster != preview.roster;
    host.roster = preview.roster;
    if refreshed || !matches!(preview.look, Some(GlueLook::Select(_))) {
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut host.standing)
            .into_iter()
            .partition(|s| matches!(s.key, GlueModelKey::Select { .. }));
        host.standing = kept;
        if matches!(host.shown, Some(GlueModelKey::Select { .. })) {
            host.shown = None;
        }
        for s in gone {
            release(&mut commands, s, &cards);
        }
    }
    // The model the look asks for, built (hidden) as soon as its want is.
    let want = units
        .char
        .as_ref()
        .filter(|_| units.look.is_some() && units.look == preview.look);
    if let (Some(want), Some(look)) = (want, units.look) {
        let at = host.standing.iter().position(|s| s.key == want.key);
        let stale = at.is_some_and(|i| {
            let s = &host.standing[i];
            matches!(s.key, GlueModelKey::Select { .. }) && s.built_for != look
        });
        if stale {
            let s = host.standing.remove(at.expect("a stale model stands"));
            if host.shown == Some(s.key) {
                host.shown = None;
            }
            release(&mut commands, s, &cards);
        }
        match host.standing.iter_mut().find(|s| s.key == want.key) {
            Some(s) => {
                if s.look != want.look {
                    // A dial step or randomize: the same model, re-dressed (`0x4e6ae0`).
                    commands.entity(s.unit).try_insert(want.look);
                    s.look = want.look;
                    s.built_for = look;
                }
            }
            None => {
                let unit = frame_scene::spawn_look_unit(
                    &mut commands,
                    want.look,
                    booth.layer.clone(),
                    FrameClock::Live,
                    booth.root,
                );
                // Shown once its stage is committed.
                commands.entity(unit).insert(Visibility::Hidden);
                if want.first_variation {
                    commands
                        .entity(unit)
                        .insert(frame_scene::FrameFirstVariation);
                }
                if let Some((kit, models)) = &want.ghost {
                    if kit.alpha < 1.0 {
                        commands
                            .entity(unit)
                            .insert(benilla_world::model_fade::ModelFade(kit.alpha));
                    }
                    commands
                        .entity(unit)
                        .insert(GlueGhostTint(benilla_world::instance_tint::pack(kit.tint)));
                    if !models.is_empty() {
                        commands.entity(unit).insert(GlueKitModels(models.clone()));
                    }
                }
                let pet = units.pet.filter(|_| scene.is_some()).map(|p| {
                    let root = scene.as_deref().expect("a scene stands").pet_root;
                    let seat = commands
                        .spawn((
                            Transform::from_scale(Vec3::splat(p.scale.max(0.01))),
                            Visibility::Hidden,
                            booth.layer.clone(),
                            ChildOf(root),
                        ))
                        .id();
                    let pet = frame_scene::spawn_creature_unit(
                        &mut commands,
                        frame_scene::FrameCreature {
                            display_id: p.display_id,
                            layer: booth.layer.clone(),
                            clock: FrameClock::Live,
                            dress: frame_scene::CreatureDress::Skins,
                        },
                        seat,
                    );
                    if p.alpha < 1.0 {
                        commands
                            .entity(pet)
                            .insert(benilla_world::model_fade::ModelFade(p.alpha));
                    }
                    (seat, pet)
                });
                if let GlueModelKey::Create { .. } = want.key {
                    // A race, sex or class change makes a new model: the old one goes once the
                    // new one's stage is committed.
                    host.standing.retain(|s| {
                        let keep = !matches!(s.key, GlueModelKey::Create { .. })
                            || host.shown == Some(s.key);
                        if !keep {
                            // Replaced before it showed: it goes at once.
                            cards.retire(&mut commands, s.unit);
                        }
                        keep
                    });
                }
                host.standing.push(GlueStanding {
                    key: want.key,
                    built_for: look,
                    unit,
                    look: want.look,
                    pet,
                    parked: false,
                });
            }
        }
    }
    // `commit_glue_stage` runs first and commits a stage once its art is in, so a standing stage
    // matching the request means the asked-for model may show ([`PendingSwap`]).
    let staged = scene.as_deref().is_none_or(|s| s.which == preview.scene);
    let next = if !staged {
        host.shown
    } else if units.look == preview.look {
        units.char.as_ref().map(|c| c.key)
    } else if preview.look.is_none() {
        None
    } else {
        // The asked-for look is not built yet: the stage keeps what stands.
        host.shown
    };
    let changed = next != host.shown;
    if changed {
        // A create character goes as another model shows: a new race, sex or class's, or the
        // next screen's.
        if let Some(old @ GlueModelKey::Create { .. }) = host.shown {
            if let Some(i) = host.standing.iter().position(|s| s.key == old) {
                let s = host.standing.remove(i);
                release(&mut commands, s, &cards);
            }
        }
        host.shown = next;
    }
    // Off the create screen, a create character that never showed goes too.
    if !matches!(preview.look, Some(GlueLook::Create(_))) {
        let shown = host.shown;
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut host.standing)
            .into_iter()
            .partition(|s| matches!(s.key, GlueModelKey::Create { .. }) && Some(s.key) != shown);
        host.standing = kept;
        for s in gone {
            release(&mut commands, s, &cards);
        }
    }
    for s in host.standing.iter_mut() {
        let shown = Some(s.key) == host.shown;
        set_shown(&mut commands, s, shown, &rigs, (&cards, &vis_of));
    }
    let shown_unit = host.shown_unit();
    booth.copy = shown_unit;
    booth.rigged = shown_unit.is_some();
    if changed {
        booth.parked = false;
        booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
    }
    // The pet's root on the scene's attachment 1, its whole frame; hidden with no stage up, as
    // nothing stands on it then.
    if let Some(scene) = scene.as_deref() {
        let spawned = scene.spawned;
        let (yaw, rev) = (preview.yaw, scene.rev);
        if *last != Some((yaw, rev, spawned)) {
            commands.entity(scene.pet_root).insert((
                Transform::from_translation(scene.pet_spot)
                    .with_rotation(scene.pet_facing)
                    .with_scale(Vec3::splat(scene.pet_stage_scale)),
                if spawned {
                    Visibility::Visible
                } else {
                    Visibility::Hidden
                },
            ));
            // The character stands on the stage's attachment 0: while the stage's art is still
            // coming, the frame's walk passes over it and all on it (`0x828a12`), so their effects
            // hold ([`benilla_world::scene_list::FrameUnloaded`]).
            if spawned {
                commands
                    .entity(booth.root)
                    .try_remove::<benilla_world::scene_list::FrameUnloaded>();
            } else {
                commands
                    .entity(booth.root)
                    .try_insert(benilla_world::scene_list::FrameUnloaded);
            }
            let (spot, stage, stage_scale) = if spawned {
                (scene.char_spot, scene.char_facing, scene.char_scale)
            } else {
                (Vec3::ZERO, Quat::IDENTITY, 1.0)
            };
            apply_yaw(&mut commands, booth.root, spot, stage, stage_scale, yaw);
            *last = Some((yaw, rev, spawned));
        }
    } else if last.is_none_or(|(yaw, _, _)| yaw != preview.yaw) {
        commands
            .entity(booth.root)
            .try_remove::<benilla_world::scene_list::FrameUnloaded>();
        apply_yaw(
            &mut commands,
            booth.root,
            Vec3::ZERO,
            Quat::IDENTITY,
            1.0,
            preview.yaw,
        );
        *last = Some((preview.yaw, 0, false));
    }
    // The fallback framing with no scene up: the model's `<PlayerModel>` pane camera, as it
    // shows only for the frames before the scene's camera takes over.
    if changed && !scene.as_deref().is_some_and(|s| s.spawned) {
        let anchors = host
            .standing
            .iter()
            .find(|s| Some(s.key) == host.shown)
            .and_then(|s| creatures.as_deref()?.display_anchors(s.look.display_id));
        if let Some(anchors) = anchors {
            let (t, _) = body_frame(&anchors, 1.0);
            let record_fov = anchors
                .pane_camera
                .map_or(super::framing::PANE_FIXED_FOV, |c| c.fov);
            aim(
                &mut cams,
                GLUE_SLOT,
                &(
                    t,
                    Projection::from(PerspectiveProjection {
                        fov: diag_to_vert(record_fov, PORTRAIT_ASPECT),
                        near: 0.02,
                        far: 100.0,
                        ..default()
                    }),
                ),
            );
        }
    }
}

/// Writes a ghost record's whole-model tint ([`GhostKit::tint`]) onto every rig slot in its glue
/// character's tree, every frame after the units' own tint pass, which writes identity on a new
/// rig slot. The reference composes the character's colour into each model attached to it
/// (`0x82e241`-`0x82e2a0`: the child's own `+0x180..` times its parent's), so the walk takes each
/// slot under the unit, whether or not a pose drives it: the body's, a posed item's, a resting
/// item's own rider slot, and the kit model's rig. A model whose file has the global flag `0x4`
/// keeps its own colour and takes none of its parent's (`0x82e1d0`), so the walk stops at an
/// [`OwnLook`](benilla_world::model_fade::OwnLook) root and leaves its tree at identity. An item
/// drawn as a row of the wearer's slot, or at its static mesh, carries the wearer's slot already
/// (`MeshTag` from the item spawn), so the body's word reaches it, an `OwnLook` one's too. The
/// kit's tint lands at once, with none of the world aura's ramp (the select build applies the kit
/// to the model at `0x4e40c3`).
pub(super) fn tint_glue_ghosts(
    ghosts: Query<(Entity, &GlueGhostTint)>,
    children: Query<&Children>,
    skins: Query<&benilla_world::rig_palette::RigSkin>,
    own_look: Query<(), With<benilla_world::model_fade::OwnLook>>,
    mut tints: ResMut<benilla_world::instance_tint::InstanceTints>,
) {
    for (unit, tint) in &ghosts {
        let mut stack = vec![unit];
        while let Some(e) = stack.pop() {
            if own_look.contains(e) {
                continue;
            }
            if let Ok(skin) = skins.get(e) {
                tints.set(skin.slot, tint.0);
            }
            if let Ok(c) = children.get(e) {
                stack.extend(c.iter());
            }
        }
    }
}

/// Hangs a ghost record's kit models on its glue character once its model is built, each at its
/// point (`0x4e2c30`): a model whose point the character's model lacks hangs nothing
/// (`0x8273d0` at `0x4e2c3e` -> `0x4e2cd5`), where a copy's effect model, which hung at that point
/// on its source, would fall back to the copy's root
/// ([`crate::units::entities::frame_scene::hang_frame_kit_models`]).
pub(super) fn hang_glue_ghost_kits(
    mut commands: Commands,
    units: Query<
        (
            Entity,
            &GlueKitModels,
            Option<&crate::units::entities::BoneAttach>,
        ),
        With<crate::units::entities::VisualAttached>,
    >,
) {
    for (unit, kit, bones) in &units {
        let hung: Vec<_> = kit
            .0
            .iter()
            .filter(|m| bones.is_some_and(|b| b.points.contains_key(&m.attach)))
            .map(|m| (m.path.clone(), Some(m.attach), m.scale))
            .collect();
        let mut e = commands.entity(unit);
        e.remove::<GlueKitModels>();
        if !hung.is_empty() {
            e.insert(crate::units::entities::frame_scene::FrameKitModels(hung));
        }
    }
}

/// Registers a relit batch's texture transform and tint on the UV and tint lane, on its
/// steady material and its blend twin alike, as the scene's batches are. `true` when the part must
/// carry the draw gate's marker.
pub(super) fn register_preview_loops(
    loops: &PreviewLoops,
    material: &Handle<WowModelMaterial>,
    twins: &BoothTwins,
    (uv_reg, tint_reg, table): (
        &mut benilla_world::doodad_anim::UvAnimMaterials,
        &mut benilla_world::doodad_anim::TintAnimMaterials,
        &mut benilla_world::mat_anim_table::MatAnimTable,
    ),
    materials: &mut Assets<WowModelMaterial>,
) -> bool {
    // A batch that already blends is its own twin: one id.
    let steady = material.id();
    let blend = twins
        .blend
        .as_ref()
        .map(|b| b.id())
        .filter(|&b| b != steady);
    let ids = std::iter::once(steady).chain(blend);
    if let Some(uv) = &loops.uv {
        for id in ids.clone() {
            benilla_world::doodad_anim::register_entity_uv(uv_reg, table, materials, id, uv, None);
        }
    }
    if let Some(rgb) = &loops.rgb {
        for id in ids {
            benilla_world::doodad_anim::register_tint(
                tint_reg,
                table,
                materials,
                id,
                benilla_world::doodad_anim::TintLoop::Shared(rgb.clone()),
            );
        }
    }
    loops.uv.is_some() || loops.rgb.is_some()
}

/// Seat the model root on the stage `spot` in the stage's frame, facing `yaw` (the reference's
/// `Model:SetRotation`, about the root's own origin).
fn apply_yaw(
    commands: &mut Commands,
    root: Entity,
    spot: Vec3,
    stage: Quat,
    stage_scale: f32,
    yaw: f32,
) {
    commands.entity(root).insert(
        Transform::from_translation(spot)
            .with_rotation(stage * Quat::from_rotation_y(yaw))
            .with_scale(Vec3::splat(stage_scale)),
    );
}

/// The stage's authored frame: the constant rotation and uniform scale parked on attachment
/// `bone`'s chain. The reference composes an attachment's whole frame, not only its point.
/// `UI_Human` keys its stage bones with a constant −16.5° yaw to face its off-axis camera; the
/// other race scenes leave them unrotated. The scale is uniform on every shipped scene, so `x`
/// stands for it.
fn stage_frame(model: &M2Model, bone: u16) -> (Quat, f32) {
    let Some(anims) = model.animations.as_ref() else {
        return (Quat::IDENTITY, 1.0);
    };
    let mut rot = Quat::IDENTITY;
    let mut scale = 1.0;
    let mut idx = bone;
    // Cycle-guarded by the joint count, as the pivot walk is.
    for _ in 0..=model.skeleton.joints.len() {
        if let Some(g) = anims.global_bones.iter().find(|g| g.bone == idx) {
            // `t = 0`: these are parked keys, and no stage bone animates.
            if let Some(c) = g.rotation.as_ref() {
                rot = c.sample(0.0) * rot;
            }
            if let Some(c) = g.scale.as_ref() {
                scale *= c.sample(0.0).x;
            }
        }
        let Some(joint) = model.skeleton.joints.get(usize::from(idx)) else {
            break;
        };
        match u16::try_from(joint.parent) {
            Ok(parent) => idx = parent,
            Err(_) => break, // -1 = root reached
        }
    }
    (rot, scale)
}

/// [`drive_create_test`] shows the scene alone, over the glue UI.
#[derive(Resource)]
pub(super) struct CreateTestShow;

/// The create preview instrument:
/// `WOW_CREATE_TEST="race,sex[,class,skin,face,hairStyle,hairColor,facialHair]"` sets the look
/// once and shows the bake full-screen. `class` defaults to 1 (Warrior), every dial to 0.
pub(super) fn drive_create_test(
    mut commands: Commands,
    mut preview: ResMut<GluePreview>,
    mut done: Local<bool>,
) {
    if *done {
        return;
    }
    *done = true;
    let Ok(spec) = std::env::var("WOW_CREATE_TEST") else {
        return;
    };
    let mut it = spec.split(',').map(|s| s.trim().parse::<u8>().unwrap_or(0));
    let mut next = |d: u8| it.next().unwrap_or(d);
    let look = CreateLook {
        race: next(1),
        sex: next(0),
        class: next(1),
        skin: next(0),
        face: next(0),
        hair_style: next(0),
        hair_color: next(0),
        facial_hair: next(0),
    };
    info!(
        "create-test: race {} sex {} class {} — skin {} face {} hair {} hairColor {} facial {}",
        look.race,
        look.sex,
        look.class,
        look.skin,
        look.face,
        look.hair_style,
        look.hair_color,
        look.facial_hair
    );
    preview.show_create(look.race, look);
    // Show the scene alone, so a live shot shows the body.
    commands.insert_resource(CreateTestShow);
}

/// [`drive_create_test`]'s scene marker over every 12340 layer and under the device cursor: the
/// scene's clear drops every quad under it ([`crate::ui::pass::ModelSlot::GlueScene`]).
pub(super) fn show_create_test(
    show: Option<Res<CreateTestShow>>,
    mut quads: ResMut<crate::ui::pass::UiQuads>,
) {
    if show.is_none() {
        return;
    }
    quads.overlays.push(crate::ui::pass::UiQuad {
        layer: crate::ui::screen_layer::ScreenLayer::CreateTest,
        model: Some(crate::ui::pass::ModelSlot::GlueScene),
        ..default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::ModelLight;
    use benilla_formats::M2Light;

    /// `GlueParent`'s rect on a window of `aspect` (`GlueParent.lua:78-84`): the whole screen up to
    /// 16:9, a centred 16:9 box past it; as window fractions from the top-left.
    fn glue_parent(aspect: f32) -> [f32; 4] {
        let bar = ((aspect - 16.0 / 9.0) / (2.0 * aspect)).max(0.0);
        [bar, 1.0 - bar, 0.0, 1.0]
    }

    const WINDOWS: [(u32, u32); 4] = [(1024, 768), (1280, 800), (1920, 1080), (2560, 1080)];

    /// The UI pass samples the scene's main texture while it draws into its own; one shared between
    /// the two is a validation error at the login screen.
    #[test]
    fn the_scene_camera_does_not_share_the_ui_cameras_texture() {
        use bevy::ecs::system::RunSystemOnce as _;
        let mut world = World::new();
        world.init_resource::<PortraitImages>();
        world.init_resource::<Booths>();
        world
            .run_system_once(
                |mut commands: Commands,
                 mut portraits: ResMut<PortraitImages>,
                 mut booths: ResMut<Booths>| {
                    spawn_glue_booth(&mut commands, &mut portraits, &mut booths);
                },
            )
            .unwrap();
        world
            .run_system_once(crate::ui::pass::spawn_ui_camera)
            .unwrap();
        world.flush();
        let key = |usages: &CameraMainTextureUsages, hdr: bool, msaa: &Msaa| {
            (usages.0, hdr, msaa.samples())
        };
        let mut scene = world.query_filtered::<(
            &CameraMainTextureUsages,
            Has<bevy::render::view::Hdr>,
            &Msaa,
        ), With<crate::ui::world_backdrop::SceneBackdrop>>();
        let mut ui = world.query_filtered::<(
            &CameraMainTextureUsages,
            Has<bevy::render::view::Hdr>,
            &Msaa,
        ), With<crate::ui::pass::PlayerUiCamera>>();
        let (u, h, m) = scene.single(&world).unwrap();
        let scene_key = key(u, h, m);
        let (u, h, m) = ui.single(&world).unwrap();
        assert_ne!(scene_key, key(u, h, m));
        assert!(h, "the UI camera's target is the plain format");
    }

    /// Under the stock screens the scene fills the pane, `GlueParent`'s rect, at the pane's
    /// aspect, `min(window, 16:9)`, through the diagonal law: no box inside it, and the only bars
    /// are outside `GlueParent`, at 21:9.
    #[test]
    fn a_stock_pane_frames_the_scene_at_its_own_aspect() {
        let fov = 1.0;
        for (w, h) in WINDOWS {
            let a = w as f32 / h as f32;
            let view = super::super::framing::stock_pane_view(w, h, glue_parent(a)).unwrap();
            let pane_w = (h as f32 * a.min(16.0 / 9.0)).round() as u32;
            assert_eq!(view.size, UVec2::new(pane_w, h), "{w}x{h}");
            assert_eq!(view.position, UVec2::new((w - pane_w) / 2, 0), "{w}x{h}");
            let want = a.min(16.0 / 9.0);
            assert!(
                (view.aspect - want).abs() < 1e-3,
                "{w}x{h}: {}",
                view.aspect
            );
            let vert = scene_vert_fov(fov, a, None, Some(view));
            let law = fov / (want * want + 1.0).sqrt();
            assert!((vert - law).abs() < 1e-3, "{w}x{h}: {vert} vs {law}");
        }
        // Not the pane-less held box: at 16:10 that opens wider than the law.
        let native = scene_vert_fov(fov, 1.6, None, None);
        assert!((native - fov / (1.6f32 * 1.6 + 1.0).sqrt()).abs() > 1e-2);
    }

    /// The booth camera's viewport is the stock pane's rect, no pillarbox inside it; the pane-less
    /// screens keep their pillarbox past [`super::super::framing::GLUE_BOX_ASPECT`].
    #[test]
    fn the_viewport_is_the_stock_pane_and_the_native_box_otherwise() {
        for stock in [true, false] {
            for (w, h) in WINDOWS {
                let a = w as f32 / h as f32;
                let mut app = App::new();
                let root = app.world_mut().spawn_empty().id();
                let pet = app.world_mut().spawn_empty().id();
                let mut scene = CreateScene::empty(root, pet);
                scene.viewport_aspect = glue_box_aspect(a).filter(|_| !stock);
                let preview = GluePreview {
                    pane: stock.then(|| glue_parent(a)),
                    ..GluePreview::default()
                };
                app.insert_resource(scene)
                    .insert_resource(preview)
                    .add_systems(Update, pillarbox_glue_scene);
                app.world_mut().spawn((
                    Window {
                        resolution: UVec2::new(w, h).into(),
                        ..default()
                    },
                    PrimaryWindow,
                ));
                let cam = app
                    .world_mut()
                    .spawn((
                        BoothCam(GLUE_SLOT.to_string()),
                        Camera::default(),
                        Projection::default(),
                    ))
                    .id();
                app.update();
                let vp = app
                    .world()
                    .get::<Camera>(cam)
                    .unwrap()
                    .viewport
                    .clone()
                    .map(|v| (v.physical_position, v.physical_size));
                let want = if stock {
                    let view = super::super::framing::stock_pane_view(w, h, glue_parent(a));
                    view.map(|v| (v.position, v.size))
                } else {
                    glue_box_physical(w, h, glue_box_aspect(a))
                        .map(|(x, bw)| (UVec2::new(x, 0), UVec2::new(bw, h)))
                };
                assert_eq!(vp, want, "stock {stock} {w}x{h}");
                if stock && a <= 16.0 / 9.0 {
                    assert_eq!(
                        vp,
                        Some((UVec2::ZERO, UVec2::new(w, h))),
                        "no bars at {w}x{h}"
                    );
                }
            }
        }
    }

    /// The glow a look leaves: a select build writes its own, and nobody standing keeps what the
    /// last build wrote until the screen's show puts the OnShow 0.30 back.
    #[test]
    fn an_empty_select_holds_the_last_builds_glow_until_the_screen_shows() {
        use benilla_world::ffx_glow::GlueFfx;
        let mut app = App::new();
        app.init_resource::<GluePreview>()
            .init_resource::<GlueFfx>()
            .add_systems(Update, sync_glue_ffx);
        let mut ghost = benilla_protocol::Character {
            flags: benilla_protocol::CHARACTER_FLAG_GHOST,
            ..crate::glue::char_select::test_character(1, "Boo")
        };
        let set = |app: &mut App, look: Option<GlueLook>, show: bool| {
            {
                let mut p = app.world_mut().resource_mut::<GluePreview>();
                p.look = look;
                if show {
                    p.shown += 1;
                }
            }
            app.update();
            *app.world().resource::<GlueFfx>()
        };
        assert_eq!(set(&mut app, None, true), GlueFfx::Shown);
        let ghost_look = GlueLook::Select(SelectLook::from(&ghost));
        assert_eq!(set(&mut app, Some(ghost_look), false), GlueFfx::SelectGhost);
        assert_eq!(
            set(&mut app, None, false),
            GlueFfx::SelectGhost,
            "a reload keeps it"
        );
        ghost.flags = 0;
        let living = GlueLook::Select(SelectLook::from(&ghost));
        assert_eq!(set(&mut app, Some(living), false), GlueFfx::SelectLiving);
        assert_eq!(set(&mut app, None, false), GlueFfx::SelectLiving);
        assert_eq!(
            set(&mut app, None, true),
            GlueFfx::Shown,
            "the show puts 0.30 back"
        );
        // A build in the show's own frame wins: it runs after the OnShow.
        assert_eq!(set(&mut app, Some(living), true), GlueFfx::SelectLiving);
    }

    /// A scene is its model's token, from the path the glue screens give the pane in any case or
    /// extension; `SetBackgroundModel`'s race remap lands on the same scenes.
    #[test]
    fn a_scene_is_named_by_its_models_token() {
        for scene in GlueScene::ALL {
            let token = scene.token();
            let path = format!("Interface\\Glues\\Models\\UI_{token}\\UI_{token}.mdx");
            assert_eq!(GlueScene::from_model_path(&path), Some(scene), "{path}");
        }
        assert_eq!(
            GlueScene::from_model_path("interface/glues/models/ui_nightelf/UI_NIGHTELF.M2"),
            Some(GlueScene::NightElf)
        );
        assert_eq!(GlueScene::from_model_path(""), None);
        assert_eq!(
            GlueScene::from_model_path("Interface\\Glues\\Models\\"),
            None
        );
        // Any other file is a scene of its own, loaded from the path the pane holds.
        let tbc =
            "Interface\\Glues\\Models\\UI_MainMenu_BurningCrusade\\UI_MainMenu_BurningCrusade.m2";
        let other = GlueScene::from_model_path(tbc).expect("a scene");
        assert_eq!(other, GlueScene::Other(tbc));
        assert_eq!(other.token(), "MainMenu_BurningCrusade");
        assert_eq!(other.model_path(), tbc);
        assert_eq!(
            GlueScene::from_model_path(&tbc.to_ascii_lowercase()),
            Some(other),
            "the same file in another case is the same scene"
        );
        let alt =
            GlueScene::from_model_path("Interface\\Glues\\Models\\UI_Alliance\\UI_Alliance2.m2");
        assert_eq!(alt.map(GlueScene::token), Some("Alliance2"));
        assert_eq!(
            GlueScene::from_model_path("Interface\\Glues\\Models\\Orc.mdx").map(GlueScene::token),
            Some("Orc")
        );
        assert_eq!(
            GlueScene::Human.model_path(),
            "Interface\\Glues\\Models\\UI_Human\\UI_Human.mdx"
        );
        assert_eq!(GlueScene::of_race(8), GlueScene::Orc);
        assert_eq!(GlueScene::of_race(7), GlueScene::Dwarf);
        assert_eq!(GlueScene::of_race(1), GlueScene::Human);
    }

    /// `petDisplayId == 0` is the client's whole gate: the server zeroes the triple for all but a
    /// living hunter or warlock (vmangos `Player::BuildEnumData`).
    #[test]
    fn a_pet_stands_only_for_a_select_look_whose_wire_named_one() {
        let mut c = benilla_protocol::Character {
            guid: 1,
            name: "Hunter".into(),
            race: 1,
            class: 3,
            gender: 0,
            skin: 0,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
            level: 60,
            zone: 0,
            map: 0,
            position: benilla_protocol::wire::Vector3d {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            flags: 0,
            customize_flags: 0,
            equipment: [benilla_protocol::CharEnumItem::default(); 19],
            bags: [benilla_protocol::CharEnumItem::default(); 4],
            pet_display_id: 517,
            pet_level: 60,
            pet_family: 1,
        };
        assert_eq!(
            GlueLook::Select(SelectLook::from(&c)).pet(),
            Some(PetLook {
                display_id: 517,
                level: 60,
                family: 1,
            }),
            "the roster row's whole pet triple rides the select look — the level and family are \
             its size, not decoration"
        );

        c.pet_display_id = 0;
        assert_eq!(
            GlueLook::Select(SelectLook::from(&c)).pet(),
            None,
            "a zeroed triple is 'no pet' — the only gate the client applies"
        );

        // The create screen: a character being built has no pet, whatever class is picked.
        let create = GlueLook::Create(CreateLook {
            race: 1,
            sex: 0,
            class: 3, // hunter
            skin: 0,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
        });
        assert_eq!(create.pet(), None);
    }

    fn light(
        light_type: u16,
        pos: [f32; 3],
        bone_z: [f32; 3],
        dif: [f32; 3],
        di: f32,
        amb: [f32; 3],
        ai: f32,
    ) -> ModelLight {
        ModelLight {
            def: M2Light {
                light_type,
                bone: -1,
                position: pos,
                bone_z,
                ambient_color: amb,
                ambient_intensity: ai,
                diffuse_color: dif,
                diffuse_intensity: di,
                attenuation_start: 2.0,
                attenuation_end: 5.0,
                visibility_off: false,
            },
            bone_pivot: [0.0; 3],
            anim: None,
        }
    }

    /// The ghost sun lights from overhead: the light travels `(0,0,-1)` (`0x834ae0`).
    #[test]
    fn the_ghost_sun_is_one_overhead_directional_over_a_wiped_gather() {
        let rig = ghost_rig();
        // The gather is wiped (`0x834900`): no stage lamps survive.
        assert!(
            rig.points.is_empty(),
            "a ghost selection discards the scene-DB gather whole"
        );
        assert_eq!(rig.suns.len(), 1);
        let (to_light, diffuse) = rig.suns[0];
        // Bevy +Y is up: `wow_to_bevy([0,0,1])`. Overhead, not underfoot.
        assert_eq!(to_light, Vec3::Y, "lit from directly overhead (WoW Z up)");
        // `LightIntBand` 37 = 0x005E99C6 → (94,153,198); 38 = 0x001A3855 → (26,56,85).
        let byte = |c: f32| (c * 255.0).round() as u32;
        assert_eq!(
            diffuse.map(byte),
            [94, 153, 198],
            "LightParams row 3, sub 0"
        );
        assert_eq!(rig.ambient.map(byte), [26, 56, 85], "…and sub 1");
    }

    /// A scene's own lights for the custom-light tests: an ambient-and-key directional and a lamp.
    fn stage_lights() -> [ModelLight; 2] {
        [
            light(0, [0.0; 3], [0.0, 0.0, 1.0], [1.0; 3], 1.1, [1.0; 3], 0.27),
            light(
                1,
                [2.0, 1.0, -1.0],
                [0.0, 0.0, 1.0],
                [1.0, 0.45, 0.0],
                0.5,
                [1.0; 3],
                0.0,
            ),
        ]
    }

    /// A pane light as the light setter (`0x960a10`) leaves it: colours already × intensity.
    fn pane_light(
        vector: [f32; 3],
        ambient: f32,
        diffuse: [f32; 3],
    ) -> benilla_ui::widget::ModelLight {
        benilla_ui::widget::ModelLight {
            enabled: true,
            omni: false,
            vector,
            ambient: [ambient; 3],
            diffuse,
        }
    }

    /// A pane set replaces the scene's directional lights and keeps its lamps (the reset,
    /// `0x4e2730`, clears only the directional sums): the race light's travel direction becomes a
    /// directional toward its negation.
    #[test]
    fn a_pane_set_replaces_the_scene_directionals_and_keeps_its_lamps() {
        let model = stage_lights();
        let mut lights = PaneLights::default();
        lights[1][0] = vec![
            pane_light([0.0, 0.0, -1.0], 0.15, [0.0; 3]),
            pane_light([0.6, -0.8, 0.0], 0.0, [1.1, 0.68, 0.3]),
        ];
        let rig = custom_rig(&lights[1][0], scene_rig(&model));
        assert_eq!(rig.ambient, [0.15; 3], "the scene's 0.27 ambient is gone");
        assert_eq!(
            rig.suns,
            vec![
                (
                    benilla_assets::coords::wow_to_bevy([0.0, 0.0, 1.0]),
                    [0.0; 3]
                ),
                (
                    benilla_assets::coords::wow_to_bevy([-0.6, 0.8, 0.0]),
                    [1.1, 0.68, 0.3]
                ),
            ]
        );
        assert_eq!(rig.points, scene_rig(&model).points, "the lamp stays");
        assert_eq!(stage_rig(&model, &lights, false).points, rig.points);
        // With no set the scene lights itself; one directional folds to itself.
        let own = stage_rig(&model, &PaneLights::default(), false);
        assert_eq!(own.ambient, [0.27; 3]);
        assert_eq!(own.suns.len(), 1);
    }

    /// The ghost fork reads the ghost array: its own set if the pane gave one, else the preset;
    /// the live set never stands in. A set of only disabled lights still resets the directionals.
    #[test]
    fn the_ghost_fork_reads_the_ghost_array_and_a_disabled_set_still_resets() {
        let model = stage_lights();
        let mut lights = PaneLights::default();
        lights[1][0] = vec![pane_light([0.0, 0.0, -1.0], 0.5, [0.0; 3])];
        let preset = stage_rig(&model, &lights, true);
        assert_eq!(
            preset.ambient,
            ghost_rig().ambient,
            "no ghost set: the preset"
        );
        assert!(preset.points.is_empty());
        lights[1][1] = vec![pane_light([0.0, 0.0, -1.0], 0.2, [0.0; 3])];
        let own = stage_rig(&model, &lights, true);
        assert_eq!(own.ambient, [0.2; 3], "the ghost array's set");
        assert_eq!(own.points.len(), 1, "a custom ghost set keeps the lamp");

        let mut off = PaneLights::default();
        off[1][0] = vec![benilla_ui::widget::ModelLight::default()];
        let dark = stage_rig(&model, &off, false);
        assert_eq!(dark.ambient, [0.0; 3]);
        assert!(
            dark.suns.iter().all(|(_, c)| *c == [0.0; 3]),
            "{:?}",
            dark.suns
        );
        assert_eq!(dark.points.len(), 1);
    }

    /// The sun setup (`0x835280`): one light is its own sun; two opposed lights of one colour
    /// cancel into ambient; a key and a weaker fill split `1.25·proj − 0.25·sum`, the remainder a
    /// quarter to the ambient, the diffuse capped at 1.
    #[test]
    fn the_sun_fold_is_setup_sunlight() {
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        let one = sun_fold(SceneRig {
            ambient: [0.1; 3],
            suns: vec![(Vec3::Y, [0.6, 0.5, 0.4])],
            points: Vec::new(),
        });
        assert_eq!(one.suns.len(), 1);
        assert!(one.suns[0].0.abs_diff_eq(Vec3::Y, 1e-6));
        assert!(close(one.suns[0].1, [0.6, 0.5, 0.4]), "{:?}", one.suns);
        assert!(close(one.ambient, [0.1; 3]), "{:?}", one.ambient);

        let opposed = sun_fold(SceneRig {
            ambient: [0.0; 3],
            suns: vec![(Vec3::X, [0.8; 3]), (Vec3::NEG_X, [0.8; 3])],
            points: Vec::new(),
        });
        // No luminance direction: the sun defaults straight down with diffuse −0.25·1.6.
        assert!(
            opposed.suns[0].0.abs_diff_eq(Vec3::Y, 1e-6),
            "{:?}",
            opposed.suns
        );
        assert!(close(opposed.suns[0].1, [-0.4; 3]));
        assert!(close(opposed.ambient, [0.4; 3]));

        let split = sun_fold(SceneRig {
            ambient: [0.0; 3],
            suns: vec![(Vec3::X, [1.0; 3]), (Vec3::NEG_X, [0.5; 3])],
            points: Vec::new(),
        });
        // proj = 1 − 0.5 = 0.5, sum 1.5: diffuse 0.625 − 0.375, ambient 0.25·(1.5 − 0.5).
        assert!(split.suns[0].0.abs_diff_eq(Vec3::X, 1e-6));
        assert!(close(split.suns[0].1, [0.25; 3]), "{:?}", split.suns);
        assert!(close(split.ambient, [0.25; 3]));
        let capped = sun_fold(SceneRig {
            ambient: [0.0; 3],
            suns: vec![(Vec3::X, [2.0; 3])],
            points: Vec::new(),
        });
        assert!(close(capped.suns[0].1, [1.0; 3]), "capped at 1");
    }

    /// The rig fold (`0x834f60`): directionals sum ambient and point along bone +Z (never
    /// the def position); points land on the point table as colour × intensity, their ambient
    /// unread.
    #[test]
    fn rig_fold_classifies_directional_vs_point() {
        let lights = [
            // A warm directional key and an ambient-only directional (the UI_* pattern);
            // positions are decoys.
            light(
                0,
                [99.0, 99.0, 99.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.5, 0.2],
                2.0,
                [1.0; 3],
                0.0,
            ),
            light(
                0,
                [99.0, 99.0, 99.0],
                [0.0, 1.0, 0.0],
                [1.0; 3],
                0.0,
                [0.4, 0.5, 0.6],
                0.5,
            ),
            // A stage-local point light (the NightElf/Scourge character light), its ambient a decoy.
            light(
                1,
                [1.0, 2.0, 3.0],
                [0.0, 0.0, 1.0],
                [0.7, 0.8, 1.0],
                2.5,
                [1.0; 3],
                0.9,
            ),
        ];
        let rig = scene_rig(&lights);
        // Ambient = Σ ambient_color × ambient_intensity, across the directionals.
        assert_eq!(rig.ambient, [0.2, 0.25, 0.3]);
        // Colour × intensity, deliberately over-gamut: `LightBlob::point` commits it raw.
        assert_eq!(rig.points.len(), 1);
        assert_eq!(
            rig.points[0].0,
            benilla_assets::coords::wow_to_bevy([1.0, 2.0, 3.0])
        );
        let c = rig.points[0].1;
        assert!(
            (c[0] - 1.75).abs() < 1e-6 && (c[1] - 2.0).abs() < 1e-6 && (c[2] - 2.5).abs() < 1e-6,
            "over-gamut preserved: {c:?}"
        );
        assert_eq!(
            rig.suns,
            vec![
                (
                    benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
                    [2.0, 1.0, 0.4],
                ),
                (
                    benilla_assets::coords::wow_to_bevy([0.0, 1.0, 0.0]),
                    [0.0, 0.0, 0.0],
                ),
            ]
        );
    }

    /// The glue booth with a standing Human scene, its seats off the origin, and
    /// [`sync_glue_units`]; the character's root and the pet's.
    fn glue_host() -> (App, Entity, Entity) {
        let mut app = App::new();
        let (root, pet_root) = glue_world(&mut app);
        app.add_systems(Update, sync_glue_units);
        (app, root, pet_root)
    }

    /// The glue booth's resources over a standing Human scene, its seats off the origin; the
    /// character's root and the pet's.
    fn glue_world(app: &mut App) -> (Entity, Entity) {
        let layer = RenderLayers::layer(GLUE_LAYER);
        let spawn = |app: &mut App| {
            app.world_mut()
                .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
                .id()
        };
        let (root, scene_root, pet_root) = (spawn(app), spawn(app), spawn(app));
        let mut booths = Booths::default();
        booths.0.insert(
            GLUE_SLOT.to_string(),
            Booth::new(layer.clone(), root, super::super::BoothTarget::Ground),
        );
        let mut scene = CreateScene::empty(scene_root, pet_root);
        scene.which = Some(GlueScene::Human);
        scene.spawned = true;
        scene.char_spot = Vec3::new(1.0, 0.0, 0.0);
        scene.char_facing = Quat::from_rotation_y(-0.3);
        scene.pet_spot = Vec3::new(0.0, 0.0, 2.0);
        scene.pet_facing = Quat::from_rotation_y(0.2);
        scene.pet_stage_scale = 0.7;
        app.insert_resource(booths)
            .insert_resource(scene)
            .init_resource::<GluePreview>()
            .init_resource::<GlueUnits>()
            .init_resource::<GlueHost>()
            .insert_resource(Creatures::with_effects([(49, Vec::new(), Vec::new())]));
        app.world_mut().resource_mut::<GluePreview>().scene = Some(GlueScene::Human);
        (root, pet_root)
    }

    /// The look the glue VM holds after a click, which the screens' feed reads.
    #[derive(Resource, Default)]
    struct Clicked(Option<GlueLook>);

    /// The screens' feed, reading the clicked look off the VM ([`GluePreviewFeed`]).
    fn feed_clicked(clicked: Res<Clicked>, mut preview: ResMut<GluePreview>) {
        if preview.look != clicked.0 {
            preview.look = clicked.0;
        }
    }

    /// The glue booth as the client runs it, frame by frame (one `update` each): in `PostUpdate`
    /// the screens' feed, then the units published off the look
    /// ([`crate::units::entities::add_glue_units`], ordered by [`super::super::order_glue_units`]),
    /// the stage's commit and the booth; in `Update` the model frames' build pass
    /// ([`crate::units::entities::frame_build_pass`]). The display's model is in the cache (its
    /// parts are up), so a unit builds in the first build pass that meets it.
    fn glue_frames() -> (App, Entity) {
        use super::super::GluePreviewFeed;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<WowModelMaterial>()
            .init_asset::<M2Model>();
        crate::units::entities::init_frame_build(app.world_mut());
        let (root, _) = glue_world(&mut app);
        app.insert_resource(crate::units::entities::CharCreate(
            benilla_formats::CharCreateCatalog::with_bodies([(1, (49, 49)), (2, (49, 49))]),
        ))
        .insert_resource(crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(Default::default()),
        ))
        .init_resource::<Clicked>();
        super::super::order_glue_units(&mut app);
        crate::units::entities::add_glue_units(&mut app);
        app.add_systems(
            PostUpdate,
            (
                feed_clicked.in_set(GluePreviewFeed),
                (commit_glue_stage, sync_glue_units)
                    .chain()
                    .after(GluePreviewFeed),
            ),
        )
        .add_systems(Update, crate::units::entities::frame_build_pass());
        (app, root)
    }

    /// One frame whose script left `look` in the glue VM: a click's frame.
    fn click(app: &mut App, look: GlueLook) {
        app.world_mut().resource_mut::<Clicked>().0 = Some(look);
        app.update();
    }

    /// Whether the build pass has built `e`'s model.
    fn built(app: &App, e: Entity) -> bool {
        app.world()
            .get_entity(e)
            .is_ok_and(|e| e.contains::<crate::units::entities::VisualAttached>())
    }

    fn frame_look(class: u8, skin: u8) -> crate::units::entities::frame_scene::FrameLook {
        crate::units::entities::frame_scene::FrameLook {
            display_id: 49,
            race: 1,
            sex: 0,
            class,
            skin,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
            equipment: Default::default(),
            held: [None; 3],
            bags_quiver: None,
            emblem: None,
        }
    }

    fn create_look(class: u8, skin: u8) -> GlueLook {
        GlueLook::Create(CreateLook {
            race: 1,
            sex: 0,
            class,
            skin,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
        })
    }

    fn select_look(guid: u64, pet: u32) -> GlueLook {
        let mut c = crate::glue::char_select::test_character(guid, "Rec");
        c.pet_display_id = pet;
        c.pet_level = 60;
        GlueLook::Select(SelectLook::from(&c))
    }

    /// What a test asks the host to stand: the character's look and its ghost kit.
    type Want = (
        crate::units::entities::frame_scene::FrameLook,
        Option<(GhostKit, Vec<GhostEffect>)>,
    );

    /// Asks the host for `look`, standing as `want` (and `pet`), as `build_glue_units` publishes.
    fn ask(app: &mut App, look: Option<GlueLook>, want: Option<Want>, pet: Option<GluePetWant>) {
        app.world_mut().resource_mut::<GluePreview>().look = look;
        *app.world_mut().resource_mut::<GlueUnits>() = GlueUnits {
            look,
            char: look.zip(want).map(|(l, (frame, ghost))| GlueCharWant {
                key: l.model_key(),
                look: frame,
                ghost,
                first_variation: matches!(l, GlueLook::Create(_)),
            }),
            pet,
        };
        app.update();
    }

    /// The frame units under `root`.
    fn standing(app: &App, root: Entity) -> Vec<Entity> {
        let world = app.world();
        world
            .get::<Children>(root)
            .map(|c| c.iter().collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|&e| {
                world
                    .get::<crate::units::entities::frame_scene::FrameBody>(e)
                    .is_some()
            })
            .collect()
    }

    fn shown(app: &App, e: Entity) -> bool {
        app.world().get::<Visibility>(e) == Some(&Visibility::Inherited)
    }

    /// The glue character is a frame unit of the glue frame's scene (`0x95f650` -> `0x81f8f0` at
    /// `0x4e140f`, `0x4e3e4a`), built from its look by the world's dressing path: a body on the
    /// glue layer with no world unit behind it, standing under the booth's root, and nothing else
    /// stands there.
    #[test]
    fn a_glue_character_is_a_frame_unit_dressed_by_the_world_path() {
        use crate::units::entities::frame_scene::{FrameBody, FrameClock, FrameLook};
        let (mut app, root, _) = glue_host();
        let look = frame_look(1, 0);
        ask(&mut app, Some(create_look(1, 0)), Some((look, None)), None);
        let units = standing(&app, root);
        assert_eq!(units.len(), 1);
        let unit = app.world().entity(units[0]);
        let body = unit.get::<FrameBody>().expect("a frame unit");
        assert_eq!(body.layer, RenderLayers::layer(GLUE_LAYER));
        assert_eq!(body.source, None, "no world unit is copied");
        assert_eq!(body.net.display_id, Some(49));
        assert_eq!(unit.get::<FrameLook>(), Some(&look));
        assert_eq!(unit.get::<FrameClock>(), Some(&FrameClock::Live));
        assert!(
            !unit.contains::<benilla_session::net::NetEntity>(),
            "no world object"
        );
        assert_eq!(
            app.world().get::<Children>(root).map(|c| c.len()),
            Some(1),
            "nothing else stands on the booth's root"
        );
        assert!(shown(&app, units[0]), "the staged scene shows it");
        let booth = &app.world().resource::<Booths>().0[GLUE_SLOT];
        assert_eq!(booth.copy, Some(units[0]));
    }

    /// A dial step re-dresses the standing model in place (`0x4e01f0` -> `0x4e6ae0`): the same
    /// unit, its new look, its arm kept, so its sequence runs on.
    #[test]
    fn a_dial_step_redresses_the_standing_model_in_place() {
        use crate::units::entities::frame_scene::{FrameArmed, FrameLook};
        let (mut app, root, _) = glue_host();
        ask(
            &mut app,
            Some(create_look(1, 0)),
            Some((frame_look(1, 0), None)),
            None,
        );
        let unit = standing(&app, root)[0];
        app.world_mut().entity_mut(unit).insert(FrameArmed);
        ask(
            &mut app,
            Some(create_look(1, 3)),
            Some((frame_look(1, 3), None)),
            None,
        );
        assert_eq!(standing(&app, root), [unit], "the same model");
        let e = app.world().entity(unit);
        assert_eq!(e.get::<FrameLook>().map(|l| l.skin), Some(3), "re-dressed");
        assert!(e.contains::<FrameArmed>(), "not armed again");
    }

    /// A race, sex or class change builds a new model (`0x4e1540`, `0x4e1740`, `0x4e20b0` ->
    /// `0x4e13a0`): the old one freed before the new one is set (`0x8274f0` at `0x4e13df`,
    /// `0x4f16c0` at `0x4e13ea`), so it is gone in the change's own frame, and the new one, set
    /// with no wait on its load (`0x81f8f0`, flags 0), shows as it is built; armed from Stand's
    /// start on its first variation (`0x4e1460`).
    #[test]
    fn a_race_sex_or_class_change_stands_a_new_model_from_stand() {
        use crate::units::entities::frame_scene::{FrameArmed, FrameFirstVariation};
        let (mut app, root, _) = glue_host();
        ask(
            &mut app,
            Some(create_look(1, 0)),
            Some((frame_look(1, 0), None)),
            None,
        );
        let old = standing(&app, root)[0];
        assert!(shown(&app, old));
        app.world_mut().entity_mut(old).insert(FrameArmed);
        // A class change, then another before the first one's model is built.
        ask(
            &mut app,
            Some(create_look(2, 0)),
            Some((frame_look(2, 0), None)),
            None,
        );
        assert!(
            app.world().get_entity(old).is_err(),
            "the old model went in the change's frame"
        );
        let unbuilt = standing(&app, root);
        assert_eq!(unbuilt.len(), 1);
        assert_ne!(unbuilt[0], old, "a new model");
        assert!(shown(&app, unbuilt[0]), "set at once, though not built");
        ask(
            &mut app,
            Some(create_look(3, 0)),
            Some((frame_look(3, 0), None)),
            None,
        );
        assert!(app.world().get_entity(unbuilt[0]).is_err(), "freed unbuilt");
        let now = standing(&app, root);
        assert_eq!(now.len(), 1, "one model stands");
        let new = now[0];
        assert!(shown(&app, new));
        let booth = &app.world().resource::<Booths>().0[GLUE_SLOT];
        assert_eq!(booth.copy, Some(new));
        let e = app.world().entity(new);
        assert!(!e.contains::<FrameArmed>(), "armed anew");
        assert!(
            e.contains::<FrameFirstVariation>(),
            "on Stand's first variation"
        );
        // Built and armed: it stays the one shown.
        app.world_mut().entity_mut(new).insert(FrameArmed);
        app.update();
        assert_eq!(standing(&app, root), [new]);
        assert!(shown(&app, new));
    }

    /// The facing turns the character alone, on its seat at the scene's attachment 0 (`0x4e0160`,
    /// `0x4e2e70`: `0x8251d0` on the character model); the pet stands on attachment 1's frame,
    /// unturned, at its own size on a seat of its own.
    #[test]
    fn the_character_turns_on_its_seat_and_the_pet_does_not() {
        let (mut app, root, pet_root) = glue_host();
        // The same turn, either sign. An angle read through `acos` near 1 is off by ~7e-4 in
        // `f32`, even between equal quaternions.
        let same = |a: Quat, b: Quat| a.abs_diff_eq(b, 1e-6) || a.abs_diff_eq(-b, 1e-6);
        app.world_mut().resource_mut::<GluePreview>().yaw = 0.5;
        let pet = GluePetWant {
            display_id: 4449,
            scale: 1.5,
            alpha: 1.0,
        };
        ask(
            &mut app,
            Some(select_look(7, 4449)),
            Some((frame_look(3, 0), None)),
            Some(pet),
        );
        let t = app.world().get::<Transform>(root).unwrap();
        assert_eq!(t.translation, Vec3::new(1.0, 0.0, 0.0));
        let want = Quat::from_rotation_y(-0.3) * Quat::from_rotation_y(0.5);
        assert!(same(t.rotation, want), "the stage's frame, then the yaw");
        let p = app.world().get::<Transform>(pet_root).unwrap();
        assert_eq!(p.translation, Vec3::new(0.0, 0.0, 2.0));
        assert!(same(p.rotation, Quat::from_rotation_y(0.2)), "unturned");
        assert!((p.scale.x - 0.7).abs() < 1e-6, "the stage's own scale");
        let seats: Vec<Entity> = app
            .world()
            .get::<Children>(pet_root)
            .unwrap()
            .iter()
            .collect();
        assert_eq!(seats.len(), 1);
        let seat = app.world().get::<Transform>(seats[0]).unwrap();
        assert_eq!(
            (seat.rotation, seat.scale),
            (Quat::IDENTITY, Vec3::splat(1.5))
        );

        // A new yaw turns the character's root alone.
        app.world_mut().resource_mut::<GluePreview>().yaw = -1.0;
        app.update();
        let t = app.world().get::<Transform>(root).unwrap();
        let want = Quat::from_rotation_y(-0.3) * Quat::from_rotation_y(-1.0);
        assert!(same(t.rotation, want), "the new yaw: {:?}", t.rotation);
        let p = app.world().get::<Transform>(pet_root).unwrap();
        assert!(
            same(p.rotation, Quat::from_rotation_y(0.2)),
            "still unturned"
        );
    }

    /// The select pet is a creature frame unit of its display (`0x4f20c0` at `0x4e434c`), dressed by
    /// its skins as a `<PlayerModel>` dresses one, at its seat's size, with its display's alpha
    /// (`0x4e4396`-`0x4e43d3`) declared on its model; an opaque one declares none.
    #[test]
    fn the_select_pet_is_a_creature_frame_unit_at_its_family_size_and_display_alpha() {
        use crate::units::entities::frame_scene::{CreatureDress, FrameBody};
        let (mut app, _, pet_root) = glue_host();
        let pet = GluePetWant {
            display_id: 4449,
            scale: 2.0,
            alpha: 0.5,
        };
        ask(
            &mut app,
            Some(select_look(7, 4449)),
            Some((frame_look(3, 0), None)),
            Some(pet),
        );
        let world = app.world();
        let seat = world.get::<Children>(pet_root).unwrap()[0];
        let units = standing(&app, seat);
        assert_eq!(units.len(), 1);
        let e = world.entity(units[0]);
        let body = e.get::<FrameBody>().unwrap();
        assert_eq!(body.net.display_id, Some(4449));
        assert_eq!(body.net.kind, benilla_protocol::EntityKind::Unit);
        assert_eq!(body.layer, RenderLayers::layer(GLUE_LAYER));
        assert_eq!(e.get::<CreatureDress>(), Some(&CreatureDress::Skins));
        assert_eq!(
            e.get::<benilla_world::model_fade::ModelFade>().map(|f| f.0),
            Some(0.5)
        );
        assert_eq!(
            world.get::<Transform>(seat).unwrap().scale,
            Vec3::splat(2.0)
        );

        let (mut app, _, pet_root) = glue_host();
        let opaque = GluePetWant { alpha: 1.0, ..pet };
        ask(
            &mut app,
            Some(select_look(7, 4449)),
            Some((frame_look(3, 0), None)),
            Some(opaque),
        );
        let seat = app.world().get::<Children>(pet_root).unwrap()[0];
        let unit = standing(&app, seat)[0];
        assert!(!app
            .world()
            .entity(unit)
            .contains::<benilla_world::model_fade::ModelFade>());
    }

    /// A ghost record's character takes the kit's alpha and tint on its model and hangs the kit's
    /// models at their points in the frame's scene, at their scale (`0x4e2ce0` at `0x4e40c3`:
    /// `0x4e2c30`'s `0x95f650`/`0x81f8f0`, `0x4e2c97`, `0x831630` at `0x4e2cc7`), once its model
    /// is built; a model whose point the character's model lacks hangs nothing (`0x8273d0` at
    /// `0x4e2c3e`).
    #[test]
    fn a_ghost_record_hangs_the_kit_in_the_frames_scene() {
        use crate::units::entities::frame_scene::FrameKitModels;
        let (mut app, root, _) = glue_host();
        app.add_systems(Update, hang_glue_ghost_kits.after(sync_glue_units));
        let kit = GhostKit {
            tint: [140, 185, 253],
            alpha: 0.5,
        };
        let models = vec![
            GhostEffect {
                path: "Spells\\Ghost_state.mdx".into(),
                attach: 0x13,
                scale: 1.25,
            },
            GhostEffect {
                path: "Spells\\Other.mdx".into(),
                attach: 0x22,
                scale: 1.0,
            },
        ];
        ask(
            &mut app,
            Some(select_look(9, 0)),
            Some((frame_look(1, 0), Some((kit, models)))),
            None,
        );
        let unit = standing(&app, root)[0];
        let e = app.world().entity(unit);
        assert_eq!(
            e.get::<benilla_world::model_fade::ModelFade>().map(|f| f.0),
            Some(0.5)
        );
        assert_eq!(
            e.get::<GlueGhostTint>().map(|t| t.0),
            Some(benilla_world::instance_tint::pack([140, 185, 253]))
        );
        assert!(
            e.get::<FrameKitModels>().is_none(),
            "nothing hangs before the model is built"
        );
        // Built: its model has the base point 0x13 and no 0x22.
        app.world_mut().entity_mut(unit).insert((
            crate::units::entities::VisualAttached,
            crate::units::entities::BoneAttach {
                points: [(0x13, (0, Vec3::ZERO))].into_iter().collect(),
                markers: Default::default(),
            },
        ));
        app.update();
        let e = app.world().entity(unit);
        assert_eq!(
            e.get::<FrameKitModels>(),
            Some(&FrameKitModels(vec![(
                "Spells\\Ghost_state.mdx".into(),
                Some(0x13),
                1.25
            )])),
            "the model on the missing point hangs nothing"
        );
        assert!(!e.contains::<GlueKitModels>());
    }

    /// The ghost's tint lands on every rig slot in its character's tree, as the reference composes
    /// the character's colour into each attached model (`0x82e241`-`0x82e2a0`): the body's, a
    /// posed item's, a resting item's own rider slot (no pose of its own) and the kit model's rig,
    /// over the identity the units' tint pass writes on a new slot. An item whose file has the
    /// global flag `0x4` keeps its own colour (`0x82e1d0`), its rig and the rigs under it alike;
    /// a living one's are left alone.
    #[test]
    fn a_ghosts_tint_lands_on_each_rig_of_its_character() {
        use benilla_world::rig_palette::{RigPalettes, RigSkin};
        let mut app = App::new();
        app.init_resource::<RigPalettes>()
            .init_resource::<benilla_world::instance_tint::InstanceTints>();
        let mut palettes = app.world_mut().resource_mut::<RigPalettes>();
        let mut skin = || RigSkin::allocate_bones(&mut palettes, 1, Handle::default()).unwrap();
        let (body, posed, resting, kit, living) = (skin(), skin(), skin(), skin(), skin());
        let (own, own_child) = (skin(), skin());
        let slots = [body.slot, posed.slot, resting.slot, kit.slot, living.slot];
        let own_slots = [own.slot, own_child.slot];
        let world = app.world_mut();
        let word = benilla_world::instance_tint::pack([140, 185, 253]);
        let ghost = world.spawn((GlueGhostTint(word), body)).id();
        let anchor = world.spawn(ChildOf(ghost)).id();
        let item = world.spawn(ChildOf(anchor)).id();
        let pose = benilla_world::testing::test_rig_pose(item, &[Vec3::ZERO]);
        world.entity_mut(item).insert((posed, pose));
        // A resting rider draws through a slot of its own with no pose behind it.
        world.spawn((resting, ChildOf(ghost)));
        // The kit's model, hung on a point's anchor.
        let kit_root = world.spawn(ChildOf(anchor)).id();
        world.spawn((kit, ChildOf(kit_root)));
        // An item with the global flag `0x4`, its own rider slot on its root and a model under it.
        let own_root = world
            .spawn((own, benilla_world::model_fade::OwnLook, ChildOf(anchor)))
            .id();
        world.spawn((own_child, ChildOf(own_root)));
        world.spawn(living);
        for &slot in slots.iter().chain(&own_slots) {
            world
                .resource_mut::<benilla_world::instance_tint::InstanceTints>()
                .set(slot, benilla_world::instance_tint::IDENTITY);
        }
        app.add_systems(Update, tint_glue_ghosts);
        app.update();
        let tints = app
            .world()
            .resource::<benilla_world::instance_tint::InstanceTints>();
        assert_eq!(tints.get(slots[0]), word, "the body");
        assert_eq!(tints.get(slots[1]), word, "its posed item");
        assert_eq!(tints.get(slots[2]), word, "its resting rider");
        assert_eq!(tints.get(slots[3]), word, "the kit's model");
        assert_eq!(tints.get(slots[4]), benilla_world::instance_tint::IDENTITY);
        assert_eq!(
            tints.get(own_slots[0]),
            benilla_world::instance_tint::IDENTITY,
            "an item with its own look"
        );
        assert_eq!(
            tints.get(own_slots[1]),
            benilla_world::instance_tint::IDENTITY,
            "a model under an item with its own look"
        );
    }

    /// A roster record keeps the model its first selection built (`record+0x188`, `0x4e3d61`):
    /// hidden while another record shows, the same on its next selection; the list's emptying for
    /// a refresh frees them all, as its rebuild frees each record's.
    #[test]
    fn a_reselected_character_keeps_its_model() {
        let (mut app, root, _) = glue_host();
        let pick = |app: &mut App, guid: u64| {
            ask(
                app,
                Some(select_look(guid, 0)),
                Some((frame_look(1, guid as u8), None)),
                None,
            );
        };
        let parked = |app: &App, e: Entity| {
            app.world()
                .entity(e)
                .contains::<benilla_world::rig_anim::AnimParked>()
        };
        pick(&mut app, 1);
        let a = standing(&app, root)[0];
        // Built: its rig stands.
        let pose = benilla_world::testing::test_rig_pose(a, &[Vec3::ZERO]);
        app.world_mut().entity_mut(a).insert(pose);
        pick(&mut app, 2);
        let both = standing(&app, root);
        assert_eq!(both.len(), 2, "the first record's model is kept");
        let b = *both.iter().find(|&&e| e != a).unwrap();
        // Detached at the select (`0x827560` at `0x4e3d1c`), not held for the next one's build.
        assert!(!shown(&app, a) && shown(&app, b));
        assert!(parked(&app, a), "a hidden record's rig is parked");
        pick(&mut app, 1);
        assert_eq!(standing(&app, root).len(), 2);
        assert!(shown(&app, a) && !shown(&app, b), "the same model again");
        assert!(!parked(&app, a), "and running again");
        ask(&mut app, None, None, None);
        assert!(
            standing(&app, root).is_empty(),
            "an empty list frees every record's"
        );
    }

    /// A frame where no record's selection moves writes no visibility: an insert marks the
    /// component changed, and every standing model's tree would be walked again each frame by what
    /// follows a change. The values stand as they were: the shown record's unit and pet seat
    /// inherit, the hidden record's are hidden.
    #[test]
    fn a_quiet_frame_leaves_the_standing_records_visibility_unmarked() {
        let (mut app, root, pet_root) = glue_host();
        let pet = GluePetWant {
            display_id: 4449,
            scale: 1.0,
            alpha: 1.0,
        };
        let pick = |app: &mut App, guid: u64| {
            ask(
                app,
                Some(select_look(guid, 4449)),
                Some((frame_look(1, guid as u8), None)),
                Some(pet),
            );
        };
        pick(&mut app, 1);
        let a = standing(&app, root)[0];
        pick(&mut app, 2);
        let b = *standing(&app, root).iter().find(|&&e| e != a).unwrap();
        let seats: Vec<Entity> = app.world().get::<Children>(pet_root).unwrap().to_vec();
        app.update();
        let written = |app: &App, e: Entity| {
            app.world()
                .entity(e)
                .get_change_ticks::<Visibility>()
                .expect("a visibility")
                .changed
                .get()
        };
        let roots: Vec<Entity> = [a, b].into_iter().chain(seats.iter().copied()).collect();
        let before: Vec<u32> = roots.iter().map(|&e| written(&app, e)).collect();
        // A frame later, nothing moved: none of them was written in it.
        app.update();
        for (&e, was) in roots.iter().zip(before) {
            assert_eq!(written(&app, e), was, "{e} written on a quiet frame");
        }
        let vis = |e: Entity| app.world().get::<Visibility>(e).copied();
        assert_eq!(vis(a), Some(Visibility::Hidden));
        assert_eq!(vis(b), Some(Visibility::Inherited));
    }

    /// A model's billboard cards are batches of the one model in 12340 but roots of their own here:
    /// they hide with a hidden record's model, a card built late too, show with it again, and go in
    /// the frame its model goes, an item's card on a child of the unit and the pet's alike.
    #[test]
    fn a_glue_models_cards_hide_show_and_go_with_it() {
        use crate::units::entities::frame_scene::FrameArmed;
        let (mut app, root, pet_root) = glue_host();
        let pet = GluePetWant {
            display_id: 4449,
            scale: 1.0,
            alpha: 1.0,
        };
        let pick = |app: &mut App, guid: u64| {
            ask(
                app,
                Some(select_look(guid, 4449)),
                Some((frame_look(1, guid as u8), None)),
                Some(pet),
            );
        };
        let card_on = |app: &mut App, owner: Entity| {
            app.world_mut()
                .spawn((
                    benilla_world::billboard::BillboardCard::frame_following(
                        benilla_formats::BillboardKind::Spherical,
                        Vec3::ZERO,
                        owner,
                    ),
                    benilla_world::scene_list::FrameSceneMember,
                ))
                .id()
        };
        let vis = |app: &App, e: Entity| app.world().get::<Visibility>(e).copied();
        pick(&mut app, 1);
        let a = standing(&app, root)[0];
        app.world_mut().entity_mut(a).insert(FrameArmed);
        // An item under the unit with a card on it, and a card on the pet.
        let item = app
            .world_mut()
            .spawn((Transform::IDENTITY, ChildOf(a)))
            .id();
        let item_card = card_on(&mut app, item);
        let seat = app.world().get::<Children>(pet_root).unwrap()[0];
        let pet_unit = app.world().get::<Children>(seat).unwrap()[0];
        let pet_card = card_on(&mut app, pet_unit);
        pick(&mut app, 2);
        let b = *standing(&app, root).iter().find(|&&e| e != a).unwrap();
        assert_eq!(
            vis(&app, item_card),
            Some(Visibility::Hidden),
            "hidden with a"
        );
        assert_eq!(
            vis(&app, pet_card),
            Some(Visibility::Hidden),
            "its pet's too"
        );
        // The second record's model builds a card as it shows.
        let early = card_on(&mut app, b);
        app.update();
        assert_eq!(vis(&app, early), Some(Visibility::Inherited));
        pick(&mut app, 1);
        assert_eq!(vis(&app, item_card), Some(Visibility::Inherited));
        assert_eq!(vis(&app, pet_card), Some(Visibility::Inherited));
        assert_eq!(vis(&app, early), Some(Visibility::Hidden));
        // A card built while its model is hidden is hidden too.
        let late = card_on(&mut app, b);
        app.update();
        assert_eq!(vis(&app, late), Some(Visibility::Hidden), "built hidden");
        // A free of every record: each model goes with its cards, in the same frame.
        ask(&mut app, None, None, None);
        for card in [item_card, pet_card, early, late] {
            assert!(
                app.world().get_entity(card).is_err(),
                "{card} went with its model"
            );
        }
    }

    /// A cloud of the glue frame's scene belonging to `model` (its anchor), through the real spawn
    /// path, as the dressing path places it in the frame's scene.
    fn glue_cloud(app: &mut App, model: Entity) -> Entity {
        use benilla_world::particles::{spawn_emitter, EmitClock, EmitterFrames, OwnerLoss};
        use bevy::ecs::system::RunSystemOnce;
        let emitter = benilla_assets::ModelEmitter {
            def: benilla_world::testing::plain_particle_def(),
            texture: Some(Handle::default()),
            bone_pivot: [0.0; 3],
            billboard: None,
            recursion: None,
            geometry: None,
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
            idle_seq: 0,
        };
        let e = app
            .world_mut()
            .run_system_once(move |mut commands: Commands| -> Option<Entity> {
                spawn_emitter(
                    &mut commands,
                    &emitter,
                    Transform::IDENTITY,
                    EmitterFrames {
                        owner: Some((model, [0.0; 3])),
                        anchor: Some(model),
                        alpha: Some(model),
                        on_owner_loss: OwnerLoss::Free,
                        sort_group: Some(model.to_bits()),
                        ..default()
                    },
                    EmitClock::Pinned,
                )
            })
            .expect("the spawn system runs")
            .expect("the emitter spawns");
        app.world_mut().entity_mut(e).insert((
            RenderLayers::layer(GLUE_LAYER),
            benilla_world::scene_list::FrameSceneMember,
        ));
        e
    }

    /// Whether the frame's walk reaches the model cloud `e` belongs to
    /// ([`benilla_world::scene_list::FrameReach`]), as the particle sim reads it.
    fn reached(app: &mut App, e: Entity) -> bool {
        use bevy::ecs::system::RunSystemOnce;
        let model = app
            .world()
            .get::<benilla_world::particles::ParticleEmitter>(e)
            .expect("the cloud")
            .frame_model()
            .expect("its model");
        app.world_mut()
            .run_system_once(move |reach: benilla_world::scene_list::FrameReach| {
                reach.reached(model)
            })
            .expect("the reach runs")
    }

    /// A hidden record is detached from the frame's scene (`0x827560` at `0x4e3d1c`, `0x4e3d3e`),
    /// whose animate walk reaches only what hangs from its stage (`0x821bfd` -> `0x828a00`,
    /// children at `0x828f30`-`0x828f5e`): its clouds leave the walk, so they neither tick nor
    /// draw until it shows again. So a ghost's mist (`Spells\Ghost_state`, a kit model under the
    /// character), its body's and its pet's clouds leave it when another record shows, and come
    /// back on its next selection; a cloud born on a hidden model is out of it from its birth.
    #[test]
    fn a_hidden_records_clouds_leave_the_frames_walk_until_its_next_selection() {
        let (mut app, root, pet_root) = glue_host();
        let pet = GluePetWant {
            display_id: 4449,
            scale: 1.0,
            alpha: 1.0,
        };
        let kit = GhostKit {
            tint: [140, 185, 253],
            alpha: 0.5,
        };
        let pick = |app: &mut App, guid: u64, ghost: bool| {
            ask(
                app,
                Some(select_look(guid, 4449)),
                Some((frame_look(1, guid as u8), ghost.then(|| (kit, Vec::new())))),
                Some(pet),
            );
        };
        pick(&mut app, 1, true);
        let ghost = standing(&app, root)[0];
        // The kit's model hangs under the character (at a joint's anchor, under the unit).
        let joint = app
            .world_mut()
            .spawn((Transform::IDENTITY, ChildOf(ghost)))
            .id();
        let kit_model = app
            .world_mut()
            .spawn((Transform::IDENTITY, Visibility::Inherited, ChildOf(joint)))
            .id();
        let mist = glue_cloud(&mut app, kit_model);
        let body = glue_cloud(&mut app, ghost);
        let seat = app.world().get::<Children>(pet_root).unwrap()[0];
        let pet_unit = app.world().get::<Children>(seat).unwrap()[0];
        let pet_cloud = glue_cloud(&mut app, pet_unit);
        app.update();
        for e in [mist, body, pet_cloud] {
            assert!(reached(&mut app, e), "shown, the ghost's clouds are walked");
        }
        // Another record shows: the ghost is hidden, and its clouds with it.
        pick(&mut app, 2, false);
        let other = *standing(&app, root).iter().find(|&&e| e != ghost).unwrap();
        for e in [mist, body, pet_cloud] {
            assert!(!reached(&mut app, e), "hidden, the ghost's clouds are not");
        }
        let shown_cloud = glue_cloud(&mut app, other);
        app.update();
        assert!(
            reached(&mut app, shown_cloud),
            "the shown record's cloud is"
        );
        // The ghost's next selection reuses its model: its clouds are walked again.
        pick(&mut app, 1, true);
        assert_eq!(standing(&app, root).len(), 2);
        for e in [mist, body, pet_cloud] {
            assert!(
                reached(&mut app, e),
                "shown again, the ghost's clouds are walked"
            );
        }
        assert!(
            !reached(&mut app, shown_cloud),
            "the other record's is not now"
        );
        // A cloud born on the hidden record is out of the walk from its birth.
        let late = glue_cloud(&mut app, other);
        assert!(!reached(&mut app, late), "born hidden, not walked");
    }

    /// The character stands on its stage's attachment 0, and the frame's walk passes over a model
    /// not yet loaded with all hung on it (`0x828a0c`-`0x828a12`): while the stage's art is still
    /// coming, the shown record and its pet are out of the walk, and back once the stage stands.
    #[test]
    fn a_record_on_a_stage_still_loading_is_out_of_the_frames_walk() {
        let (mut app, root, pet_root) = glue_host();
        app.world_mut().resource_mut::<CreateScene>().spawned = false;
        ask(
            &mut app,
            Some(select_look(1, 4449)),
            Some((frame_look(1, 1), None)),
            Some(GluePetWant {
                display_id: 4449,
                scale: 1.0,
                alpha: 1.0,
            }),
        );
        let unit = standing(&app, root)[0];
        let seat = app.world().get::<Children>(pet_root).unwrap()[0];
        let pet_unit = app.world().get::<Children>(seat).unwrap()[0];
        let (body, pet_cloud) = (glue_cloud(&mut app, unit), glue_cloud(&mut app, pet_unit));
        app.update();
        assert_eq!(
            app.world().resource::<GlueHost>().shown_unit(),
            Some(unit),
            "the record is the shown one"
        );
        for e in [body, pet_cloud] {
            assert!(!reached(&mut app, e), "on a loading stage, out of the walk");
        }
        app.world_mut().resource_mut::<CreateScene>().spawned = true;
        app.update();
        for e in [body, pet_cloud] {
            assert!(reached(&mut app, e), "the stage up, walked");
        }
    }

    /// The click's frame draws none of a record it hid (`0x827560` at `0x4e3d1c` runs in the click
    /// handler, ahead of the frame's update and draw, `0x960280`, `0x95ff39`): the draws its clouds
    /// made in the scene step, before the hide, are withdrawn; a shown record's stay, and so do the
    /// world's.
    #[test]
    fn a_record_hidden_in_its_clicks_frame_draws_no_effect_that_frame() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut app, root, _) = glue_host();
        app.init_resource::<benilla_world::particles::buffer::EffectQuads>();
        ask(
            &mut app,
            Some(select_look(1, 0)),
            Some((frame_look(1, 1), None)),
            None,
        );
        let a = standing(&app, root)[0];
        let (gone, world) = (glue_cloud(&mut app, a), app.world_mut().spawn_empty().id());
        app.update();
        let draw = |app: &mut App, e: Entity| {
            app.world_mut()
                .run_system_once(
                    move |mut d: benilla_world::particles::buffer::WorldEffectDraw| {
                        let mut b = d.batch(Entity::PLACEHOLDER, AssetId::default()).owner(e);
                        b.extend(
                            [benilla_world::particles::buffer::EffectVertex {
                                pos: [0.0; 3],
                                uv: [0.0; 2],
                                color: [1.0; 4],
                            }; 4],
                        );
                        b.quads();
                    },
                )
                .expect("the draw commits");
        };
        // The scene step drew both records' clouds and a world effect; then the click hid `a`.
        ask(
            &mut app,
            Some(select_look(2, 0)),
            Some((frame_look(1, 2), None)),
            None,
        );
        let b = *standing(&app, root).iter().find(|&&e| e != a).unwrap();
        let kept = glue_cloud(&mut app, b);
        app.update();
        // The scene step, ahead of the click's syncs, walked both clouds (it reached `a` then).
        for e in [gone, kept] {
            app.world_mut()
                .get_mut::<benilla_world::particles::ParticleEmitter>(e)
                .expect("a cloud")
                .set_walked_for_test();
        }
        for e in [gone, kept, world] {
            draw(&mut app, e);
        }
        app.world_mut()
            .run_system_once(super::super::retract_unreached_frame_effects)
            .expect("the withdrawal runs");
        let owners: Vec<Entity> = app
            .world()
            .resource::<benilla_world::particles::buffer::EffectQuads>()
            .draws
            .iter()
            .map(|d| d.main_entity)
            .collect();
        assert_eq!(owners, [kept, world], "only the hidden record's draw goes");
    }

    /// Every free of the records frees each one's model (`0x4e37e0(0)` at `0x4e4622`, `0x4e47f7`:
    /// `0x824ed0` at `0x4e38a0`, `0x4f16c0` at `0x4e38b0`), so a new list holding the same record
    /// as it was builds it again (`0x4e3cd0` at `0x4e4683`, `0x4e483c`): a new unit, armed from
    /// Stand's start, and the hidden records' models gone with the shown one's.
    #[test]
    fn a_roster_refresh_frees_every_records_model() {
        use crate::units::entities::frame_scene::FrameArmed;
        let (mut app, root, pet_root) = glue_host();
        let pet = GluePetWant {
            display_id: 4449,
            scale: 1.0,
            alpha: 1.0,
        };
        let pick = |app: &mut App, guid: u64| {
            ask(
                app,
                Some(select_look(guid, 4449)),
                Some((frame_look(1, guid as u8), None)),
                Some(pet),
            );
        };
        app.world_mut().resource_mut::<GluePreview>().roster = 1;
        pick(&mut app, 1);
        let a = standing(&app, root)[0];
        pick(&mut app, 2);
        let b = *standing(&app, root).iter().find(|&&e| e != a).unwrap();
        app.world_mut().entity_mut(b).insert(FrameArmed);
        let seats = |app: &App| app.world().get::<Children>(pet_root).map_or(0, |c| c.len());
        assert_eq!(seats(&app), 2, "each record's pet");
        // The same list again: the same record, the same look.
        app.world_mut().resource_mut::<GluePreview>().roster = 2;
        pick(&mut app, 2);
        let now = standing(&app, root);
        assert_eq!(now.len(), 1, "the hidden record's model went too");
        assert_ne!(now[0], b, "built again");
        assert!(app.world().get_entity(a).is_err() && app.world().get_entity(b).is_err());
        assert!(
            !app.world().entity(now[0]).contains::<FrameArmed>(),
            "armed anew, from Stand's start"
        );
        assert!(shown(&app, now[0]));
        assert_eq!(seats(&app), 1, "and its pet built again");
        // A select with no free reuses as before.
        pick(&mut app, 2);
        assert_eq!(standing(&app, root), now);
    }

    /// A loaded stage model with nothing in it.
    fn empty_stage() -> M2Model {
        M2Model {
            submeshes: Vec::new(),
            bounds: None,
            collision: None,
            hull: Default::default(),
            emitters: Vec::new(),
            ribbons: Vec::new(),
            lights: Vec::new(),
            skeleton: Default::default(),
            inverse_bindposes: Handle::default(),
            animations: None,
            first_seq_span: None,
            idle_seq_bounds: None,
            sequences: Vec::new(),
            attachments: Vec::new(),
            attachment_visibility: Default::default(),
            markers: Vec::new(),
            portrait_camera: None,
            portrait_camera_rejected: false,
            camera0: None,
            pane_camera: None,
            cameras: Vec::new(),
            string_anchors: None,
            cch_marker: None,
            global_flags: 0,
        }
    }

    /// A new create model in a click's frame, through the client's own schedule: the old model is
    /// freed in the click's frame, the last it would have drawn being the one before
    /// (`0x8274f0` at `0x4e13df`, `0x4f16c0` at `0x4e13ea`), and the new one, set the same frame
    /// (`0x81f8f0`, flags 0), is built by the next frame's build pass, so a cached model first
    /// draws one frame after the reference's, which inits it at once (`0x81c599` -> `0x835970`).
    #[test]
    fn a_cached_create_model_draws_the_frame_after_its_click() {
        let (mut app, root) = glue_frames();
        click(&mut app, create_look(1, 0));
        let old = standing(&app, root)[0];
        app.update();
        assert!(built(&app, old) && shown(&app, old));

        click(&mut app, create_look(2, 0));
        assert!(
            app.world().get_entity(old).is_err(),
            "the old model is freed in the click's frame"
        );
        let now = standing(&app, root);
        assert_eq!(now.len(), 1, "one model stands");
        let new = now[0];
        assert!(shown(&app, new), "set in the click's frame");
        assert!(!built(&app, new), "built by the next frame's build pass");
        assert_eq!(
            app.world().resource::<Booths>().0[GLUE_SLOT].copy,
            Some(new)
        );

        app.update();
        assert!(
            built(&app, new) && shown(&app, new),
            "drawn from the frame after the click"
        );
    }

    /// A kept record shown again in its click's frame, through the client's own schedule: the
    /// select build re-attaches the record's model (`0x4e3d61` -> `0x831630` at `0x4e4469`) and
    /// detaches the other (`0x827560` at `0x4e3d1c`) in the selection's own call.
    #[test]
    fn a_kept_record_shows_again_in_its_clicks_frame() {
        let (mut app, root) = glue_frames();
        click(&mut app, select_look(1, 0));
        let a = standing(&app, root)[0];
        click(&mut app, select_look(2, 0));
        let b = *standing(&app, root)
            .iter()
            .find(|&&e| e != a)
            .expect("the second record's model");
        assert!(
            !shown(&app, a) && shown(&app, b),
            "the second record shows in its frame"
        );
        app.update();
        assert!(built(&app, a) && built(&app, b));

        click(&mut app, select_look(1, 0));
        assert!(shown(&app, a), "the kept record shows in its click's frame");
        assert!(!shown(&app, b), "the other is hidden in the same frame");
        assert!(built(&app, a), "its kept model, no rebuild");
        assert_eq!(app.world().resource::<Booths>().0[GLUE_SLOT].copy, Some(a));
    }

    /// The stage swaps once its art is in, never waiting on the character: the background's set
    /// waits for its own load (`0x824fc0(1)` at `0x4e00d8` -> `0x4ba060`), the character's model
    /// loads on its own (`0x81f8f0`, flags 0). Until the art is in, the old stage and the character
    /// on it stay; once it is, the new stage stands in that frame, its character not yet built.
    #[test]
    fn a_stage_swaps_once_its_art_is_in_never_waiting_on_its_character() {
        let race = |race| {
            let GlueLook::Create(l) = create_look(1, 0) else {
                unreachable!()
            };
            GlueLook::Create(CreateLook { race, ..l })
        };
        let ask_stage = |app: &mut App, which, handle| {
            app.world_mut().resource_mut::<GluePreview>().scene = Some(which);
            app.world_mut().resource_mut::<CreateScene>().pending =
                Some(PendingSwap { which, handle });
        };
        let stage = |app: &App| app.world().resource::<CreateScene>().which;

        // Nothing standing: no character to keep, the stage swaps at once.
        let (mut app, _) = glue_frames();
        ask_stage(&mut app, GlueScene::Orc, Handle::default());
        app.update();
        assert_eq!(
            stage(&app),
            Some(GlueScene::Orc),
            "an empty stage swaps at once"
        );

        // The art still loading: the old stage and its character stay, however long.
        let (mut app, root2) = glue_frames();
        click(&mut app, race(1));
        let old = standing(&app, root2)[0];
        app.update();
        ask_stage(&mut app, GlueScene::Orc, Handle::default());
        click(&mut app, race(2));
        for _ in 0..3 {
            assert_eq!(stage(&app), Some(GlueScene::Human), "held for its art");
            assert!(shown(&app, old), "the old character stays on the old stage");
            app.update();
        }
        // The art in: the stage swaps in that frame.
        let art = app
            .world_mut()
            .resource_mut::<Assets<M2Model>>()
            .add(empty_stage());
        app.world_mut()
            .resource_mut::<CreateScene>()
            .pending
            .as_mut()
            .expect("the swap pends")
            .handle = art;
        app.update();
        assert_eq!(
            stage(&app),
            Some(GlueScene::Orc),
            "swapped once its art is in"
        );
        assert!(
            app.world().get_entity(old).is_err(),
            "the old character went with it"
        );

        // Art and click in one frame: the stage swaps with its character not built.
        let (mut app, root3) = glue_frames();
        click(&mut app, race(1));
        let old = standing(&app, root3)[0];
        app.update();
        let art = app
            .world_mut()
            .resource_mut::<Assets<M2Model>>()
            .add(empty_stage());
        ask_stage(&mut app, GlueScene::Orc, art);
        click(&mut app, race(2));
        assert_eq!(
            stage(&app),
            Some(GlueScene::Orc),
            "the stage does not wait on the character"
        );
        assert!(
            app.world().get_entity(old).is_err(),
            "the old character went"
        );
        let new = standing(&app, root3);
        assert_eq!(new.len(), 1);
        assert!(
            shown(&app, new[0]) && !built(&app, new[0]),
            "the new one shows as it builds"
        );

        // The pure rule.
        assert!(may_swap(false, false));
        assert!(!may_swap(true, false));
        assert!(may_swap(true, true));
    }
}
