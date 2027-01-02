//! Widget kinds: [`FrameKind`], [`RegionKind`] and the per-kind state, [`KindState`].

use std::collections::VecDeque;

use super::{FrameHandle, RegionHandle};

mod cooldown;
mod editbox;
mod messageframe;
mod quest_poi;
pub use cooldown::*;
pub use editbox::*;
pub use messageframe::*;
pub use quest_poi::*;

/// A [`Frame`]'s widget class; one with modeled behavior carries it in [`Frame::kind_state`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FrameKind {
    /// A plain `Frame`, the base container.
    Frame,
    /// The world frame, the singleton the world renders behind: a `Frame` to Lua, in stratum
    /// `WORLD` below `BACKGROUND`; hovered, it is not over the UI but runs scripts.
    WorldFrame,
    Button,
    CheckButton,
    EditBox,
    StatusBar,
    Slider,
    ScrollFrame,
    Model,
    /// The character model base: `Model` plus `SetUnit`, `RefreshUnit` and `SetRotation`, which a
    /// plain `<Model>` lacks.
    PlayerModel,
    /// `DressUpModel`: `PlayerModel` plus `Undress`, `Dress` and `TryOn`; a try-on is composed
    /// app-side against live equipment.
    DressUpModel,
    /// `TabardModel`: the character model base plus ten verbs.
    TabardModel,
    /// `MessageFrame`, `UIErrorsFrame`'s class: a sibling of the scrolling one.
    MessageFrame,
    /// `ScrollingMessageFrame`, the chat window's ring-buffered class; a sibling of
    /// [`FrameKind::MessageFrame`] whose offsets do not transfer.
    ScrollingMessageFrame,
    ColorSelect,
    SimpleHtml,
    MovieFrame,
    /// The `GameTooltip` family, a game-layer factory with 38 bindings.
    GameTooltip,
    /// The `<Minimap>` widget, a game-layer factory the app draws the map into.
    Minimap,
    /// The `Cooldown` widget (factory `0x51a380`): a `Frame` that paints its own sweep.
    Cooldown,
    /// `QuestPOIFrame` (registered at `0x5210c1`): the world map's quest blob layer.
    QuestPoiFrame,
}

impl FrameKind {
    /// A `Model` kind, carrying a [`ModelState`].
    pub fn is_model(self) -> bool {
        matches!(
            self,
            FrameKind::Model
                | FrameKind::PlayerModel
                | FrameKind::DressUpModel
                | FrameKind::TabardModel
        )
    }

    /// The names `IsObjectType` answers, the class first, then each it derives from. Each class's
    /// chain is a fixed list in the reference, so a table here. `ScrollingMessageFrame` derives
    /// from `Frame`, not `MessageFrame`; `SimpleHTML` keeps its capitals, unlike the `SimpleHtml`
    /// variant; `Cooldown` is its own frame class (`0x5ebe70`).
    pub(crate) fn type_chain(self) -> &'static [&'static str] {
        match self {
            FrameKind::Frame => &["Frame", "Region"],
            FrameKind::WorldFrame => &["Frame", "Region"],
            FrameKind::Button => &["Button", "Frame", "Region"],
            FrameKind::CheckButton => &["CheckButton", "Button", "Frame", "Region"],
            FrameKind::EditBox => &["EditBox", "Frame", "Region"],
            FrameKind::StatusBar => &["StatusBar", "Frame", "Region"],
            FrameKind::Slider => &["Slider", "Frame", "Region"],
            FrameKind::ScrollFrame => &["ScrollFrame", "Frame", "Region"],
            FrameKind::Model => &["Model", "Frame", "Region"],
            FrameKind::PlayerModel => &["PlayerModel", "Model", "Frame", "Region"],
            FrameKind::DressUpModel => &["DressUpModel", "PlayerModel", "Model", "Frame", "Region"],
            FrameKind::TabardModel => &["TabardModel", "PlayerModel", "Model", "Frame", "Region"],
            FrameKind::MessageFrame => &["MessageFrame", "Frame", "Region"],
            FrameKind::ScrollingMessageFrame => &["ScrollingMessageFrame", "Frame", "Region"],
            FrameKind::ColorSelect => &["ColorSelect", "Frame", "Region"],
            FrameKind::SimpleHtml => &["SimpleHTML", "Frame", "Region"],
            FrameKind::MovieFrame => &["MovieFrame", "Frame", "Region"],
            FrameKind::GameTooltip => &["GameTooltip", "Frame", "Region"],
            FrameKind::Minimap => &["Minimap", "Frame", "Region"],
            // `IsObjectType` (`0x5ebe70`) answers its own id, then the frame chain's.
            FrameKind::Cooldown => &["Cooldown", "Frame", "Region"],
            // `IsObjectType` (`0x58fb00`) answers its own name, then the frame chain's.
            FrameKind::QuestPoiFrame => &["QuestPOIFrame", "Frame", "Region"],
        }
    }
}

/// The kind of a [`Region`] leaf, the client's script-region non-frame objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegionKind {
    /// A `Texture` (BLP quad).
    Texture,
    /// A `FontString` (text run).
    FontString,
    /// A frame's title region, the drag handle `Frame:CreateTitleRegion()` makes: a plain Region
    /// that answers `"Region"` and has only the 19 Region methods.
    Title,
}

/// The state a modeled kind adds over a plain `Frame`, carried on the [`Frame`] node.
#[derive(Clone, Debug, PartialEq)]
pub enum KindState {
    /// No modeled per-kind state.
    None,
    /// `StatusBar`: a value filling a bar texture.
    StatusBar(StatusBarState),
    /// `Button`/`CheckButton`; the checkbox extends the button and uses the `checked` members.
    Button(ButtonState),
    /// `EditBox`: text, cursor, selection, flags and its FontString.
    EditBox(EditBoxState),
    /// `ScrollingMessageFrame`: the line ring, fades and scrollback.
    ScrollingMessage(ScrollingMessageState),
    /// `MessageFrame`: lines and `insertMode`, no ring or scrollback.
    Message(MessageFrameState),
    /// `ScrollFrame`: the scroll child and offsets. The reference's setter stores an offset
    /// unclamped; its range getter measures from the child's subtree.
    Scroll(ScrollFrameState),
    /// `Slider`, every scrollbar included.
    Slider(SliderState),
    /// `ColorSelect`.
    ColorSelect(ColorSelectState),
    /// The scene state of every model kind; the pixels are the app's.
    Model(ModelState),
    /// The `<Minimap>` widget's zoom, mask and player arrow; the tiles and blips are the app's.
    Minimap(MinimapState),
    /// The `GameTooltip` line stack, owner and fade.
    Tooltip(TooltipState),
    /// A `Cooldown`'s sweep clock and switches.
    Cooldown(CooldownState),
    /// A `QuestPOIFrame`'s blob settings.
    QuestPoi(QuestPoiState),
    /// A `MovieFrame`'s playback flags and captions; the pictures and sound are the app's.
    Movie(MovieState),
}

/// The `MovieFrame` (`CSimpleMovieFrame`) state the verbs and the caption pass read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MovieState {
    /// `+0x2a0`: a movie is open; `StopMovie` does nothing while it is clear.
    pub playing: bool,
    /// `+0x2a8`: `EnableSubtitles`, clear at construction.
    pub subtitles: bool,
    /// The open movie's captions.
    pub captions: Vec<MovieCaption>,
    /// The caption on screen, an index into `captions`.
    pub shown: Option<usize>,
}

/// One line of a movie's `.sbt` captions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovieCaption {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
}

impl KindState {
    /// The display lines of either message-frame class, which share the [`MessageLine`] record.
    pub fn message_lines(&self) -> Option<&VecDeque<MessageLine>> {
        match self {
            KindState::ScrollingMessage(smf) => Some(&smf.lines),
            KindState::Message(mf) => Some(&mf.lines),
            _ => None,
        }
    }

    /// The message kinds' sweep-skip generation ([`ScrollingMessageState::lines_gen`]).
    pub fn lines_gen(&self) -> Option<u64> {
        match self {
            KindState::ScrollingMessage(smf) => Some(smf.lines_gen),
            KindState::Message(mf) => Some(mf.lines_gen),
            _ => None,
        }
    }

    /// [`Self::message_lines`], mutably, for the measure's write-back.
    pub fn message_lines_mut(&mut self) -> Option<&mut VecDeque<MessageLine>> {
        match self {
            // Any mutable borrow counts as a text change for the measure sweep's skip token.
            KindState::ScrollingMessage(smf) => {
                smf.lines_gen = smf.lines_gen.wrapping_add(1);
                Some(&mut smf.lines)
            }
            KindState::Message(mf) => {
                mf.lines_gen = mf.lines_gen.wrapping_add(1);
                Some(&mut mf.lines)
            }
            _ => None,
        }
    }
}

/// A tooltip's anchor mode (`+0x2a0`), in 12340's numbering: `SetOwner` (`0x61eb40`) and
/// `SetAnchorType` (`0x61d3d0`) parse the twelve names (`0xa24d30`..`0xa24c7c`), and
/// `GetAnchorType` (`0x61d650`) reads them back. Placement (`0x61b040`): no owner or PRESERVE
/// changes nothing; any other mode clears the points, and modes 0..7 then set one on the owner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TooltipAnchor {
    /// `ANCHOR_LEFT` (0): the plate's BOTTOMRIGHT on the owner's TOPLEFT.
    Left,
    /// `ANCHOR_RIGHT` (1): the plate's BOTTOMLEFT on the owner's TOPRIGHT.
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
    TopLeft,
    Top,
    TopRight,
    /// `ANCHOR_CURSOR` (8): BOTTOM on the cursor every frame (`0x61b2fd`), offsets unused.
    Cursor,
    /// `ANCHOR_NONE` (9): cleared, and the caller points the plate. Every hide stores it
    /// (`0x61ea8a`); the ctor `0x61dee0` never writes `+0x2a0`, and the getter answers it for any
    /// id past 11 (`0x61d783`).
    #[default]
    None,
    /// `ANCHOR_PRESERVE` (10): the previous placement and its points are kept (`0x61b05c`).
    Preserve,
    /// `ANCHOR_CURSOR_RIGHT` (11): BOTTOMLEFT on the cursor plus the offsets every frame
    /// (`0x61b363`).
    CursorRight,
}

impl TooltipAnchor {
    /// The name `GetAnchorType()` answers (`0x61d79c`).
    pub const fn name(self) -> &'static str {
        match self {
            TooltipAnchor::Left => "ANCHOR_LEFT",
            TooltipAnchor::Right => "ANCHOR_RIGHT",
            TooltipAnchor::BottomLeft => "ANCHOR_BOTTOMLEFT",
            TooltipAnchor::Bottom => "ANCHOR_BOTTOM",
            TooltipAnchor::BottomRight => "ANCHOR_BOTTOMRIGHT",
            TooltipAnchor::TopLeft => "ANCHOR_TOPLEFT",
            TooltipAnchor::Top => "ANCHOR_TOP",
            TooltipAnchor::TopRight => "ANCHOR_TOPRIGHT",
            TooltipAnchor::Cursor => "ANCHOR_CURSOR",
            TooltipAnchor::None => "ANCHOR_NONE",
            TooltipAnchor::Preserve => "ANCHOR_PRESERVE",
            TooltipAnchor::CursorRight => "ANCHOR_CURSOR_RIGHT",
        }
    }

    /// The mode a name selects, in any case (a case-insensitive compare).
    pub fn from_name(name: &str) -> Option<Self> {
        [
            TooltipAnchor::Left,
            TooltipAnchor::Right,
            TooltipAnchor::BottomLeft,
            TooltipAnchor::Bottom,
            TooltipAnchor::BottomRight,
            TooltipAnchor::TopLeft,
            TooltipAnchor::Top,
            TooltipAnchor::TopRight,
            TooltipAnchor::Cursor,
            TooltipAnchor::None,
            TooltipAnchor::Preserve,
            TooltipAnchor::CursorRight,
        ]
        .into_iter()
        .find(|m| m.name().eq_ignore_ascii_case(name))
    }

    /// Modes 0..7's one point, the plate's and then the owner's (`0x61b264`).
    pub const fn owner_points(self) -> Option<(crate::layout::Point, crate::layout::Point)> {
        use crate::layout::Point;
        match self {
            TooltipAnchor::Left => Some((Point::BottomRight, Point::TopLeft)),
            TooltipAnchor::Right => Some((Point::BottomLeft, Point::TopRight)),
            TooltipAnchor::BottomLeft => Some((Point::TopRight, Point::BottomLeft)),
            TooltipAnchor::Bottom => Some((Point::Top, Point::Bottom)),
            TooltipAnchor::BottomRight => Some((Point::TopLeft, Point::BottomRight)),
            TooltipAnchor::TopLeft => Some((Point::BottomLeft, Point::TopLeft)),
            TooltipAnchor::Top => Some((Point::Bottom, Point::Top)),
            TooltipAnchor::TopRight => Some((Point::BottomRight, Point::TopRight)),
            TooltipAnchor::Cursor
            | TooltipAnchor::None
            | TooltipAnchor::Preserve
            | TooltipAnchor::CursorRight => None,
        }
    }
}

/// A `GameTooltip`'s state. Its lines are FontString regions named `<name>TextLeftN`/`TextRightN`,
/// made on demand and published as Lua globals, as the stock template's 30 pairs are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TooltipState {
    /// Lines currently filled (`NumLines`). Regions past this index exist but are hidden.
    pub num_lines: usize,
    /// Whether the most recent content clear found any lines; consumed by `OnTooltipCleared`.
    pub(crate) last_clear_had_lines: bool,
    /// The left-column FontString pool, index i = line i+1, grown on demand with no line cap.
    pub left_lines: Vec<RegionHandle>,
    /// The right-column pool (the `AddDoubleLine`/`TextRightN` half), parallel to `left_lines`.
    pub right_lines: Vec<RegionHandle>,
    /// `SetOwner`'s frame, dropped on hide.
    pub owner: Option<FrameHandle>,
    /// The mode, read back by `GetAnchorType()`.
    pub anchor: TooltipAnchor,
    /// `SetOwner`/`SetAnchorType`'s offsets (`+0x3e0`, `+0x3e4`), zeroed by every hide.
    pub offset: (f32, f32),
    /// `SetMinimumWidth`: a floor on the auto-sized width, cleared with the content.
    pub min_width: f32,
    /// `SetMinimumWidth`'s `force` (`+0x3dc`), read back by `GetMinimumWidth`.
    pub min_width_forced: bool,
    /// `FadeOut`'s countdown, the seconds left while armed (`+0x3cc`, `+0x3d0`); `SetOwner` and
    /// `Show` disarm it.
    pub fade: Option<f32>,
    /// The guid of the unit this tooltip shows (`+0x368`/`+0x36c`), whose `UNIT_FIELD_HEALTH`
    /// watcher (`0x61bf10`, registered at `0x6212e5`) re-drives the bar.
    pub unit_guid: Option<u64>,
    /// The corpse this tooltip shows (stored at `0x622458`), which its owner's name callback
    /// (`0x61dd20`) builds again; cleared with the content.
    pub corpse_guid: Option<u64>,
    /// The GameObject this tooltip shows (`+0x330`, stored at `0x626778`).
    pub object_guid: Option<u64>,
    /// A record that object's quest lines missed has landed, so its plate is due a rebuild
    /// (`0x61dce0`).
    pub object_stale: bool,
    /// The guid of the destructible building whose health this tooltip's bar shows, set by the
    /// GameObject plate (`0x626720`); its `GAMEOBJECT_BYTES_1` byte-3 watcher (`0x61bf80`)
    /// re-drives the bar.
    pub health_object: Option<u64>,
    /// Shows world-hover content, which fades when the hover is lost; a window hover never fades.
    pub world_owned: bool,
    /// Armed for a compare render: the next `SetInventoryItem` prepends "Currently Equipped"
    /// (`[arg+0x18]`, not the compact `[arg+0x14]`), surviving the stock caller's `SetOwner` in
    /// between (`MerchantFrame.xml:67-72`); the reference's route to the item builder is untraced.
    pub equipped_header_armed: bool,
    /// `SetPadding`: extra width past the content (`ItemRef.xml:40` sets 16 for the close button).
    pub padding: f32,
    /// Line 1 came from XML (`ShoppingTooltipTemplate`), so later lines clone the previous fonts.
    pub xml_declared_lines: bool,
    /// `AddTexture`'s slots in use (`+0x324`), each the 0-based line it sits on (`+0x2fc`); slot
    /// `i` is the template's `$parentTexture<i+1>`.
    pub texture_lines: Vec<usize>,
    /// The item shown, which every item setter records, its template held or in flight, and
    /// `GetItem` (`0x61ef10`) reads; 0 for none.
    pub item_id: u32,
    /// The shown item object's guid (`+0x360`), 0 for a link or a template.
    pub item_guid: u64,
    /// The shown item's link block (`+0x3a0`): what `GetItem` rebuilds its link from.
    pub item_link: crate::script::ItemLinkFields,
    /// The level a scaling item was shown at (`[tooltip+0x4d0]`, `0x62853a`), which the compare
    /// summary reads; 0 for any other item.
    pub item_shown_level: i32,
    /// The spell shown and the talent's next rank (`GetSpell`, `0x61f0f0`); 0 for none.
    pub spell_id: u32,
    pub next_rank_spell: u32,
    /// The quest shown (`SetHyperlink`'s toggle), 0 for none.
    pub quest_id: u32,
}

/// `AddTexture`'s slot count, the template's `$parentTexture1..10` (`0x61c8bd`, `cmp 0xa`).
pub const TOOLTIP_TEXTURE_SLOTS: usize = 10;
/// The gap between an `AddTexture` icon and its line's text (`[0xa246fc]`, 0.005 of the 1024-unit
/// width).
pub const TOOLTIP_TEXTURE_GAP: f32 = 0.005 * 1024.0;

/// The plate's text inset: the stock template seats `TextLeft1` at TOPLEFT (10, −10).
pub const TOOLTIP_PAD: f32 = 10.0;
/// The line gap: each `TextLeftN` hangs at the previous line's BOTTOMLEFT (0, −2).
pub const TOOLTIP_LINE_GAP: f32 = 2.0;
/// The least double-line column gap, the stock `TextRightN` offset; the reference's is untraced.
pub const TOOLTIP_DOUBLE_GAP: f32 = 40.0;
/// `FadeOut`'s countdown in seconds (`[0xa246d8]`); the alpha is the time left, capped at 1.
pub const TOOLTIP_FADE_SECS: f32 = 2.0;
/// A wrap-flagged line's width, pinned when it is appended; the reference's column is untraced.
pub const TOOLTIP_WRAP_WIDTH: f32 = 260.0;

/// A model pane's scene: the `Model` members every model kind carries, read and written by
/// `Model`'s 23 methods; the render is the app's.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelState {
    /// `SetModel`'s path as written (`.mdx`); the app's loader maps it to the shipped `.m2`.
    pub path: Option<String>,
    /// `PlayerModel:SetUnit`'s unit; it and [`Self::path`] each clear the other.
    pub unit: Option<String>,
    /// The guid `SetUnit` resolved [`Self::unit`] to and stored (`[+0x368]`, `0x5977f3`): the
    /// unit `RefreshUnit` and each show copy again (`0x597b28`, `0x59787c`), whatever the token
    /// names by then. A token naming nobody stores nothing (`0x597943`-`0x597945`);
    /// `SetCreature` and `SetPetStablePaperdoll` zero it (`0x5979e4`).
    pub unit_guid: Option<u64>,
    /// `PlayerModel:SetCreature`'s creature entry (`0x597960`), drawn from its cached record's
    /// display; `SetUnit`, `SetModel` and `ClearModel` drop it.
    pub creature: Option<u32>,
    /// Counts the calls that set [`Self::creature`] (`SetCreature`, `SetPetStablePaperdoll`):
    /// each builds a new model of the record's display (`0x597700`, `0x81f8f0` at `0x597772`),
    /// the same creature again included, so the host rebuilds on each.
    pub creature_set: u32,
    /// The creature record is stored (`[+0x378]`): set by `SetCreature` and
    /// `SetPetStablePaperdoll` (`0x5979f0`, `0x59785a`), dropped by every run of the setter
    /// (`SetUnit`, `RefreshUnit`, `Dress`: `0x5977ff`). [`Self::creature`] stays drawn until the
    /// pane hides; a show with neither a stored unit nor this record builds nothing.
    pub creature_stored: bool,
    /// The last `SetSequence` id (`[bone0 block + 0xf8]`); what plays is [`Self::armed`].
    pub sequence: i32,
    /// The pane's own scene clock in ms: its `OnUpdate` adds `trunc(elapsed · 1000)` only while
    /// shown; `AdvanceTime` is inert, `SetModel` keeps it.
    pub clock_ms: u64,
    /// The sequence on bone slot 0. A `SetSequence` id the file does not own stops what played and
    /// arms nothing.
    pub armed: Option<ArmedSequence>,
    /// `SetModel` ran and the loader's completion ([`ModelState::seed_from_facts`]) awaits facts.
    pub pending_seed: bool,
    /// `ReplaceIconTexture`'s override; `SetModel` and `ClearModel` drop it.
    pub icon: Option<String>,
    /// No size authored: the pane takes the file's box extent, `bboxExtent · 768·√(a²+1)` units,
    /// re-derived on aspect change; an authored size clears it for good.
    pub implicit_size: bool,
    /// Yaw in radians (`+0x39c`), one slot written by both `Model:SetFacing` and
    /// `PlayerModel:SetRotation`, so `GetFacing` reads either back.
    pub facing: f32,
    /// `SetModelScale`: the model's scale within the pane, default 1.
    pub scale: f32,
    /// The camera index still to install (`+0x320`): the ctor's `Some(0)`, or a `SetCamera` made
    /// before the facts. While it is `Some` the pane draws nothing.
    pub camera_pending: Option<i32>,
    /// The installed camera (`+0x31c`): a raw camera-table index, never via `cameraLookup`, drawn
    /// in perspective; `None`, the NULL camera an out-of-range index installs, draws orthographic.
    pub camera: Option<u32>,
    /// `SetPosition`: the model's offset within the pane's scene.
    pub position: (f32, f32, f32),
    pub light: ModelLight,
    /// `SetFogColor` as the reference stores it, one packed `0xAARRGGBB` dword, so a round trip
    /// keeps 8 bits a channel; the ctor's `0xffff_ffff` reads back as `1, 1, 1, 1`.
    pub fog_color: u32,
    /// Fog armed (`+0x3a4` bit 0): set by `SetFogColor` and `<FogColor>`, cleared by `ClearFog`,
    /// which leaves colour, near and far for the next `SetFogColor`.
    pub fog: bool,
    /// Fog near (`+0x3ac`): unclamped from `SetFogNear`, clamped `≥ 0` only from XML `fogNear`.
    pub fog_near: f32,
    /// Fog far (`+0x3b0`), shaped like [`Self::fog_near`]; the ctor's is `1.0`.
    pub fog_far: f32,
    /// A `ModelFFX`, the glue's model class. Its vtable differs from a plain `Model`'s in two slots
    /// past the destructor: its OnShow installs the glue glow pass and pins `LightParams.glow` to
    /// (0.30), and its layer-2 paint callback brackets the model paint with the full-screen-effect
    /// pass pair.
    pub ffx: bool,
    /// `SetGlow(value)`: the model's glow, `None` until a script sets one.
    pub glow: Option<f32>,
    /// A `ModelFFX`'s custom lights: the background's, the character's and the pet's sets
    /// (`AddLight`, `AddCharacterLight`, `AddPetLight`), each two arrays of up to four,
    /// `ResetLights` clearing all six.
    pub ffx_lights: [[Vec<ModelLight>; 2]; 3],
    /// The scene's lighting callback is the select screen's (`0x4e3a20`, installed by
    /// `SetCharSelectBackground`); it rides the model instance, so the next `SetModel` or
    /// `ClearModel` drops it.
    pub select_lighting: bool,
    /// The number of the instance the last `SetModel` made: the reference builds a new one on every
    /// call, its scene starting over, even for the file it held. 0 for none.
    pub instance: u64,
}

/// A model pane's armed fog, all the renderer needs ([`ModelState::armed_fog`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelFog {
    /// The packed `0xAARRGGBB` colour (`+0x3a8`); the fill callback never reads alpha.
    pub color: u32,
    /// Raw near and far (`+0x3ac`/`+0x3b0`); a batch fogs only when `1/(far − near) > 0`, so
    /// `far <= near` draws unfogged.
    pub near: f32,
    pub far: f32,
}

impl ModelFog {
    /// The colour as `[r, g, b]` in `0..=1`, the fill callback's unpack.
    pub fn rgb(&self) -> [f32; 3] {
        [16, 8, 0].map(|shift| ((self.color >> shift) & 0xff) as f32 / 255.0)
    }
}

/// A model pane's embedded light (`+0x324`), its only light: off on a plain `<Model>` until Lua
/// enables it, so a lit batch draws black, and on for a `PlayerModel`. Colours are stored times
/// their intensity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelLight {
    /// `+0x60`: `SetLight`'s first argument; 0 switches the light off and blacks its colours.
    pub enabled: bool,
    /// `+0x08`: point (`1`, both ctors) or directional; picks where `SetLight`'s `(x, y, z)` goes.
    pub omni: bool,
    /// Position (`+0x0c`), or a directional light's from-light direction (`+0x24`), normalised.
    pub vector: [f32; 3],
    /// `+0x30` ambient, intensity already folded in.
    pub ambient: [f32; 3],
    /// `+0x3c` diffuse, intensity already folded in.
    pub diffuse: [f32; 3],
}

/// The `<Model>` ctor's light: white, and switched off.
impl Default for ModelLight {
    fn default() -> Self {
        Self {
            enabled: false,
            omni: true,
            vector: [0.0; 3],
            ambient: [1.0; 3],
            diffuse: [1.0; 3],
        }
    }
}

/// A fresh pane as the `Model` constructor leaves it.
impl Default for ModelState {
    fn default() -> Self {
        Self {
            path: None,
            unit: None,
            unit_guid: None,
            creature: None,
            creature_set: 0,
            creature_stored: false,
            sequence: 0,
            clock_ms: 0,
            armed: None,
            pending_seed: false,
            icon: None,
            implicit_size: false,
            facing: 0.0,
            scale: 1.0,
            camera_pending: Some(0),
            camera: None,
            position: (0.0, 0.0, 0.0),
            light: ModelLight::default(),
            fog_color: 0xffff_ffff,
            fog: false,
            fog_near: 0.0,
            fog_far: 1.0,
            ffx: false,
            glow: None,
            ffx_lights: Default::default(),
            select_lighting: false,
            instance: 0,
        }
    }
}

/// What bone slot 0 plays, as the arm leaves it: the id and the anchor the cursor counts from, with
/// no counter of its own, so a caller can scrub the pane every paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArmedSequence {
    /// The `AnimationData.dbc` id: `SetSequence`'s argument, or the loader's Stand seed.
    pub anim_id: i32,
    /// The clock value the cursor counts from: `SetSequenceTime(id, ms)` at `c` stores `c − ms`.
    pub anchor_ms: i64,
    /// The clock at the arm, so an arm queued behind the load replays with its offset.
    pub armed_at_ms: u64,
    /// `OnAnimFinished` has fired for this arm; it fires once per arm.
    pub finished: bool,
}

/// The playing sequence's cursor, as the renderer samples it ([`ModelState::play_head`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelPlayHead {
    /// The armed sequence's `AnimationData.dbc` id, one the file owns.
    pub anim_id: u16,
    /// Milliseconds in: wrapped when looping, held at the end when clamped.
    pub cursor_ms: u32,
}

/// One sequence of a model file, as the pane clock needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequenceFacts {
    /// The `AnimationData.dbc` id (`M2Sequence+0x00`).
    pub anim_id: u16,
    /// The sequence's length, `end − start` on the file's timeline (`+0x08 − +0x04`).
    pub duration_ms: u32,
    /// Loops; a clamped sequence holds its last frame.
    pub looping: bool,
}

/// What a pane needs from its model file, which the reference reads off the resident `MD20`; the
/// host hands it over (`UiScript::set_model_facts`), keyed by [`model_key`].
#[derive(Clone, Debug, PartialEq)]
pub struct ModelFileFacts {
    /// The file's sequences in file order; the first is the seed when id 0 is missing.
    pub sequences: Vec<SequenceFacts>,
    /// The header bounding box `(min, max)` in model space.
    pub bbox: ([f32; 3], [f32; 3]),
    /// The camera table's size (`MD20+0x124`), `SetCamera`'s bound; 0 for most models.
    pub cameras: u32,
}

impl ModelFileFacts {
    /// Whether the file owns `anim_id`: the reference's `animationLookup` test.
    pub fn owns(&self, anim_id: u16) -> bool {
        self.sequences.iter().any(|s| s.anim_id == anim_id)
    }

    /// The sequence `SetSequence(anim_id)` plays: the id's first slot, variation 0.
    pub fn sequence(&self, anim_id: u16) -> Option<&SequenceFacts> {
        self.sequences.iter().find(|s| s.anim_id == anim_id)
    }

    /// The box's `(x, y)` extent, a size-less pane's implicit rect.
    pub fn extent(&self) -> (f32, f32) {
        let (min, max) = self.bbox;
        ((max[0] - min[0]).max(0.0), (max[1] - min[1]).max(0.0))
    }

    /// The camera raw index `idx` installs; `None`, the NULL camera, out of range or negative.
    pub fn camera_at(&self, idx: i32) -> Option<u32> {
        u32::try_from(idx).ok().filter(|&i| i < self.cameras)
    }

    /// The loader's idle seed: Stand (id 0) if owned, else the first sequence's id.
    pub fn stand_id(&self) -> Option<u16> {
        if self.owns(0) {
            Some(0)
        } else {
            self.sequences.first().map(|s| s.anim_id)
        }
    }
}

/// A model path's key: case-folded, forward slashes, no extension, so `.mdx` and `.m2` match.
pub fn model_key(path: &str) -> String {
    let p = path.to_ascii_lowercase().replace('\\', "/");
    let stem = p
        .strip_suffix(".mdx")
        .or_else(|| p.strip_suffix(".mdl"))
        .or_else(|| p.strip_suffix(".m2"))
        .unwrap_or(&p);
    stem.to_string()
}

impl ModelState {
    /// `SetModel`: a fresh instance, dropping unit, icon override and arm, seeded now if the file
    /// is resident, else when it lands; the scene clock runs on.
    pub fn set_file(&mut self, path: String, facts: Option<&ModelFileFacts>) {
        self.path = Some(path);
        self.unit = None;
        self.creature = None;
        self.icon = None;
        self.armed = None;
        self.pending_seed = true;
        self.select_lighting = false;
        if let Some(facts) = facts {
            self.seed_from_facts(facts);
        }
    }

    /// `ClearModel`: releases the instance.
    pub fn clear_file(&mut self) {
        self.path = None;
        self.unit = None;
        self.creature = None;
        self.icon = None;
        self.armed = None;
        self.pending_seed = false;
        self.select_lighting = false;
    }

    /// `SetSequence`/`SetSequenceTime`: interrupts what plays, with no `OnAnimFinished`, then arms
    /// `id` at `ms` unless the known file lacks it.
    pub fn arm(&mut self, id: i32, ms: i64, facts: Option<&ModelFileFacts>) {
        self.sequence = id;
        let owned = u16::try_from(id)
            .ok()
            .is_some_and(|id| facts.is_none_or(|f| f.owns(id)));
        self.armed = owned.then(|| ArmedSequence {
            anim_id: id,
            anchor_ms: self.clock_ms as i64 - ms,
            armed_at_ms: self.clock_ms,
            finished: false,
        });
    }

    /// The loader's completion: arms Stand, then replays an arm queued during the load at its
    /// offset, which decides the result. A later call only re-checks ownership.
    pub fn seed_from_facts(&mut self, facts: &ModelFileFacts) {
        let queued = self.armed.filter(|_| self.pending_seed);
        if self.pending_seed {
            self.pending_seed = false;
            self.armed = facts.stand_id().map(|id| ArmedSequence {
                anim_id: i32::from(id),
                anchor_ms: self.clock_ms as i64,
                armed_at_ms: self.clock_ms,
                finished: false,
            });
        }
        if let Some(q) = queued {
            let offset = q.armed_at_ms as i64 - q.anchor_ms;
            self.arm(q.anim_id, offset, Some(facts));
        } else if let Some(armed) = self.armed {
            if !u16::try_from(armed.anim_id).is_ok_and(|id| facts.owns(id)) {
                self.armed = None;
            }
        }
        // The model-ready hook's other half: the pending camera, 0 from the ctor.
        if let Some(idx) = self.camera_pending {
            self.install_camera(idx, Some(facts));
        }
    }

    /// The pane's fog when armed (`+0x3a4` bit 0), the fill callback's own gate.
    pub fn armed_fog(&self) -> Option<ModelFog> {
        self.fog.then_some(ModelFog {
            color: self.fog_color,
            near: self.fog_near,
            far: self.fog_far,
        })
    }

    /// `SetCamera` by raw index: deferred until the facts are known, then installed or answered
    /// with the NULL camera, either clearing the pending index.
    pub fn install_camera(&mut self, idx: i32, facts: Option<&ModelFileFacts>) {
        match facts {
            Some(f) => {
                self.camera = f.camera_at(idx);
                self.camera_pending = None;
            }
            None => self.camera_pending = Some(idx),
        }
    }

    /// Where the armed sequence stands on the scene clock under `facts`.
    pub fn play_head(&self, facts: &ModelFileFacts) -> Option<ModelPlayHead> {
        let armed = self.armed?;
        let anim_id = u16::try_from(armed.anim_id).ok()?;
        let seq = facts.sequence(anim_id)?;
        let raw = (self.clock_ms as i64 - armed.anchor_ms).max(0) as u64;
        let dur = u64::from(seq.duration_ms);
        let cursor = if dur == 0 {
            0
        } else if seq.looping {
            raw % dur
        } else {
            raw.min(dur)
        };
        Some(ModelPlayHead {
            anim_id,
            cursor_ms: cursor as u32,
        })
    }

    /// The armed sequence ran its length and `OnAnimFinished` is owed, once per arm and for a loop
    /// too: the reference enqueues it before testing the loop flag.
    pub fn completion_due(&self, facts: &ModelFileFacts) -> bool {
        let Some(armed) = self.armed else {
            return false;
        };
        if armed.finished {
            return false;
        }
        let Some(seq) = u16::try_from(armed.anim_id)
            .ok()
            .and_then(|id| facts.sequence(id))
        else {
            return false;
        };
        (self.clock_ms as i64 - armed.anchor_ms) >= i64::from(seq.duration_ms)
    }
}

/// The Minimap widget's state. Its zoom indices are not the widget's: the client keeps one outdoor
/// and one indoor index as statics (`0xaf4e4c`, `0xaf4e50`), which `GetZoom`/`SetZoom` reach through
/// the live view, the indoor flag the minimap's draw writes (`0x7f5ba0`) picking one (`0x7f3b40`).
#[derive(Clone, Debug, PartialEq)]
pub struct MinimapState {
    /// The facing its layer update last turned it to (`0x57bcc0` writes `+0x2a4`), `-10000` from
    /// the ctor (`0x57dcc0`); the shared copy the ping reads (`0xbeba70`) starts at 0.
    pub facing: f32,
    /// The player-arrow `Model` (`[Minimap+0x338]`), reached by the minimap's player-facing setter.
    pub player_arrow: Option<FrameHandle>,
    /// The player texture's `[width, height]` in frame units (`0x57e280`/`0x57e1c0`), unsized
    /// from the ctor (`0x57dca0`).
    pub player_texture_size: [f32; 2],
    /// `SetPlayerTexture`'s file for the player arrow (`0x57e100`); `None` keeps the stock arrow,
    /// and `Some("")` is the cleared texture, which draws no arrow (`0x485ac0`).
    pub player_texture: Option<String>,
}

/// Both zoom CVars register with `"3"` and the reset copies the CVar in; a higher index zooms in, 3
/// being a 60 yd indoor radius and a 133.3 yd outdoor half-extent.
pub const MINIMAP_DEFAULT_ZOOM: u8 = 3;

impl Default for MinimapState {
    fn default() -> Self {
        Self {
            facing: -10000.0,
            // Set by `WidgetArena::create` on insert, as the ctor builds its children.
            player_arrow: None,
            player_texture_size: [0.0; 2],
            player_texture: None,
        }
    }
}

/// The outdoor zoom table, chunks across per index; the radius is half of it in 33.33 yd chunks.
pub const MINIMAP_OUTDOOR_ZOOM_CHUNKS: [f32; 6] = [14.0, 12.0, 10.0, 8.0, 6.0, 4.0];

/// The indoor view radius in yards per index.
pub const MINIMAP_INDOOR_ZOOM_RADIUS: [f32; 6] = [150.0, 120.0, 90.0, 60.0, 40.0, 25.0];

/// The minimap's view radius in yards (`0x7f3b90`): the indoor index's radius indoors, else half
/// the outdoor index's chunk span.
pub fn minimap_view_radius(zoom: u8, inside_zoom: u8, inside: bool) -> f32 {
    let clamp = |z: u8| usize::from(z.min(MINIMAP_ZOOM_LEVELS - 1));
    if inside {
        MINIMAP_INDOOR_ZOOM_RADIUS[clamp(inside_zoom)]
    } else {
        MINIMAP_OUTDOOR_ZOOM_CHUNKS[clamp(zoom)] * 0.5 * (533.333_3 / 16.0)
    }
}

/// The zoom-level count (`GetZoomLevels`).
pub const MINIMAP_ZOOM_LEVELS: u8 = 6;

/// The engine's circular minimap mask, which `Minimap:SetMaskTexture` replaces.
pub const MINIMAP_DEFAULT_MASK: &str = "Textures\\MinimapMask";

/// The `Model` children the `CMinimap` ctor makes before its XML ones, even for an unloadable file:
/// five rim and party arrows, three POI arrows, the player arrow; addons (Questie, pfQuest) read
/// `({Minimap:GetChildren()})[9]` as the player arrow.
pub const MINIMAP_ENGINE_CHILDREN: usize = 9;

/// The default `minimapArrowModel`, applied to engine children 1 to 8.
pub const MINIMAP_DEFAULT_ARROW_MODEL: &str = "Interface\\Minimap\\Rotating-MinimapArrow.mdx";

/// The default `minimapPlayerModel`, applied to engine child 9 alone.
pub const MINIMAP_DEFAULT_PLAYER_MODEL: &str = "Interface\\Minimap\\MinimapArrow.mdx";

/// A `ScrollFrame`'s members (`+0x318`/`+0x324`/`+0x328`); the getters measure the ranges live, and
/// `range` is the pump's cache.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScrollFrameState {
    /// `SetScrollChild`'s frame, which pans within this frame's rect.
    pub child: Option<FrameHandle>,
    /// `SetHorizontalScroll`'s offset in px, unclamped; anchors the child at
    /// `(+horizontal, +vertical)`, so scrolling right takes a negative offset, down a positive.
    pub horizontal: f32,
    /// `SetVerticalScroll`'s offset in px, unclamped: a positive one lifts the child to show what
    /// is below; the FrameXML scroll bar's range keeps it in bounds.
    pub vertical: f32,
    /// The `(horizontal, vertical)` ranges last measured, 12340's `[+0x2a4]`/`[+0x2a8]`, zero
    /// from the ctor (`0x96b2d0`): `OnScrollRangeChanged` fires when a measure moves either.
    pub range: (f32, f32),
    /// 12340's `[+0x29c]`: `SetScrollChild` (`0x96b3a0`) and `UpdateScrollChildRect` (`0x9727b0`)
    /// set it, and the frame's next update (`0x96b5a0`) measures.
    pub range_dirty: bool,
    /// The (layout epoch, visibility epoch) of the last measure. A move stands in for the
    /// reference's notify from inside the scrolled subtree (`0x48fea0`), which ours has no hook
    /// for: any layout write or show anywhere re-measures a shown ScrollFrame.
    pub range_stamp: Option<(u64, u64)>,
}

/// The constructor's pushed offset (`0x970520`): 0.001 and -0.001 of the screen's width.
const DEFAULT_PUSHED_TEXT_OFFSET: [f32; 2] = [1.024, -1.024];

/// A button's state, `[button+0x328]`: 0 DISABLED, 1 NORMAL, 2 PUSHED, also the index into its
/// texture array `+0x4b8`. Past the constructor, the state setter is its only writer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVisualState {
    /// `Disable()`: the button fires no clicks and draws from the Disabled slot.
    Disabled,
    /// The resting state a button is born in.
    #[default]
    Normal,
    /// A mouse press captured over the button, or `SetButtonState("PUSHED")`.
    Pushed,
}

/// A button's state. The drawn state texture is latched, not derived: the shown pointer
/// (`+0x4c4`) moves only on a transition into a state that has a texture ([`Self::set_state`]).
#[derive(Clone, Debug, PartialEq)]
pub struct ButtonState {
    /// The lock (`+0x32c`) of `SetButtonState(state, locked)`: while set, the hide, press, release
    /// and drag edges skip the button, and an `Enable`/`Disable` that runs clears it.
    pub locked: bool,
    /// A CheckButton's checked flag (`+0x4dc`, XML `checked`).
    pub checked: bool,
    /// Set while the button's click or double click runs its scripts (bit 0x10 of `+0x2a8`).
    pub clicking: bool,
    /// `<NormalTexture>`/`SetNormalTexture` (`+0x4bc`).
    pub normal: Option<RegionHandle>,
    /// `<PushedTexture>` (`+0x4c0`); a button with none keeps what it showed ([`Self::set_state`]).
    pub pushed: Option<RegionHandle>,
    /// `<DisabledTexture>` (`+0x4b8`).
    pub disabled: Option<RegionHandle>,
    /// `<HighlightTexture>` (`+0x4c8`), drawn over the state texture while hovered.
    pub highlight: Option<RegionHandle>,
    /// `<CheckedTexture>` (`+0x4e0`), drawn while checked; shows [`Self::disabled_checked`] instead
    /// when disabled and it exists.
    pub checked_tex: Option<RegionHandle>,
    /// `<DisabledCheckedTexture>` (`+0x4e4`), which replaces the checked texture when disabled.
    pub disabled_checked: Option<RegionHandle>,
    /// The `<ButtonText>` fontstring (`+0x338`, `SetText`), always drawn.
    pub text: Option<RegionHandle>,
    /// The click mask (`+0x2a0`), the transitions that reach `OnClick`; default [`CLICK_LEFT_UP`].
    pub click_mask: u64,
    /// The normal state's label font object (`<NormalFont style=>`, `+0x2b0`), by name; `None`
    /// keeps the label's own paint.
    pub normal_font: Option<String>,
    /// [`ButtonState::normal_font`] when highlighted (`+0x2b4`); `None` keeps the normal one.
    pub highlight_font: Option<String>,
    /// [`ButtonState::normal_font`] for the disabled state (`+0x2b8`).
    pub disabled_font: Option<String>,
    /// The label's offset while pushed (`+0x2bc`), in UI units; `<PushedTextOffset>`,
    /// `SetPushedTextOffset`.
    pub pushed_text_offset: [f32; 2],
    /// `SetMotionScriptsWhileDisabled` (`motionScriptsWhileDisabled=`): a disabled button still runs
    /// its `OnEnter` and `OnLeave` (`0x96fca0`).
    pub motion_scripts_while_disabled: bool,
    /// `LockHighlight()` (`+0x114`): the hover leaves the HIGHLIGHT layer as it is.
    pub locked_highlight: bool,
    /// The shown state texture (`+0x4c4`), written only by `set_state` and `set_state_slot`.
    shown: Option<RegionHandle>,
    /// The state (`+0x328`), a latch moved only by edges: the enter and leave notifies never write
    /// it, so leaving a held button does not un-press it.
    state: ButtonVisualState,
}

impl Default for ButtonState {
    fn default() -> Self {
        ButtonState {
            locked: false,
            checked: false,
            clicking: false,
            normal: None,
            pushed: None,
            disabled: None,
            highlight: None,
            checked_tex: None,
            disabled_checked: None,
            text: None,
            click_mask: CLICK_LEFT_UP,
            normal_font: None,
            highlight_font: None,
            disabled_font: None,
            pushed_text_offset: DEFAULT_PUSHED_TEXT_OFFSET,
            motion_scripts_while_disabled: false,
            locked_highlight: false,
            shown: None,
            state: ButtonVisualState::Normal,
        }
    }
}

/// `LeftButtonUp`'s bit, a Button's default click mask (`0x97054d`).
pub const CLICK_LEFT_UP: u64 = 1 << 31;

/// A mouse button's Down bit: Left 0, Middle 1, Right 2, `Button4`-`Button31` 3-30; its Up bit is
/// 31 higher (`0x96fbc2` shifts the button left by 31).
pub fn mouse_button_bit(button: &str) -> Option<u32> {
    let lower = button.to_ascii_lowercase();
    match lower.as_str() {
        "leftbutton" => Some(0),
        "middlebutton" => Some(1),
        "rightbutton" => Some(2),
        _ => lower
            .strip_prefix("button")
            .filter(|n| !n.starts_with('0'))
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| (4..=31).contains(n))
            .map(|n| n - 1),
    }
}

/// The click-name parse (`0x96e9c0`): one `RegisterForClicks` name's bits, in any case; `AnyDown`
/// is every Down bit, `AnyUp` every bit above them, anything else 0.
pub fn click_mask_of(name: &str) -> u64 {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "anydown" => return 0x7fff_ffff,
        "anyup" => return 0xffff_ffff_8000_0000,
        _ => {}
    }
    let (base, up) = match (lower.strip_suffix("down"), lower.strip_suffix("up")) {
        (Some(b), _) => (b, false),
        (_, Some(b)) => (b, true),
        _ => return 0,
    };
    mouse_button_bit(base).map_or(0, |bit| 1 << (bit + if up { 31 } else { 0 }))
}

impl ButtonState {
    /// Whether the click mask has `button`'s Up (`up`) or Down bit (`0x96fae7`/`0x96fbc9`).
    pub fn wants_click(&self, button: &str, up: bool) -> bool {
        mouse_button_bit(button)
            .is_some_and(|bit| self.click_mask & (1 << (bit + if up { 31 } else { 0 })) != 0)
    }

    /// The slot a state draws from, the client's `[this + state*4 + 0x4b8]`.
    fn state_slot(&self, state: ButtonVisualState) -> Option<RegionHandle> {
        match state {
            ButtonVisualState::Disabled => self.disabled,
            ButtonVisualState::Normal => self.normal,
            ButtonVisualState::Pushed => self.pushed,
        }
    }

    /// The state setter: entering a state with no texture keeps the shown one. A button is NORMAL
    /// before its XML load adds its art, so a press or `Disable()` without its own texture keeps
    /// the normal art.
    fn set_state(&mut self, new: ButtonVisualState) {
        if new == self.state {
            return;
        }
        self.state = new;
        if let Some(slot) = self.state_slot(new) {
            self.shown = Some(slot);
        }
    }

    /// `SetButtonState(state, locked)`, the one writer: the lock is stored before the equal-state
    /// early-out, so it is set or cleared even when the state holds.
    pub fn set_button_state(&mut self, new: ButtonVisualState, locked: bool) {
        self.locked = locked;
        self.set_state(new);
    }

    /// The press state a release's click requires.
    pub fn is_pushed(&self) -> bool {
        self.state == ButtonVisualState::Pushed
    }

    /// `IsEnabled`: the state alone; the class has no enabled flag.
    pub fn enabled(&self) -> bool {
        self.state != ButtonVisualState::Disabled
    }

    /// `GetButtonState`: the latched state, never re-derived from the cursor.
    pub fn button_state(&self) -> ButtonVisualState {
        self.state
    }

    // ── The engine's edges ── Six of the state setter's seven call sites, all passing `locked =
    // 0`; the seventh is Lua's.

    /// The enable setter: a no-op if nothing changes, so enabling a pushed button neither un-pushes
    /// nor unlocks it; returns whether it ran.
    pub fn set_enabled(&mut self, on: bool) -> bool {
        if on == self.enabled() {
            return false;
        }
        self.set_button_state(
            if on {
                ButtonVisualState::Normal
            } else {
                ButtonVisualState::Disabled
            },
            false,
        );
        true
    }

    /// The hide edge: an unlocked, enabled button goes NORMAL; `<OnHide>` still fires.
    pub fn on_hide(&mut self) {
        if self.state != ButtonVisualState::Disabled && !self.locked {
            self.set_button_state(ButtonVisualState::Normal, false);
        }
    }

    /// The press edge, past the registration and hit gates, so a registered click pushes the button
    /// even when the click itself does nothing.
    pub fn on_mouse_down(&mut self) {
        if !self.locked && self.state != ButtonVisualState::Disabled {
            self.set_button_state(ButtonVisualState::Pushed, false);
        }
    }

    /// The release edge: a pushed, unlocked button goes NORMAL wherever the cursor is, even one Lua
    /// pushed. The caller skips it when the release ends a drag.
    pub fn on_mouse_up(&mut self) {
        if !self.locked && self.state == ButtonVisualState::Pushed {
            self.set_button_state(ButtonVisualState::Normal, false);
        }
    }

    /// The drag-start edge, before `<OnDragStart>`: it fires at the drag threshold (0.01 frame
    /// units) on a `RegisterForDrag` frame, not at the rect edge.
    pub fn on_drag_start(&mut self) {
        if !self.locked && self.state != ButtonVisualState::Disabled {
            self.set_button_state(ButtonVisualState::Normal, false);
        }
    }

    /// `SetNormalTexture` and kin: stores the slot, shown only if it is the current state's. The
    /// reference destroys a displaced texture; here the region is made once and repainted, so a
    /// held `GetNormalTexture()` stays live.
    pub fn set_state_slot(&mut self, state: ButtonVisualState, rh: Option<RegionHandle>) {
        match state {
            ButtonVisualState::Disabled => self.disabled = rh,
            ButtonVisualState::Normal => self.normal = rh,
            ButtonVisualState::Pushed => self.pushed = rh,
        }
        if state == self.state {
            self.shown = rh;
        }
    }

    /// Whether a region of this button draws: a state texture only when shown, the highlight
    /// with the HIGHLIGHT layer (`lit`), the checked pair by their rule, anything else always.
    pub fn region_visible(&self, rh: RegionHandle, lit: bool) -> bool {
        let some = Some(rh);
        if some == self.normal || some == self.pushed || some == self.disabled {
            return some == self.shown;
        }
        if some == self.highlight {
            // The setter moves the texture into that layer (`0x96f3eb`); ours may lie in another.
            return lit;
        }
        if some == self.checked_tex {
            return self.checked && (self.enabled() || self.disabled_checked.is_none());
        }
        if some == self.disabled_checked {
            return self.checked && !self.enabled();
        }
        true
    }
}

/// A StatusBar's value and fill texture, zero-initialized like the client's members.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatusBarState {
    /// `SetMinMaxValues` low bound (XML `minValue`); the loader swaps a reversed pair.
    pub min: f32,
    /// `SetMinMaxValues` high bound (XML `maxValue`).
    pub max: f32,
    /// `+0x29c & 2`: a range was set, so a repeat of it fires no `OnMinMaxChanged` (`0x96181f`).
    pub range_set: bool,
    /// `+0x29c & 4`: a value was set, so an equal one is skipped (`0x9618d8`) and a new range
    /// re-applies it (`0x96185e`).
    pub value_set: bool,
    /// The current value (`SetValue`/XML `defaultValue`), clamped into `[min, max]`.
    pub value: f32,
    /// VERTICAL fills bottom-up; HORIZONTAL, the default, left to right.
    pub vertical: bool,
    /// The fill texture (`<BarTexture>`), cropped to [`Self::fraction`] along the orientation axis.
    pub bar: Option<RegionHandle>,
    /// `SetRotatesTexture`, `+0x29c` bit `0x8`, off from the constructor.
    pub rotates_texture: bool,
}

impl StatusBarState {
    /// The fill fraction `(value − min) / (max − min)` in `[0, 1]`; `0.0` when `max <= min`.
    pub fn fraction(&self) -> f32 {
        if self.max > self.min {
            ((self.value - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// A `Slider`'s state. The default orientation is VERTICAL, unlike a StatusBar's: the stock
/// `UIPanelScrollBarTemplate` declares none and is vertical.
#[derive(Clone, Debug, PartialEq)]
pub struct SliderState {
    /// `SetMinMaxValues` low bound (XML `minValue`); a reversed pair is not swapped.
    pub min: f32,
    /// `SetMinMaxValues` high bound (XML `maxValue`).
    pub max: f32,
    /// The stored value (`+0x320`), zero-initialised and readable before any `SetValue`.
    pub value: f32,
    /// `+0x314` bit 1, set by `SetMinMaxValues`; until then `SetValue` is a no-op.
    pub range_valid: bool,
    /// `+0x314` bit 2, set by the first `SetValue`, which always fires `OnValueChanged`;
    /// `SetMinMaxValues` re-clamps the value only once this is set.
    pub has_value: bool,
    /// `SetValueStep` (`+0x324`): every stored value is quantised onto `min + n·step`
    /// ([`slider_set_value`]); 0, the ctor value, skips the quantiser.
    pub step: f32,
    /// VERTICAL, the default, puts `min` at the top of the track.
    pub vertical: bool,
    /// The thumb texture (`<ThumbTexture>`), placed at [`Self::fraction`] along the track.
    pub thumb: Option<RegionHandle>,
    /// Frame flag `0x400`, set by `Disable` (`0x972150`): a press starts no drag (`0x96c406`).
    pub disabled: bool,
}

impl Default for SliderState {
    fn default() -> SliderState {
        SliderState {
            min: 0.0,
            max: 0.0,
            value: 0.0,
            range_valid: false,
            has_value: false,
            step: 0.0,
            vertical: true,
            thumb: None,
            disabled: false,
        }
    }
}

/// Where a press grabs the thumb: the offset from its leading edge that stays under the cursor,
/// with distances from the track's leading edge so every UI surface shares it. Off the thumb it is
/// half the own-unit length `0x96c320` centers on, warping the value under the cursor. Deviation:
/// on the thumb it is the grabbed point, where the reference's slider always centers it, because
/// that feels less surprising and a stock-sized thumb hides the difference. `drawn_extent` is the
/// thumb in root units.
pub fn slider_grab(cursor: f32, thumb_lead: f32, drawn_extent: f32, own_extent: f32) -> f32 {
    if cursor >= thumb_lead && cursor <= thumb_lead + drawn_extent {
        cursor - thumb_lead
    } else {
        own_extent * 0.5
    }
}

/// The fraction of travel that puts the thumb's leading edge at `cursor − grab`, clamped to
/// `[0, 1]` as `SetValue` clamps; `None` when the thumb fills the track.
pub fn slider_fraction(
    cursor: f32,
    grab: f32,
    track_extent: f32,
    thumb_extent: f32,
) -> Option<f32> {
    let travel = track_extent - thumb_extent;
    (travel > 0.0).then(|| ((cursor - grab) / travel).clamp(0.0, 1.0))
}

/// `Slider:SetValue`'s arithmetic, op for op. The client holds the range as `min` and `span`
/// (stores `end − start`). Clamp into `[min, span + min]`, a degenerate range pinning to `span +
/// min`; then, unless `step` is 0, round half away from zero onto the `min + n·step` lattice
/// (`0x96bc10`). A result less than a step from an end lands on that end exactly, the low end last
/// (`0x96c0fe`-`0x96c131`), so a scroll bar's bottom equals its max. The f64 intermediates are the
/// x87 registers, each `as f32` a spill.
pub fn slider_set_value(v: f32, min: f32, span: f32, step: f32) -> f32 {
    let minv = f64::from(min);
    let vv = f64::from(v);

    // Clamp low: `fcomp(min, v)` takes `min` only on `min > v` ordered, so a NaN `v` passes.
    let clamp_low = |v: f64| {
        if matches!(minv.partial_cmp(&v), Some(core::cmp::Ordering::Greater)) {
            minv
        } else {
            v
        }
    };
    let lo = clamp_low(vv);

    // `bound = span + min`, spilled to f32 at `[ebp-4]`.
    let bound = f64::from(span) + minv;
    let mut hi = if matches!(bound.partial_cmp(&lo), Some(core::cmp::Ordering::Less)) {
        f64::from(bound as f32) // `fld [ebp-4]`: the f32 reload, not the live value
    } else {
        clamp_low(vv)
    };

    let stepv = f64::from(step);
    // The step test is `fcomp(step, 0.0)`: exactly zero (either sign) skips the quantiser.
    if stepv != 0.0 {
        let diff = hi - minv;
        let halfstep = stepv * 0.5;
        let scaled = if diff > 0.0 {
            (halfstep + diff) / stepv
        } else {
            (diff - halfstep) / stepv
        };
        // `0x88b9c5` truncates toward zero and gives `i32::MIN` past its range, which lands on `min`:
        // a step of `FLT_EPSILON` reaches that 256 over it.
        let n = scaled.trunc();
        let n = if n.abs() < 2_147_483_648.0 {
            n
        } else {
            f64::from(i32::MIN)
        };
        hi = (n * stepv) + minv;
    }
    let bound = f64::from(bound as f32);
    if bound < hi + stepv {
        hi = bound;
    }
    if hi - stepv < minv {
        hi = minv;
    }
    hi as f32
}

/// How far a Slider's value, step or range must move to be stored: two `FLT_EPSILON`
/// (`[0x9ea27c]`).
const SLIDER_EPSILON: f64 = 2.0 * f32::EPSILON as f64;

impl SliderState {
    /// The value fraction in `[0, 1]`; `0.0` when `max <= min`, the thumb at the track's start.
    pub fn fraction(&self) -> f32 {
        if self.max > self.min {
            ((self.value - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// `SetValue`: stores the settled value, returning it when `OnValueChanged` fires: never
    /// without a range, always the first time, else only on a move of [`SLIDER_EPSILON`]
    /// (`0x96c13c`), which is what ends the scrollbar's `SetVerticalScroll` loop. The span is
    /// derived as the reference computes it. The move is between stored `f32`s, where 12340 takes
    /// the unrounded value and fires on a repeat (docs/DEVIATIONS.md, "Slider: a value set again").
    pub fn store_value(&mut self, v: f32) -> Option<f32> {
        if !self.range_valid {
            return None;
        }
        let span = (f64::from(self.max) - f64::from(self.min)) as f32;
        let settled = slider_set_value(v, self.min, span, self.step);
        let moved = (f64::from(settled) - f64::from(self.value)).abs();
        let held = self.has_value && moved < SLIDER_EPSILON;
        (!held).then(|| {
            self.has_value = true;
            self.value = settled;
            settled
        })
    }

    /// `SetValueStep` (`0x96c1b0`): stores a step of at least `FLT_EPSILON` if it moves by
    /// [`SLIDER_EPSILON`], then settles a held value on it, which can fire `OnValueChanged`.
    pub fn set_value_step(&mut self, step: f32) -> Option<f32> {
        let step = if step < f32::EPSILON {
            f32::EPSILON
        } else {
            step
        };
        if (f64::from(step) - f64::from(self.step)).abs() < SLIDER_EPSILON {
            return None;
        }
        self.step = step;
        if !self.has_value {
            return None;
        }
        self.store_value(self.value)
    }

    /// The setter's unchanged test (`0x96c484`): the stored minimum and span within
    /// [`SLIDER_EPSILON`].
    pub fn same_range(&self, min: f32, max: f32) -> bool {
        let near = |a: f32, b: f32| f64::from((a - b).abs()) < SLIDER_EPSILON;
        near(self.max - self.min, max - min) && near(self.min, min)
    }

    /// `SetMinMaxValues`: sets the range; re-settles the value only once one exists.
    pub fn set_min_max(&mut self, min: f32, max: f32) -> Option<f32> {
        (self.min, self.max) = (min, max);
        self.range_valid = true;
        if self.has_value {
            self.store_value(self.value)
        } else {
            None
        }
    }
}

/// A `ColorSelect`'s colour: HSV `f32`s, hue in degrees, `-1` for a grey. RGB enters rounded half
/// up (quantizer A) and leaves floored (B), so a `GetColorRGB`/`SetColorRGB` round trip drops a
/// channel by 1 for about 9.75 % of colours, and repeating it ratchets; that drift is the
/// reference's. `SetColorRGB` discards a fifth argument.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorSelectState {
    /// `[hue°, saturation, value]` (`+0x328`/`+0x32c`/`+0x330`); an RGB grey has hue `-1.0`.
    pub hsv: [f32; 3],
    /// The hue disc (`<ColorWheelTexture>`, `+0x318`), its rect the wheel's hit box.
    pub wheel: Option<RegionHandle>,
    /// The disc's marker (`<ColorWheelThumbTexture>`), placed from `hsv` at extract; an XML anchor
    /// on it is discarded (the reference re-points it on every colour change).
    pub wheel_thumb: Option<RegionHandle>,
    /// The brightness strip (`<ColorValueTexture>`, `+0x320`), the second hit box.
    pub value_strip: Option<RegionHandle>,
    /// The strip's marker (`<ColorValueThumbTexture>`), placed from `hsv[2]`.
    pub value_thumb: Option<RegionHandle>,
}

impl Default for ColorSelectState {
    /// The ctor's white: H=0, S=0, V=1.
    fn default() -> ColorSelectState {
        ColorSelectState {
            hsv: [0.0, 0.0, 1.0],
            wheel: None,
            wheel_thumb: None,
            value_strip: None,
            value_thumb: None,
        }
    }
}

impl ColorSelectState {
    /// Quantizer A, `SetColorRGB`'s inbound leg: clamp to `[0, 1]`, `·255 + 0.5`, truncate
    /// (`__ftol`), so round half up, in `f64` as the x87 registers run it.
    pub fn quantize_a(v: f64) -> u8 {
        let clamped = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
        // In-range the product is `[0.5, 255.5]`, so the truncation is always a valid byte.
        (clamped * 255.0 + 0.5) as u8
    }

    /// Quantizer B, every outbound path: `v·255 + 512` as `f32` has a `2^-14` ulp, so `>> 14` reads
    /// the floor of `v·255`. Unclamped: out of range wraps mod 256.
    pub fn quantize_b(v: f32) -> u8 {
        let c = (f64::from(v) * 255.0 + 512.0) as f32;
        ((c.to_bits() >> 14) & 0xff) as u8
    }

    /// The fill callback's unpack: the byte times the `f32` `0x3b808081`, 1/255 rounded up.
    fn unpack_byte(b: u8) -> f32 {
        let k = f32::from_bits(0x3b80_8081);
        (f64::from(i32::from(b)) * f64::from(k)) as f32
    }

    /// The Lua-facing normalize: the byte times the `f64` `1/255`, never a divide.
    pub fn normalize(byte: u8) -> f64 {
        f64::from(byte) * (1.0_f64 / 255.0)
    }

    /// The index of the largest `|component|`, a tie going to the later index.
    fn dominant_axis(v: &[f32; 3]) -> usize {
        let (a0, a1, a2) = (v[0].abs(), v[1].abs(), v[2].abs());
        if a0 > a1 {
            if a0 > a2 {
                0
            } else {
                2
            }
        } else if a1 > a2 {
            1
        } else {
            2
        }
    }

    /// The index of the smallest `|component|`.
    fn minor_axis(v: &[f32; 3]) -> usize {
        let (a0, a1, a2) = (v[0].abs(), v[1].abs(), v[2].abs());
        if a0 >= a1 {
            if a2 < a1 {
                2
            } else {
                1
            }
        } else if a0 >= a2 {
            2
        } else {
            0
        }
    }

    /// RGB to HSV: each store rounds to `f32`; the chroma divide runs in `f64`.
    fn rgb_to_hsv(rgb: &[f32; 3]) -> [f32; 3] {
        let f = f64::from;
        let dom = Self::dominant_axis(rgb);
        let minor = Self::minor_axis(rgb);
        let value = rgb[dom];
        let sat = if value == 0.0 {
            0.0
        } else {
            ((f(value) - f(rgb[minor])) / f(value)) as f32
        };
        let hue = if sat == 0.0 {
            -1.0
        } else {
            let chroma = f(value) - f(rgb[minor]);
            let sector = match dom {
                0 => ((f(rgb[1]) - f(rgb[2])) / chroma) as f32,
                1 => ((f(rgb[2]) - f(rgb[0])) / chroma + 2.0) as f32,
                _ => ((f(rgb[0]) - f(rgb[1])) / chroma + 4.0) as f32,
            };
            let hue_deg = (f(sector) * 60.0) as f32;
            if hue_deg < 0.0 {
                (f(hue_deg) + 360.0) as f32
            } else {
                hue_deg
            }
        };
        [hue, sat, value]
    }

    /// HSV to RGB: a grey never reads hue; the sector is floored by quantizer B's trick, and the
    /// `f32` 1/60 (`0x3c888889`) is where the round trip's drift comes from.
    pub fn hsv_to_rgb(hsv: &[f32; 3]) -> [f32; 3] {
        let f = f64::from;
        let (h, s, v) = (hsv[0], hsv[1], hsv[2]);
        if s == 0.0 {
            return [v, v, v];
        }
        let hue = if h == 360.0 { 0.0 } else { h };
        let inv60 = f32::from_bits(0x3c88_8889);
        let sector_float = f(hue) * f(inv60); // an un-rounded f64 register
        let magic = (sector_float + 512.0) as f32;
        let raw = (magic.to_bits() >> 14) & 0xff;
        let sector = if raw <= 5 { raw } else { 5 };
        let frac = (sector_float - f64::from(sector as i32)) as f32;
        let p = ((1.0 - f(s)) * f(v)) as f32;
        let q = ((1.0 - f(frac) * f(s)) * f(v)) as f32;
        let t = ((1.0 - (1.0 - f(frac)) * f(s)) * f(v)) as f32;
        match sector {
            0 => [v, t, p],
            1 => [q, v, p],
            2 => [p, v, t],
            3 => [p, q, v],
            _ if sector == 4 => [t, p, v],
            _ => [v, p, q],
        }
    }

    /// Stores HSV raw, as the drag handler and `SetColorHSV` do.
    pub fn set_hsv(&mut self, h: f32, s: f32, v: f32) {
        self.hsv = [h, s, v];
    }

    /// `SetColorRGB`'s store: quantizer A, the unpack, RGB to HSV. It always stores, with no change
    /// gate: the reference only tests whether a handler is bound.
    pub fn set_rgb(&mut self, r: f64, g: f64, b: f64) {
        let bytes = [
            Self::quantize_a(r),
            Self::quantize_a(g),
            Self::quantize_a(b),
        ];
        let rgb = [
            Self::unpack_byte(bytes[0]),
            Self::unpack_byte(bytes[1]),
            Self::unpack_byte(bytes[2]),
        ];
        self.hsv = Self::rgb_to_hsv(&rgb);
    }

    /// The read-back `GetColorRGB` and the `OnColorSelect` payload both run, so they match bit for
    /// bit: HSV to RGB, quantizer B, then the `f64` `1/255`.
    pub fn rgb_f64(&self) -> (f64, f64, f64) {
        let rgb = Self::hsv_to_rgb(&self.hsv);
        (
            Self::normalize(Self::quantize_b(rgb[0])),
            Self::normalize(Self::quantize_b(rgb[1])),
            Self::normalize(Self::quantize_b(rgb[2])),
        )
    }
}
