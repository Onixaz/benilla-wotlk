//! The glue booth: one booth slot, with no wire entity, standing the glue screens' background
//! scene (`UI_MainMenu` at login, `UI_<Race>` at create and select) with a live, rotatable
//! character in it. The parts come pre-assembled in [`GluePreviewBake`]; this module lights,
//! poses, seats and yaws them, and the bake lands in [`super::PortraitImages`] under
//! [`GLUE_SLOT`].

use benilla_assets::M2Model;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraMainTextureUsages, PerspectiveProjection};
use bevy::prelude::*;
use bevy::render::render_resource::TextureUsages;
use bevy::window::PrimaryWindow;

use crate::entities::Creatures;
use benilla_assets::m2_url;
use benilla_assets::materials::WowModelMaterial;

use super::framing::{
    attachment_point, diag_to_vert, glue_box_aspect, glue_box_physical, glue_scene_framing,
    stock_pane_view, ArtExtent, GLUE_AUTHORED_ASPECT, PORTRAIT_ASPECT,
};
use super::{
    aim, body_frame, spawn_booth_effects, spawn_booth_model, Booth, BoothBillboardSpec, BoothCam,
    BoothCams, BoothEffects, BoothInstance, BoothLight, BoothMotion, BoothPart, BoothRider,
    BoothTwins, Booths, PortraitImages, PortraitSource, VariantLane, GLUE_LAYER,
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
    /// The revision of the pet bake standing at [`Self::pet_spot`], so a re-bake happens once.
    pet_baked: Option<u64>,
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
    /// Bumped on every scene spawn; `sync_glue_booth` keys on it to re-light the character.
    rev: u64,
    /// The requested stage not yet committed ([`PendingSwap`]).
    pending: Option<PendingSwap>,
}

impl CreateScene {
    /// No scene up, over its two roots.
    fn empty(root: Entity, pet_root: Entity) -> Self {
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
            pet_baked: None,
            fog: None,
            stage: 0,
            ghost: false,
            lights: Default::default(),
            light: None,
            variants: default(),
            rev: 0,
            pending: None,
        }
    }
}

/// A requested stage swap, held until both halves are ready. The scene M2 and the character's
/// assembly land frames apart, and whichever came first would stand the wrong character in the
/// wrong stage; the reference's `SelectCharacter` loads both in one blocking call. The loads start
/// on the click; only the commit waits.
struct PendingSwap {
    /// The requested scene.
    which: GlueScene,
    /// Its model, loading since the click.
    handle: Handle<M2Model>,
    /// `Time<Real>` at the click, for [`GLUE_SWAP_HOLD_SECS`].
    since: f32,
}

/// The bound on that hold, so a look whose assembly never completes cannot freeze the screen.
const GLUE_SWAP_HOLD_SECS: f32 = 2.0;

/// Whether the stage may swap this frame: nothing coherent is `standing`, both the requested art
/// and body are ready, or the hold has reached [`GLUE_SWAP_HOLD_SECS`].
fn may_swap(standing: bool, art_ready: bool, body_ready: bool, waited: f32) -> bool {
    !standing || (art_ready && body_ready) || waited >= GLUE_SWAP_HOLD_SECS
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

/// One assembled preview mesh, the tuple-driven counterpart of [`super::PortraitPart`].
#[derive(Clone)]
pub(crate) struct PreviewPart {
    pub(crate) static_mesh: Handle<Mesh>,
    pub(crate) skinned_mesh: Option<Handle<Mesh>>,
    pub(crate) material: Handle<WowModelMaterial>,
    /// The batch's material loops ([`PreviewLoops`]).
    pub(crate) loops: PreviewLoops,
    /// The batch's transparent sort key.
    pub(crate) sort: Option<benilla_formats::BatchSort>,
    /// Translucency twins ([`BoothTwins`]), drawn when the bake's instance alpha is below 1.
    pub(crate) twins: BoothTwins,
}

/// One equipment rider (helm, shoulder, sheathed weapon), seated under the body's `bone` joint at
/// `offset`; the booth twin of [`crate::portrait::PortraitRider`].
#[derive(Clone)]
pub(crate) struct PreviewRider {
    pub(crate) mesh: Handle<Mesh>,
    pub(crate) material: Handle<WowModelMaterial>,
    pub(crate) bone: u16,
    pub(crate) offset: Vec3,
    /// As [`PreviewPart::twins`]; an attached model composes onto its wearer's instance alpha.
    pub(crate) twins: BoothTwins,
    /// The batch's material loops ([`PreviewLoops`]).
    pub(crate) loops: PreviewLoops,
    /// The batch's transparent sort key.
    pub(crate) sort: Option<benilla_formats::BatchSort>,
    /// As [`crate::portrait::PortraitRider::pose`].
    pub(crate) pose: Option<super::PosedRider>,
}

/// A booth batch's animated material: its authored alpha (colour alpha × transparency weight), its
/// time-varying tint and its texture transform, each sampled off its own model's sequence, as in
/// the world (`0x82f0f0` at `0x82e6fd`).
#[derive(Clone, Default)]
pub(crate) struct PreviewLoops {
    pub(crate) alpha: Option<std::sync::Arc<benilla_formats::AlphaAnim>>,
    /// The colour track's tint, only when it varies in time; a constant one is already in the
    /// material.
    pub(crate) rgb: Option<std::sync::Arc<benilla_formats::RgbAnim>>,
    /// The texture transform, only when it animates.
    pub(crate) uv: Option<std::sync::Arc<benilla_world::doodad_anim::UvLoops>>,
}

/// One camera-facing batch on the preview, the world's billboard card rebuilt for the booth
/// camera ([`super::booth::face_booth_billboards`]): the character's eye-glow (geoset 302, on its
/// rigged bone, offset `ZERO`), an equipped item's batch (a wand's gem; 270 of the 2681 `Item\`
/// models author one), or an item glow's (`Sparkle_A.m2`, `ItemVisuals` 28). An item batch's
/// offset carries the attach point and the batch's own pivot.
#[derive(Clone)]
pub(crate) struct PreviewBillboard {
    pub(crate) mesh: Handle<Mesh>,
    pub(crate) material: Handle<WowModelMaterial>,
    pub(crate) bone: u16,
    /// The card's pivot in that bone's joint frame (Bevy axes).
    pub(crate) offset: Vec3,
    pub(crate) kind: benilla_formats::BillboardKind,
    /// As [`PreviewPart::twins`].
    pub(crate) twins: BoothTwins,
    /// The batch's material loops ([`PreviewLoops`]).
    pub(crate) loops: PreviewLoops,
    /// The batch's transparent sort key.
    pub(crate) sort: Option<benilla_formats::BatchSort>,
    /// The card belongs to a worn item or its glow, not the character itself.
    pub(crate) attached: bool,
}

/// One effect-bearing model on the preview: its emitters and its seat, a body bone and an offset
/// in that bone's frame, hosted as [`sync_glue_scene`] hosts a scene's braziers. Either an
/// equipped item's own emitters (a pauldron's sparkle, a torch's flame) at the slot's attach
/// point, or a weapon's `ItemVisuals` glow (32 of the 35 shipped glow models are pure emitters)
/// at the attach point plus the glow slot's offset on the weapon.
#[derive(Clone)]
pub(crate) struct PreviewEffects {
    pub(crate) bone: u16,
    pub(crate) offset: Vec3,
    pub(crate) scale: f32,
    pub(crate) emitters: Vec<benilla_assets::ModelEmitter>,
}

/// The select screen's ghost treatment of the body, applied by the reference for a record with flag
/// `0x2000` at `+0xfc`: `SpellVisualKit` 989, the state kit of spell 8326 "Ghost" that the world
/// ghost rides, resolved through [`crate::aura_visual::node_for`]. There is no ramp: the world's
/// 1000 ms alpha ease is never reached, and the values go straight.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct GhostKit {
    /// The whole-model modulate colour (CharProc 1, `cc+0x184..0x18c`).
    pub(crate) tint: [u8; 3],
    /// The whole-model alpha (CharProc 14, `cc+0x180`), applied instantly.
    pub(crate) alpha: f32,
}

/// The entities-side builder's output for the current look, with a revision that bumps on a new
/// bake or a clear; the booth re-bakes only when `revision` changes.
#[derive(Resource, Default)]
pub(crate) struct GluePreviewBake {
    pub(crate) look: Option<GlueLook>,
    pub(crate) display_id: u32,
    pub(crate) parts: Vec<PreviewPart>,
    pub(crate) riders: Vec<PreviewRider>,
    /// Every emitter-bearing model the look wears ([`PreviewEffects`]).
    pub(crate) effects: Vec<PreviewEffects>,
    /// The look's camera-facing batches ([`PreviewBillboard`]), faced to the booth camera.
    pub(crate) billboards: Vec<PreviewBillboard>,
    /// Per-hand weapon grip `[right, left]`, closing into `HandsClosed`.
    pub(crate) grip: [bool; 2],
    /// The selection's ghost kit ([`GhostKit`]); its effect models are already in the lists above.
    pub(crate) ghost: Option<GhostKit>,
    pub(crate) revision: u64,
}

/// The select screen's pet, the reference's secondary model (`record+0x114`). Its own resource so
/// a pet landing late does not re-bake the character. Empty unless the character is a living
/// hunter or warlock (the server zeroes the triple otherwise).
#[derive(Resource, Default)]
pub(crate) struct GluePetBake {
    /// The pet's `CreatureDisplayInfo` id; 0 means no pet.
    pub(crate) display_id: u32,
    pub(crate) parts: Vec<PreviewPart>,
    /// The pet's camera-facing batches (a voidwalker's eyes).
    pub(crate) billboards: Vec<PreviewBillboard>,
    /// The pet model's own emitters (the imp's flame jets), riding its own joints.
    pub(crate) emitters: Vec<benilla_assets::ModelEmitter>,
    /// The render scale, the `CreatureFamily` level ramp
    /// ([`benilla_formats::CreatureFamily::scale_at`]): the reference overwrites the display's
    /// scale product with it. The glue pet has no wire object to carry a scale.
    pub(crate) scale: f32,
    pub(crate) revision: u64,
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
            // Its combine is the UI pass's ground ([`crate::world_backdrop::SceneBackdrop`]).
            output_mode: bevy::camera::CameraOutputMode::Skip,
            ..default()
        },
        // The reference's glue FFX pass pair around the scene (`0x8c1770`, `0x8c1010`); the
        // GlueXML frames draw over it, so a ghost selection tints the scene and not the UI.
        benilla_world::ffx_glow::FfxGlow::GLUE_SCENE,
        crate::world_backdrop::SceneBackdrop,
        // A main texture apart from the UI camera's, which samples this one while it draws: Bevy
        // shares one between the cameras of a target whose format, samples and usages agree.
        CameraMainTextureUsages(TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING),
        // Placeholder: `sync_glue_booth` sets transform and projection on the first bake.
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

/// Drive the background scene ([`CreateScene`]): load and spawn the race's `UI_*` model, seat the
/// character, and hold the booth camera on the scene's camera 0.
#[allow(clippy::type_complexity)]
pub(super) fn sync_glue_scene(
    mut commands: Commands,
    preview: Res<GluePreview>,
    mut scene: ResMut<CreateScene>,
    booths: Res<Booths>,
    asset_server: Res<AssetServer>,
    m2s: Res<Assets<M2Model>>,
    booth_light: Res<BoothLight>,
    mut mats: benilla_world::model_render::M2BatchMaterials,
    anim_data: Option<Res<crate::creature_anim::AnimData>>,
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
    // The swap gate's inputs ([`PendingSwap`]).
    swap: (Res<GluePreviewBake>, Res<Time<bevy::time::Real>>),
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
    let (bake, real) = swap;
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
            clear_pet(&mut commands, &mut scene);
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
    if scene.which == Some(which) {
        // The requested stage is already standing: no swap pends.
        scene.pending = None;
    }
    if scene.which != Some(which) {
        // The pair swaps together or not at all ([`PendingSwap`]).
        let now = real.elapsed_secs();
        let pending = match scene.pending.take() {
            Some(p) if p.which == which => p,
            _ => PendingSwap {
                which,
                handle: asset_server.load(m2_url(&which.model_path())),
                since: now,
            },
        };
        // `build_glue_preview` publishes the look it built.
        let art_ready = m2s.get(&pending.handle).is_some();
        let body_ready = bake.look == preview.look;
        // An empty stage has no pair to break.
        let standing = bake.look.is_some() && !bake.parts.is_empty();
        let waited = now - pending.since;
        if !may_swap(standing, art_ready, body_ready, waited) {
            scene.pending = Some(pending);
            return; // hold the coherent pair already on the stage
        }
        if standing && waited >= GLUE_SWAP_HOLD_SECS {
            warn!(
                "glue scene: UI_{token} swapping after {waited:.1}s without its pair (art \
                 {art_ready}, body {body_ready}) — the bound is GLUE_SWAP_HOLD_SECS"
            );
        }
        scene.which = Some(which);
        scene.handle = Some(pending.handle);
        scene.spawned = false;
        scene.cam = None;
        scene.art = None;
        // `viewport_aspect` stays: the frame is the window's, not the stage's.
        scene.char_spot = Vec3::ZERO;
        clear_pet(&mut commands, &mut scene);
        commands.entity(scene.root).despawn_related::<Children>();
        // The model may still be loading: strip the old rig state off the root now.
        super::clear_booth_rig(&mut commands, scene.root);
    } else if scene.spawned && (scene.fog != fog || scene.stage != preview.stage) {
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
            // The character and the pet re-bake onto the rewritten buffer.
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
        // A rebuilt scene moved the seat, so the standing pet re-seats.
        scene.pet_baked = None;
        scene.rev += 1; // the character re-lights onto the scene rig (sync_glue_booth's key)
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
            crate::model_frame::fit_view(&mut cam, &mut lens, &global, &mut frustum, Some(target));
        }
    }
}

/// Re-bake the glue booth when the parts or the scene's rig change, relit onto the scene's rig
/// (the reference's glue character is scene-lit) or the studio buffer, and spin it to the yaw.
pub(super) fn sync_glue_booth(
    mut commands: Commands,
    preview: Res<GluePreview>,
    bake: Res<GluePreviewBake>,
    mut booths: ResMut<Booths>,
    mut scene: Option<ResMut<CreateScene>>,
    mut booth_light: ResMut<BoothLight>,
    mut materials: ResMut<Assets<WowModelMaterial>>,
    creatures: Option<Res<Creatures>>,
    anim_data: Option<Res<crate::creature_anim::AnimData>>,
    mut cams: BoothCams,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    // The ghost's whole-model tint, the reference's `cc+0x184..0x18c`.
    mut tints: ResMut<benilla_world::instance_tint::InstanceTints>,
    // The scene's UV and tint lane, which a rider's and a card's loops join.
    (mut uv_reg, mut tint_reg, mut anim_table): (
        ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
        ResMut<benilla_world::doodad_anim::TintAnimMaterials>,
        ResMut<benilla_world::mat_anim_table::MatAnimTable>,
    ),
    mut last: Local<Option<(u64, f32, u64)>>,
) {
    let Some(booth) = booths.0.get_mut(GLUE_SLOT) else {
        return;
    };
    let (spot, stage, stage_scale, scene_rev) =
        scene
            .as_deref()
            .map_or((Vec3::ZERO, Quat::IDENTITY, 1.0, 0), |s| {
                if s.spawned {
                    (s.char_spot, s.char_facing, s.char_scale, s.rev)
                } else {
                    (Vec3::ZERO, Quat::IDENTITY, 1.0, s.rev)
                }
            });
    let (last_rev, last_yaw, last_scene) = last.unwrap_or((u64::MAX, f32::NAN, u64::MAX));
    // `sync_glue_scene` runs first and commits a stage only beside its character, so a standing
    // stage matching the request means this bake may show ([`PendingSwap`]).
    let staged = scene.as_deref().is_none_or(|s| s.which == preview.scene);
    let rebake = staged && (last_rev != bake.revision || last_scene != scene_rev);
    let reyaw = last_yaw != preview.yaw;
    if !rebake && !reyaw {
        return;
    }

    if rebake {
        // Empty parts (nothing selected, or the model failed): clear the booth.
        if bake.parts.is_empty() {
            commands.entity(booth.root).despawn_related::<Children>();
            // The rig state on the root needs its own strip.
            super::clear_booth_rig(&mut commands, booth.root);
            booth.rigged = false;
            booth.parked = false;
            *last = Some((bake.revision, preview.yaw, scene_rev));
            apply_yaw(
                &mut commands,
                booth.root,
                spot,
                stage,
                stage_scale,
                preview.yaw,
            );
            return;
        }
        // The rig comes from the display cache the builder gated on; if not ready, retry.
        let Some(creatures) = creatures.as_deref() else {
            return;
        };
        let (Some(rig), Some(anchors)) = (
            creatures.display_rig(bake.display_id),
            creatures.display_anchors(bake.display_id),
        ) else {
            return;
        };
        let scene_buf = scene
            .as_deref()
            .and_then(|s| if s.spawned { s.light.clone() } else { None });
        let relight = |material: &Handle<WowModelMaterial>,
                       scene: &mut Option<ResMut<CreateScene>>,
                       booth_light: &mut BoothLight,
                       materials: &mut Assets<WowModelMaterial>| {
            match (&scene_buf, scene.as_deref_mut()) {
                // No parts-key retry here, so fall back rather than leave the pane empty.
                (Some(buf), Some(s)) => super::material_variant(
                    &mut s.variants,
                    buf,
                    material,
                    materials,
                    VariantLane::RigUnfogged,
                )
                .unwrap_or_else(|| material.clone()),
                _ => booth_light.studio.variant(material, materials),
            }
        };
        // One instance alpha per M2 model, which attached models compose onto.
        let instance = BoothInstance {
            alpha: bake.ghost.map_or(1.0, |g| g.alpha),
        };
        // Each twin relights onto its steady sibling's buffer; a pane alpha below 1 reads them
        // even when the bake itself spawned opaque.
        let relight_twins =
            |t: &BoothTwins,
             scene: &mut Option<ResMut<CreateScene>>,
             booth_light: &mut BoothLight,
             materials: &mut Assets<WowModelMaterial>| BoothTwins {
                blend: t
                    .blend
                    .as_ref()
                    .map(|m| relight(m, scene, booth_light, materials)),
                zfill: t
                    .zfill
                    .as_ref()
                    .map(|m| relight(m, scene, booth_light, materials)),
            };
        // A batch's texture transform and tint run on the scene's lane, as the scene's
        // own batches do; only on the scene's relit variants, since a studio variant is shared
        // with the stills.
        let mut lane = |loops: &PreviewLoops,
                        material: &Handle<WowModelMaterial>,
                        twins: &BoothTwins,
                        materials: &mut Assets<WowModelMaterial>| {
            if scene_buf.is_none() {
                return false;
            }
            register_preview_loops(
                loops,
                material,
                twins,
                (&mut uv_reg, &mut tint_reg, &mut anim_table),
                materials,
            )
        };
        let booth_parts: Vec<BoothPart> = bake
            .parts
            .iter()
            .map(|p| {
                let material = relight(&p.material, &mut scene, &mut booth_light, &mut materials);
                let twins = relight_twins(&p.twins, &mut scene, &mut booth_light, &mut materials);
                BoothPart {
                    sort: p.sort,
                    skinned: p.skinned_mesh.clone(),
                    static_mesh: p.static_mesh.clone(),
                    mat_anim: lane(&p.loops, &material, &twins, &mut materials),
                    material,
                    twins,
                    alpha_anim: p.loops.alpha.clone(),
                }
            })
            .collect();
        let booth_riders: Vec<BoothRider> = bake
            .riders
            .iter()
            .map(|r| {
                let material = relight(&r.material, &mut scene, &mut booth_light, &mut materials);
                let twins = relight_twins(&r.twins, &mut scene, &mut booth_light, &mut materials);
                BoothRider {
                    mesh: r.mesh.clone(),
                    mat_anim: lane(&r.loops, &material, &twins, &mut materials),
                    material,
                    bone: r.bone,
                    offset: r.offset,
                    twins,
                    alpha_anim: r.loops.alpha.clone(),
                    sort: r.sort,
                    pose: r.pose.clone(),
                }
            })
            .collect();
        let booth_billboards: Vec<BoothBillboardSpec> = bake
            .billboards
            .iter()
            .map(|b| {
                let material = relight(&b.material, &mut scene, &mut booth_light, &mut materials);
                let twins = relight_twins(&b.twins, &mut scene, &mut booth_light, &mut materials);
                BoothBillboardSpec {
                    sort: b.sort,
                    mesh: b.mesh.clone(),
                    mat_anim: lane(&b.loops, &material, &twins, &mut materials),
                    material,
                    bone: b.bone,
                    offset: b.offset,
                    kind: b.kind,
                    twins,
                    alpha_anim: b.loops.alpha.clone(),
                    attached: b.attached,
                }
            })
            .collect();
        // `WOW_BOOTH_LOG=1`: which display was baked, and whether the look or the scene rig
        // triggered it.
        if super::booth_log() {
            println!(
                "[booth] glue rebake display={} parts={} riders={} bake_rev={} scene_rev={scene_rev} by={}",
                bake.display_id,
                bake.parts.len(),
                bake.riders.len(),
                bake.revision,
                if last_rev != bake.revision { "look" } else { "scene" },
            );
        }
        commands.entity(booth.root).despawn_related::<Children>();
        let mut booth_rig = spawn_booth_model(
            &mut commands,
            &mut palettes,
            booth.root,
            booth.layer.clone(),
            &booth_parts,
            &booth_riders,
            rig.inverse_bindposes
                .as_ref()
                .map(|ibp| (rig.skeleton, ibp, rig.animations)),
            anim_data.as_deref().map(|a| &a.0),
            BoothMotion::Loop, // the glue preview is a live scene, not a still
            bake.grip,         // close each hand that holds a weapon
            &booth_billboards,
            instance,
        );
        // The whole-model tint ([`GhostKit::tint`]), per rig slot, identity when living so a
        // ghost's colour never carries over.
        let tint = match bake.ghost {
            Some(g) => benilla_world::instance_tint::pack(g.tint),
            None => benilla_world::instance_tint::IDENTITY,
        };
        tints.set(booth_rig.slot(), tint);
        // A posed item draws through its own slot, and the tint composes onto attached models.
        for slot in booth_rig.item_slots() {
            tints.set(slot, tint);
        }
        // The worn items' effects, through the reference's world attach primitive; the enum carries
        // no enchant, so only intrinsic effects show.
        let (fx_emitters, fx_frames) = spawn_booth_effects(
            &mut commands,
            &mut booth_rig,
            &booth.layer,
            scene_buf.as_ref(),
            &bake
                .effects
                .iter()
                .map(|fx| BoothEffects {
                    bone: fx.bone,
                    offset: fx.offset,
                    scale: fx.scale,
                    emitters: fx.emitters.clone(),
                })
                .collect::<Vec<_>>(),
            instance,
        );
        if fx_emitters > 0 {
            info!(
                "glue booth: {fx_emitters} item emitter(s) up on {} effect model(s), \
                 {fx_frames} on a billboard frame",
                bake.effects.len()
            );
        }
        // A fresh bake is animated by construction; the park state is the new rig's.
        booth.rigged = booth_rig.rigged();
        booth_rig.finish(&mut commands);
        booth.parked = false;
        // The fallback framing with no scene up: the model's `<PlayerModel>` pane camera, at the
        // bake's aspect, as it shows only for the frames before the scene's camera takes over.
        let (t, _) = body_frame(&anchors, 1.0);
        let record_fov = anchors
            .pane_camera
            .map_or(super::framing::PANE_FIXED_FOV, |c| c.fov);
        if !scene.as_deref().is_some_and(|s| s.spawned) {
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
    apply_yaw(
        &mut commands,
        booth.root,
        spot,
        stage,
        stage_scale,
        preview.yaw,
    );
    // A yaw-only pass must not record revisions it did not commit, or a held pair never retries.
    *last = Some((
        if rebake { bake.revision } else { last_rev },
        preview.yaw,
        if rebake { scene_rev } else { last_scene },
    ));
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

/// Stand the select screen's pet on scene attachment 1 (the reference's secondary model), relit
/// onto the scene's rig, only while a scene is up. It does not yaw: the reference's facing call
/// turns the character alone.
pub(super) fn sync_glue_pet(
    mut commands: Commands,
    pet: Res<GluePetBake>,
    booths: Res<Booths>,
    mut scene: Option<ResMut<CreateScene>>,
    mut materials: ResMut<Assets<WowModelMaterial>>,
    creatures: Option<Res<Creatures>>,
    anim_data: Option<Res<crate::creature_anim::AnimData>>,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    // The scene's UV and tint lane, which the pet's loops join.
    (mut uv_reg, mut tint_reg, mut anim_table): (
        ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
        ResMut<benilla_world::doodad_anim::TintAnimMaterials>,
        ResMut<benilla_world::mat_anim_table::MatAnimTable>,
    ),
) {
    let Some(scene) = scene.as_deref_mut() else {
        return;
    };
    let Some(booth) = booths.0.get(GLUE_SLOT) else {
        return;
    };
    // No pet on this character: clear once and stop.
    if pet.display_id == 0 || pet.parts.is_empty() {
        if scene.pet_baked.is_some() {
            clear_pet(&mut commands, scene);
        }
        return;
    }
    if !scene.spawned {
        return; // no stage yet: nothing to stand on, nothing to be lit by
    }
    if scene.pet_baked == Some(pet.revision) {
        return; // already standing, unchanged
    }
    // The rig comes from the display cache that produced the parts; if not ready, retry.
    let (Some(creatures), Some(light)) = (creatures.as_deref(), scene.light.clone()) else {
        return;
    };
    let Some(rig) = creatures.display_rig(pet.display_id) else {
        return;
    };
    let relight = |material: &Handle<WowModelMaterial>,
                   variants: &mut std::collections::HashMap<
        AssetId<WowModelMaterial>,
        Handle<WowModelMaterial>,
    >,
                   materials: &mut Assets<WowModelMaterial>| {
        super::material_variant(
            variants,
            &light,
            material,
            materials,
            VariantLane::RigUnfogged,
        )
        .unwrap_or_else(|| material.clone())
    };
    let relight_twins =
        |t: &BoothTwins,
         variants: &mut std::collections::HashMap<
            AssetId<WowModelMaterial>,
            Handle<WowModelMaterial>,
        >,
         materials: &mut Assets<WowModelMaterial>| BoothTwins {
            blend: t.blend.as_ref().map(|m| relight(m, variants, materials)),
            zfill: t.zfill.as_ref().map(|m| relight(m, variants, materials)),
        };
    let mut lane = |loops: &PreviewLoops,
                    material: &Handle<WowModelMaterial>,
                    twins: &BoothTwins,
                    materials: &mut Assets<WowModelMaterial>| {
        register_preview_loops(
            loops,
            material,
            twins,
            (&mut uv_reg, &mut tint_reg, &mut anim_table),
            materials,
        )
    };
    let booth_parts: Vec<BoothPart> = pet
        .parts
        .iter()
        .map(|p| {
            let material = relight(&p.material, &mut scene.variants, &mut materials);
            let twins = relight_twins(&p.twins, &mut scene.variants, &mut materials);
            BoothPart {
                sort: p.sort,
                skinned: p.skinned_mesh.clone(),
                static_mesh: p.static_mesh.clone(),
                mat_anim: lane(&p.loops, &material, &twins, &mut materials),
                material,
                alpha_anim: p.loops.alpha.clone(),
                twins,
            }
        })
        .collect();
    let booth_billboards: Vec<BoothBillboardSpec> = pet
        .billboards
        .iter()
        .map(|b| {
            let material = relight(&b.material, &mut scene.variants, &mut materials);
            let twins = relight_twins(&b.twins, &mut scene.variants, &mut materials);
            BoothBillboardSpec {
                sort: b.sort,
                attached: false,
                mesh: b.mesh.clone(),
                mat_anim: lane(&b.loops, &material, &twins, &mut materials),
                material,
                bone: b.bone,
                offset: b.offset,
                kind: b.kind,
                twins,
                alpha_anim: b.loops.alpha.clone(),
            }
        })
        .collect();
    commands
        .entity(scene.pet_root)
        .despawn_related::<Children>();
    super::clear_booth_rig(&mut commands, scene.pet_root);
    let mut pet_rig = spawn_booth_model(
        &mut commands,
        &mut palettes,
        scene.pet_root,
        booth.layer.clone(),
        &booth_parts,
        &[], // a pet wears nothing
        rig.inverse_bindposes
            .as_ref()
            .map(|ibp| (rig.skeleton, ibp, rig.animations)),
        anim_data.as_deref().map(|a| &a.0),
        BoothMotion::Loop, // Stand, looping, like the character
        [false, false],    // …and no hands to grip with
        &booth_billboards,
        BoothInstance::default(),
    );
    // The pet's own emitters, on its own bones, scaled with `pet_root` (`sizeByInstanceScale`).
    let (emitters, fx_frames) = super::spawn_booth_own_emitters(
        &mut commands,
        &mut pet_rig,
        scene.pet_root,
        &booth.layer,
        Some(&light),
        // One authored clip loops forever, as a doodad's does.
        benilla_world::particles::EmitClock::Pinned,
        &pet.emitters,
    );
    // `anchor` writes the pose buffer, `finish` commits it.
    pet_rig.finish(&mut commands);
    // The seat: attachment 1's whole frame, times the family ramp scale.
    commands.entity(scene.pet_root).insert(
        Transform::from_translation(scene.pet_spot)
            .with_rotation(scene.pet_facing)
            .with_scale(Vec3::splat(pet.scale.max(0.01) * scene.pet_stage_scale)),
    );
    scene.pet_baked = Some(pet.revision);
    info!(
        "glue pet: display {} up — {} part(s), {} camera-facing, {} emitter(s) ({} on a billboard \
         frame), scale {:.3} at {:?}",
        pet.display_id,
        booth_parts.len(),
        booth_billboards.len(),
        emitters,
        fx_frames,
        pet.scale,
        scene.pet_spot,
    );
}

/// Tear the standing pet down (no pet on this character, or the stage went away).
fn clear_pet(commands: &mut Commands, scene: &mut CreateScene) {
    commands
        .entity(scene.pet_root)
        .despawn_related::<Children>();
    // The rig state lives on the root, which the despawn does not reach.
    super::clear_booth_rig(commands, scene.pet_root);
    scene.pet_baked = None;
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
/// scene's clear drops every quad under it ([`crate::ui_pass::ModelSlot::GlueScene`]).
pub(super) fn show_create_test(
    show: Option<Res<CreateTestShow>>,
    mut quads: ResMut<crate::ui_pass::UiQuads>,
) {
    if show.is_none() {
        return;
    }
    quads.overlays.push(crate::ui_pass::UiQuad {
        layer: crate::screen_layer::ScreenLayer::CreateTest,
        model: Some(crate::ui_pass::ModelSlot::GlueScene),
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
            .run_system_once(crate::ui_pass::spawn_ui_camera)
            .unwrap();
        world.flush();
        let key = |usages: &CameraMainTextureUsages, hdr: bool, msaa: &Msaa| {
            (usages.0, hdr, msaa.samples())
        };
        let mut scene = world.query_filtered::<(
            &CameraMainTextureUsages,
            Has<bevy::render::view::Hdr>,
            &Msaa,
        ), With<crate::world_backdrop::SceneBackdrop>>();
        let mut ui = world.query_filtered::<(
            &CameraMainTextureUsages,
            Has<bevy::render::view::Hdr>,
            &Msaa,
        ), With<crate::ui_pass::PlayerUiCamera>>();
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
            ..crate::char_select::test_character(1, "Boo")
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

    /// The reference loads the background and the character in one call (`SelectCharacter`).
    #[test]
    fn a_stage_swaps_only_beside_the_character_that_asked_for_it() {
        // Nothing standing (the login → select hop, an empty account): no pair to break.
        assert!(may_swap(false, false, false, 0.0));

        // A character is standing: neither half alone may swap the stage.
        assert!(
            !may_swap(true, true, false, 0.0),
            "the stage's art landed first — swapping now stands the OUTGOING body in it"
        );
        assert!(
            !may_swap(true, false, true, 0.0),
            "the body assembled first — swapping now is the same mispairing, reversed"
        );
        assert!(
            may_swap(true, true, true, 0.0),
            "both halves ready: swap, in one frame"
        );

        // The hold is bounded: a look whose assembly never completes must not freeze the screen.
        assert!(!may_swap(true, true, false, GLUE_SWAP_HOLD_SECS - 0.01));
        assert!(may_swap(true, true, false, GLUE_SWAP_HOLD_SECS));
    }
}
