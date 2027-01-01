//! V-key nameplates, the client's nameplate frames: health-bar plates drawn as a 2-D overlay that
//! replaces a unit's overhead name. This file owns the world side (gate, anchor, projection, seat,
//! basis); the widgets live in [`benilla_ui::script::nameplate`].
//!
//! - Step: the world render (`0x4f8ea0`), inside the paint. It walks the visible objects
//!   (`0x4f90af`) and each unit gates its plate there (`0x4f6a77` -> `0x72b350`): the gate
//!   (`0x72b36d`), then the bind and show (`0x72b37d` -> `0x7256c0`) or the release (`0x72b38c` ->
//!   `0x725840`); the seats follow (`0x4f90dd` -> `0x725890`), ahead of the UI's draw.
//! - Toggles: the per-character CVars `nameplateShowEnemies` and `nameplateShowFriends`, both
//!   `"0"` at registration, which the nameplate show test (`0x72b060`) reads per category.
//! - Gate: `0x72b060`, [`plate_shown`] for the unit's own legs, then 41 yd from the
//!   camera's unit outside arenas; no occlusion; a unit not projected into view loses its plate.
//! - Seat: `nameplateAllowOverlap` "1" hangs each plate on its point (`[0xbd09d8]`, read at `0x7258c1`); "0" solves it
//!   off the plates already placed.
//! - Anchor: the overhead head point plus 2/3 yd, projected every frame, the plate's top centre on
//!   it, sized in gx units of the screen diagonal, outside uiScale. Deviation: the basis is damped
//!   past [`PLATE_DIAG_KNEE`], because the reference's unbounded growth draws plates too large and
//!   soft at high resolutions.
//! - Highlight: the mouseover or the target lights the plate. Deviation: the bar fill brightens by
//!   `LIT_BOOST` in place of the reference's ADD `Nameplate-Glow` rim, which reads as hard edge
//!   lines under benilla's linear blending. Hovering a plate makes its unit the mouseover and turns
//!   the name yellow; a click on it selects.
//! - With a target, every other plate dims ([`DIM_ALPHA`]).

use bevy::ecs::entity::EntityHashSet;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_protocol::EntityKind;
use benilla_ui::script::{unit_is_grey, PlateGeometry, PlateLevel, PlateState, PlateVisit};

use crate::target::{ring_reaction, Factions, Hovered, Selection};
use crate::units::entities::{overhead_anchor, BoneAttach, OverheadFallback};
use crate::units::names::NameCache;
use benilla_session::net::{Guid, NetCommands, NetEntity, ObjectStore, Reputations, SelfPlayer};
use benilla_world::view::WorldCamera;

/// The plate border, sharp-resampled so its 128x32 art stays crisp when magnified.
pub(crate) mod border;
/// The target's cast as the plate feed reads it.
mod cast_bar;

pub(crate) use cast_bar::CastSource;

/// The plate CVars as the gate reads them: `nameplateShowEnemies`/`Friends` (`[0xbd09b8]`,
/// `[0xbd09c8]`), which the V keys' stock bodies write (`Bindings.xml:544-573`), the six owned-unit
/// categories (`[0xbd09bc]`-`[0xbd09d4]`) and `nameplateAllowOverlap`, all the Names panel's.
/// `class_colours` is `ShowClassColorInNameplate` (`[0xbd0a20]`), the Combat panel's row.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct VPlateMode {
    pub(crate) enemies: bool,
    pub(crate) friends: bool,
    pub(crate) class_colours: bool,
    /// Pets, guardians and totems, `[enemy, friendly]`.
    pub(crate) pets: [bool; 2],
    pub(crate) guardians: [bool; 2],
    pub(crate) totems: [bool; 2],
    pub(crate) allow_overlap: bool,
}

impl Default for VPlateMode {
    /// The registered defaults.
    fn default() -> Self {
        Self {
            enemies: false,
            friends: false,
            class_colours: false,
            pets: [true; 2],
            guardians: [true; 2],
            totems: [true; 2],
            allow_overlap: true,
        }
    }
}

/// What the plate gate (`0x72b060`) reads off one unit before its range and screen legs.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct PlateSubject {
    pub(crate) is_player: bool,
    /// The player can cooperate with it (`0x729b30`).
    pub(crate) cooperates: bool,
    /// The player can attack it (`0x729740`).
    pub(crate) attackable: bool,
    /// `UNIT_FIELD_BYTES_1` byte 2 bit `0x2`.
    pub(crate) stealthed: bool,
    /// The creature template's type flags carry `0x100000` (`0x72b137`).
    pub(crate) no_plate_type: bool,
    pub(crate) creature_type: u32,
    /// `UNIT_DYNAMIC_FLAGS` `0x20`.
    pub(crate) reads_dead: bool,
    /// A party or raid member, or one's pet (`0x512a30`).
    pub(crate) member_or_pet: bool,
    /// The owner, `CHARMEDBY` else `CREATEDBY`, is a player in view.
    pub(crate) player_owned: bool,
    /// `CREATEDBY` set, `SUMMONEDBY` clear and flags bit `0x200` (`0x72b1fa`).
    pub(crate) created_marker: bool,
    /// The creator read (`0x71b600`) answers.
    pub(crate) guardian: bool,
}

/// The plate gate's unit legs, in its order, for a living, selectable unit that is not the
/// camera's own.
pub(crate) fn plate_shown(mode: &VPlateMode, s: &PlateSubject) -> bool {
    // A player is friendly when it can cooperate, anything else when it cannot be attacked
    // (`0x72b105`).
    let friendly = if s.is_player {
        s.cooperates
    } else {
        !s.attackable
    };
    if !friendly && s.stealthed || s.no_plate_type {
        return false;
    }
    if !(if friendly { mode.friends } else { mode.enemies }) {
        return false;
    }
    // Critters (8) and non-combat pets (12).
    if matches!(s.creature_type, 8 | 12) {
        return false;
    }
    if s.reads_dead && !s.member_or_pet {
        return false;
    }
    let side = usize::from(friendly);
    if s.player_owned {
        if s.created_marker {
            return false;
        }
        let shown = if s.creature_type == 11 {
            mode.totems[side]
        } else if s.guardian {
            mode.guardians[side]
        } else {
            mode.pets[side]
        };
        if !shown {
            return false;
        }
    }
    // A player neither friendly nor attackable has no plate (`0x72b290`).
    !(s.is_player && !friendly && !s.attackable)
}

/// The units carrying a live plate this frame; the overhead-name driver draws no name for them
/// (`0x729c70`, `[unit+0xc38]` / `[unit+0xc3c]`).
#[derive(Resource, Default)]
pub(crate) struct VPlates(pub(crate) EntityHashSet);

/// The unit whose plate the world frame's focus pick holds (`0x4fa0f6`-`0x4fa11a`), the layer
/// update's kind-2 hit, which takes the place of the world pick: written by
/// [`crate::target::hover::pick_focus_frame_unit`] against the plates' last layout.
#[derive(Resource, Default)]
pub(crate) struct PlateHover(pub(crate) Option<Entity>);

/// The plate frame in gx units; child offsets.
const PLATE_W: f32 = 0.1;
const PLATE_H: f32 = 0.025;
/// The health bar: BOTTOMLEFT at the plate's BOTTOMLEFT plus the offset.
const BAR_OFF_X: f32 = 0.0031;
const BAR_OFF_Y: f32 = 0.003125;
const BAR_W: f32 = 0.0804;
const BAR_H: f32 = 0.007025;
/// The name's BOTTOM sits at the plate CENTER; the level's CENTER at plate BOTTOMRIGHT plus
/// (-0.0092, +0.0071); the skull's CENTER is the level's (`0x98f790`). Deviation: `LEVEL_H` is
/// 0.0086, one em under the reference's 0.009, because the level number read too large.
const NAME_H: f32 = 0.01;
const LEVEL_H: f32 = 0.0086;
const LEVEL_OFF_X: f32 = 0.0092;
const LEVEL_OFF_Y: f32 = 0.0071;
const SKULL_SIZE: f32 = 0.01;
/// The cast bar's inset from its border's BOTTOMRIGHT (`[0xaa3528]`) and the cast icon's side.
const CAST_OFF: f32 = 0.003125;
const CAST_ICON_SIZE: f32 = 0.01;
/// The raid-target icon: its RIGHT on the border's LEFT, hanging off the plate's left edge.
const RAID_ICON_SIZE: f32 = 0.02;
/// The threat flash, 0.11 x 0.029, its TOP at the plate's TOP plus (-0.001, -0.0065) (`0x98f790`).
const FLASH_W: f32 = 0.11;
const FLASH_H: f32 = 0.029;
const FLASH_OFF_X: f32 = -0.001;
const FLASH_OFF_Y: f32 = -0.0065;
/// The elite icon, 0.0294 x 0.0215, its CENTER at the level text's plus (0.003, -0.001)
/// (`0x98f790`).
const ELITE_W: f32 = 0.0294;
const ELITE_H: f32 = 0.0215;
const ELITE_OFF_X: f32 = 0.003;
const ELITE_OFF_Y: f32 = -0.001;
/// The plate's lift above the unit's head, in yards.
const PLATE_LIFT: f32 = 2.0 / 3.0;
/// 41 yd from the camera's unit (`[0xadaa7c]` = 1681, `0x72b331`).
const MAX_DIST_SQ: f32 = 1681.0;
/// `Map.dbc`'s arena instance type, where the range leg is skipped (`0x72b2ef`).
const INSTANCE_TYPE_ARENA: u32 = 4;
/// Deviation: the reference dims non-target plates to `0x7F`; raised because that fades them too
/// far to read.
const DIM_ALPHA: f32 = 178.0 / 255.0;

/// The bar-fill palette, the dwords/`e8`/`c8`/`dc`, in sRGB.
const PLATE_HOSTILE: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const PLATE_NEUTRAL: [f32; 4] = [1.0, 1.0, 0.0, 1.0];
const PLATE_FRIENDLY: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const PLATE_PLAYER: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

/// The class bar colours, the client's table at `0xb2da20`, by `UNIT_FIELD_BYTES_0` byte 1.
const PLATE_CLASS: [[u8; 3]; 12] = [
    [0x00, 0x00, 0x00],
    [0xc6, 0x9b, 0x6d],
    [0xf4, 0x8c, 0xba],
    [0xaa, 0xd3, 0x72],
    [0xff, 0xf4, 0x68],
    [0xff, 0xff, 0xff],
    [0xc4, 0x1e, 0x3a],
    [0x00, 0x70, 0xdd],
    [0x68, 0xcc, 0xef],
    [0x93, 0x82, 0xc9],
    [0x00, 0x00, 0x00],
    [0xff, 0x7c, 0x0a],
];

/// The boss type flag (`0x715d70`, record `[+0xc]` bit `0x4`), with no pet-number gate: the
/// skull's and the elite icon's.
fn plate_boss(record: Option<&crate::units::names::CreatureRecord>) -> bool {
    record.is_some_and(|r| r.type_flags & crate::units::names::type_flags::BOSS != 0)
}

/// The elite icon (`0x98e6e0`): the boss flag (`0x715d70`), or rank elite (1) or rare elite (2)
/// through `gated_rank`, which reads 0 for a unit with a pet number (`0x718a00`).
fn plate_elite(
    record: Option<&crate::units::names::CreatureRecord>,
    store: Option<&ObjectStore>,
) -> bool {
    plate_boss(record) || matches!(crate::units::names::gated_rank(record, store), 1 | 2)
}

/// The level seat's skull (`0x98ef10`): the boss type flag (`0x715d70`), whatever the rank, or a
/// hostile (reaction 1 or less) 10 or more levels up that is not grey.
fn plate_skull(boss: bool, reaction: u8, level: u32, my_level: u32) -> bool {
    boss || (reaction <= 1 && level >= my_level + 10 && !unit_is_grey(my_level, level))
}

/// The active player's drunk turn value (`0x4f7290`), `None` when both `PLAYER_BYTES_3` byte 1
/// and `PLAYER_FAKE_INEBRIATION` are zero (`0x98e8bc`-`0x98e8cf`).
pub(crate) fn drunk_turn_value(self_store: &ObjectStore) -> Option<f32> {
    let byte = self_store.0.player_drunk_byte().unwrap_or(0);
    let fake = self_store.0.player_fake_inebriation();
    if byte == 0 && fake == 0 {
        return None;
    }
    let raw = i32::from(byte).max(fake).min(100);
    Some(f32::from((raw as u32 & 0xff) as u8) * 0.01)
}

/// The drunk-adjusted unit level (`0x98e8a0`): when our inebriation or fake inebriation is
/// non-zero and we can attack the unit (`0x729740`), the level drops by `round(turn * 5.0)`
/// (`0x98e8e2`, `[0x9ebf34]` = 5.0, `0x48bcf0`), floored at 1.
fn adjusted_level(raw_level: u32, self_store: Option<&ObjectStore>, attackable: bool) -> u32 {
    if raw_level == 0 || !attackable {
        return raw_level;
    }
    let Some(turn) = self_store.and_then(drunk_turn_value) else {
        return raw_level;
    };
    let delta = (turn * 5.0 + 0.5).floor() as i32;
    (raw_level as i32 - delta).max(1) as u32
}

/// The level seat's view (`0x98ef10`): the unit's drunk-adjusted level (`0x98e8a0`), the skull,
/// and the level's con colour toward ours. A unit with no level yet shows neither the level nor
/// the skull.
fn plate_level(
    record: Option<&crate::units::names::CreatureRecord>,
    reaction: u8,
    store: Option<&ObjectStore>,
    self_store: Option<&ObjectStore>,
    attackable: bool,
    my_level: u32,
) -> PlateLevel {
    let level = store
        .and_then(|s| s.0.unit_level())
        .map(|l| adjusted_level(l, self_store, attackable));
    let colour = level.map_or([1.0; 4], |level| con_color(my_level, level));
    PlateLevel {
        level,
        skull: level
            .is_some_and(|level| plate_skull(plate_boss(record), reaction, level, my_level)),
        colour: [colour[0], colour[1], colour[2]],
    }
}

/// A unit's level handler (`0x72e3a0`), the field's type handler ahead of its script watch: the
/// unit's plate, if it holds one, rewrites its level seat in the call (`0x72e41a` -> `0x98ef10`).
pub(crate) fn level_watch(world: &mut World, guid: u64) {
    // The writer returns with no active player (`0x98ef1a` -> `0x98f038`).
    let Some(self_store) = world
        .query_filtered::<&ObjectStore, With<SelfPlayer>>()
        .iter(world)
        .next()
    else {
        return;
    };
    let Some((net, store)) = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|index| index.0.get(&guid))
        .and_then(|&entity| {
            Some((
                world.get::<NetEntity>(entity)?,
                world.get::<ObjectStore>(entity)?,
            ))
        })
    else {
        return;
    };
    let (Some(reputations), Some(group), Some(names)) = (
        world.get_resource::<Reputations>(),
        world.get_resource::<crate::windows::party::GroupState>(),
        world.get_resource::<NameCache>(),
    ) else {
        return;
    };
    let factions = world.get_resource::<Factions>();
    let reaction = ring_reaction(factions, reputations, group, Some(store), Some(self_store));
    let attackable = crate::target::ring::can_attack_from_player(
        factions,
        reputations,
        group,
        Some(store),
        Some(self_store),
        net.kind == EntityKind::Player,
    );
    let record = store
        .0
        .object_entry()
        .and_then(|e| names.creature_record(e));
    let my_level = self_store.0.unit_level().unwrap_or(1);
    let view = plate_level(
        record,
        reaction,
        Some(store),
        Some(self_store),
        attackable,
        my_level,
    );
    world
        .resource_mut::<crate::ui_host::script::live::UiEvents>()
        .write(move |script| script.update_nameplate_level(guid, view));
}

/// A unit's bar-colour writer (`0x98ee30`), called at 12340's direct sites (`0x71f915`,
/// `0x718ed2`, `0x718f7f`, `0x71554d`, `0x729327`, `0x73d589`): rewrites the bar colour of
/// `guid`'s plate if it holds one.
pub(crate) fn colour_watch(world: &mut World, guid: u64) {
    let Some(self_store) = world
        .query_filtered::<&ObjectStore, With<SelfPlayer>>()
        .iter(world)
        .next()
    else {
        return;
    };
    let Some((net, store)) = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|index| index.0.get(&guid))
        .and_then(|&entity| {
            Some((
                world.get::<NetEntity>(entity)?,
                world.get::<ObjectStore>(entity)?,
            ))
        })
    else {
        return;
    };
    let (Some(reputations), Some(group), Some(mode)) = (
        world.get_resource::<Reputations>(),
        world.get_resource::<crate::windows::party::GroupState>(),
        world.get_resource::<VPlateMode>(),
    ) else {
        return;
    };
    let reaction = ring_reaction(
        world.get_resource::<Factions>(),
        reputations,
        group,
        Some(store),
        Some(self_store),
    );
    let is_player = net.kind == EntityKind::Player;
    let class = mode.class_colours.then(|| store.0.unit_class()).flatten();
    let tint = plate_tint(reaction, is_player, class);
    world
        .resource_mut::<crate::ui_host::script::live::UiEvents>()
        .write(move |script| script.update_nameplate_colour(guid, [tint[0], tint[1], tint[2]]));
}

/// The plate colour's test order (`0x98ee30`): a hostile player in its class colour while
/// `ShowClassColorInNameplate` is on, then reaction 1 or less red, else a player blue, else 4 or
/// more green, else (2 and 3) yellow.
fn plate_tint(rank: u8, is_player: bool, class: Option<u8>) -> [f32; 4] {
    if let Some(&[r, g, b]) = class
        .filter(|_| rank <= 1 && is_player)
        .and_then(|c| PLATE_CLASS.get(usize::from(c)))
    {
        let c = |v: u8| f32::from(v) / 255.0;
        [c(r), c(g), c(b), 1.0]
    } else if rank <= 1 {
        PLATE_HOSTILE
    } else if is_player {
        PLATE_PLAYER
    } else if rank >= 4 {
        PLATE_FRIENDLY
    } else {
        PLATE_NEUTRAL
    }
}

/// The level con palette, the con colour's dwords, not FrameXML's `QuestDifficultyColor`.
const CON_RED: [f32; 4] = [1.0, 25.0 / 255.0, 25.0 / 255.0, 1.0];
const CON_ORANGE: [f32; 4] = [1.0, 127.0 / 255.0, 63.0 / 255.0, 1.0];
const CON_YELLOW: [f32; 4] = [1.0, 1.0, 0.0, 1.0];
const CON_GREEN: [f32; 4] = [63.0 / 255.0, 178.0 / 255.0, 63.0 / 255.0, 1.0];
const CON_GRAY: [f32; 4] = [127.0 / 255.0, 127.0 / 255.0, 127.0 / 255.0, 1.0];

/// The con colour: +5 or more red, +3/+4 orange, -2..+2 yellow, then green until the shared grey
/// test ([`unit_is_grey`]) says gray.
fn con_color(pl_level: u32, unit_level: u32) -> [f32; 4] {
    let diff = i64::from(unit_level) - i64::from(pl_level);
    if diff >= 5 {
        CON_RED
    } else if diff >= 3 {
        CON_ORANGE
    } else if diff >= -2 {
        CON_YELLOW
    } else if !unit_is_grey(pl_level, unit_level) {
        CON_GREEN
    } else {
        CON_GRAY
    }
}

/// Snap a logical-pixel coordinate onto the device pixel grid, so the sharp-resampled border
/// blits 1:1 at any scale factor. Deviation: the reference draws at fractional device
/// coordinates; the snap keeps the magnified border crisp. Shared with the chat bubble.
pub(crate) fn device_snap(v: f32, scale: f32) -> f32 {
    (v * scale).round() / scale
}

/// Deviation: the reference's plates grow with the diagonal without limit, which reads too big and
/// soft; past this diagonal, where the frame is the border art's native 128x32 px, the basis grows
/// at [`PLATE_GROWTH_DAMP`] of that rate.
const PLATE_DIAG_KNEE: f32 = 1280.0;
/// 0 pins the native size, 1 is the reference's rate.
const PLATE_GROWTH_DAMP: f32 = 0.5;

/// One gx unit in pixels: the screen diagonal, never uiScale, damped past [`PLATE_DIAG_KNEE`].
/// Shared with the chat bubble so its text holds the plate's em.
pub(crate) fn plate_basis(viewport: Vec2) -> f32 {
    let d = viewport.x.hypot(viewport.y);
    if d <= PLATE_DIAG_KNEE {
        d
    } else {
        PLATE_DIAG_KNEE + (d - PLATE_DIAG_KNEE) * PLATE_GROWTH_DAMP
    }
}

/// gx units to pixels for frame geometry; text takes [`text_px`].
pub(crate) fn gx_px(v: f32, basis: f32) -> f32 {
    (v * basis).round()
}

/// A plate FontString height to its em, `min(32, round(h * basis))`: the reference's net `h` times
/// the diagonal, capped at the 32 px atlas cell, and re-rasterize on every resize.
pub(crate) fn text_px(h: f32, basis: f32) -> f32 {
    (h * basis).round().min(32.0)
}

/// Re-read the two CVars whenever the registry moved; read rather than observed, so the silent
/// per-character drop at logout (`0x767350`) turns them off too.
pub(crate) fn read_plate_cvars(
    cvars: Option<Res<crate::host::cvars::Cvars>>,
    mut mode: ResMut<VPlateMode>,
) {
    let Some(cvars) = cvars.filter(DetectChanges::is_changed) else {
        return;
    };
    let on = |name: &str| cvars.flag(name).unwrap_or(false);
    let now = VPlateMode {
        enemies: on("nameplateShowEnemies"),
        friends: on("nameplateShowFriends"),
        class_colours: on("ShowClassColorInNameplate"),
        pets: [
            on("nameplateShowEnemyPets"),
            on("nameplateShowFriendlyPets"),
        ],
        guardians: [
            on("nameplateShowEnemyGuardians"),
            on("nameplateShowFriendlyGuardians"),
        ],
        totems: [
            on("nameplateShowEnemyTotems"),
            on("nameplateShowFriendlyTotems"),
        ],
        allow_overlap: on("nameplateAllowOverlap"),
    };
    if *mode != now {
        info!(
            "nameplates: enemy {}, friendly {}",
            if now.enemies { "ON" } else { "OFF" },
            if now.friends { "ON" } else { "OFF" }
        );
        *mode = now;
    }
}

/// The world and reaction inputs of the plate gate, bundled under the 16-param ceiling.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)] // one bundled system param
pub(crate) struct PlateWorld<'w, 's> {
    units: Query<
        'w,
        's,
        (
            Entity,
            &'static NetEntity,
            &'static Guid,
            &'static Transform,
            Option<&'static ObjectStore>,
        ),
        Without<SelfPlayer>,
    >,
    /// What the scene drew last frame.
    shown: benilla_world::scene_draw::SceneShown<'w, 's>,
    self_q: Query<
        'w,
        's,
        (
            &'static Guid,
            &'static Transform,
            Option<&'static ObjectStore>,
        ),
        With<SelfPlayer>,
    >,
    factions: Option<Res<'w, Factions>>,
    reputations: Res<'w, Reputations>,
    selection: Res<'w, Selection>,
    // With `selection`, the highlight's pair: the watcher's globals.
    hovered: Res<'w, Hovered>,
    camera: Query<'w, 's, (&'static Camera, &'static Transform), With<WorldCamera>>,
    rect: Res<'w, benilla_world::camera_step::WorldViewRect>,
    window: Query<'w, 's, &'static Window, With<bevy::window::PrimaryWindow>>,
    // An owner guid to its unit, for the owned-unit categories.
    index: Res<'w, benilla_session::net::GuidIndex>,
    // The current map's instance type, for the arena range skip.
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
    map: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
}

/// The plate feed's inputs (`0x720e50`): the units' casts, the interrupt schools for the shield
/// and the spell rows. The bars themselves are the widget layer's, each kept on its plate.
#[derive(SystemParam)]
pub(crate) struct PlateCasts<'w> {
    units: Option<Res<'w, crate::windows::cast::UnitCasts>>,
    schools: Option<Res<'w, crate::windows::cast::InterruptSchools>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
}

impl PlateCasts<'_> {
    /// `guid`'s cast as the feed reads it, `None` the stop's.
    pub(crate) fn source(&self, guid: u64) -> Option<benilla_ui::script::PlateCastSource> {
        let schools = self.schools.as_deref().copied().unwrap_or_default();
        let source = self.units.as_deref()?.plate_source(guid, schools)?;
        let spells = self.spells.as_deref();
        Some(source.for_plate(|id| spells?.catalog.get(id)))
    }
}

/// The target edge's feed of the new target's plate: its cast as [`PlateCasts::source`] reads it.
pub(crate) fn target_plate_cast(
    In(guid): In<u64>,
    casts: PlateCasts,
) -> Option<benilla_ui::script::PlateCastSource> {
    casts.source(guid)
}

/// The plate driver's inputs, read up front and dropped before the sync runs the plates' handlers.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)] // one bundled system param
pub(crate) struct PlateDrive<'w, 's> {
    mode: Res<'w, VPlateMode>,
    world_ui: Res<'w, crate::ui_host::script::WorldUiShown>,
    plates: ResMut<'w, VPlates>,
    world: PlateWorld<'w, 's>,
    names: Res<'w, NameCache>,
    net_commands: Res<'w, NetCommands>,
    anchor_q: (
        Query<'w, 's, &'static BoneAttach>,
        Query<'w, 's, &'static benilla_world::rig_anim::RigPose>,
        Query<'w, 's, &'static OverheadFallback>,
        Query<'w, 's, &'static GlobalTransform>,
        Query<'w, 's, (), With<crate::units::entities::mount::MountChild>>,
    ),
    // Claim bucket 0, the plates', rebuilt every frame; combat text owns bucket 1.
    bucket: Local<'s, crate::ui_host::smart_rect::SmartBucket>,
    group: Res<'w, crate::windows::party::GroupState>,
    casts: PlateCasts<'w>,
    // The held threat lists, for the flash; absent in a run without the threat plugin.
    threat: Option<Res<'w, crate::windows::threat::Threat>>,
    // Last frame's view-projection matrix (`0x4fa5f0` sets `[worldFrame+0xb10] & 0x2`, which
    // `0x4f8ea0` reads at `0x4f909e` -> `0x715380`) and each held plate's stored screen position
    // and depth (`[plate+0x2e0..0x2e8]`, `0x725792`-`0x725827`).
    last_vp: Local<'s, Option<Mat4>>,
    stored_pos: Local<'s, std::collections::HashMap<u64, (Vec2, f32)>>,
}

/// What the gate leaves the widget layer to do.
enum PlateStep {
    /// No VM, or no world drawn: nothing.
    Nothing,
    /// No plate may show: each unit of the walk releases its plate.
    Retire,
    /// The frame's plates, laid out under this geometry.
    Sync(PlateGeometry),
}

/// Buffers and edge latches kept across frames by [`drive_vplates`].
#[derive(Default)]
pub(crate) struct PlateDriveLocals {
    states: Vec<PlateState>,
    walk: Vec<PlateVisit>,
    last_class_colours: Option<bool>,
}

/// Every frame, at the world render's plate step (`0x4f90af`, `0x4f90dd`): gate the units and solve
/// each plate's seat with the inputs read up front ([`gate_plates`]), then, with no borrow left,
/// lend the `World` around the widget layer's walk, so a plate's `OnShow`, `OnHide` and its bar's
/// `OnValueChanged` run at the write that shows, hides or moves it (`0x7256f9`, `0x725870`), one
/// unit before the next.
pub(crate) fn drive_vplates(
    world: &mut World,
    state: &mut bevy::ecs::system::SystemState<PlateDrive>,
    mut locals: Local<PlateDriveLocals>,
) {
    let PlateDriveLocals {
        states,
        walk,
        last_class_colours,
    } = &mut *locals;
    // `None` in a run with no UI VM.
    let mut script = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .map(benilla_ui::script::UiScript::share);
    let (allow_overlap, class_colours) = world
        .get_resource::<VPlateMode>()
        .map_or((true, false), |m| (m.allow_overlap, m.class_colours));
    // Non-field reaction callers (`0x5d0850`, `0x5d0a10`, `0x5d15d0`, `0x5d20a0` for reputations;
    // `0x52d410`, `0x52d6e0` for party changes) call `0x71f8f0` -> `0x98ee30`; arm the colours
    // flag when `Reputations` or `GroupState` changed this frame.
    let reaction_sources_changed = world.is_resource_changed::<Reputations>()
        || world.is_resource_changed::<crate::windows::party::GroupState>();
    if let Some(script) = script.as_mut() {
        script.set_nameplate_overlap(allow_overlap);
        if last_class_colours.is_some_and(|was| was != class_colours) || reaction_sources_changed {
            script.set_nameplate_colours(true);
        }
        *last_class_colours = Some(class_colours);
    }
    states.clear();
    walk.clear();
    let step = gate_plates(state.get_mut(world), script.as_mut(), (states, walk));
    let Some(script) = script.as_mut() else {
        return;
    };
    match step {
        // The render returned ahead of the walk, and of the clears behind it (`0x4f8f0d`,
        // `0x4f8f1e`): the flags wait for the next walk.
        PlateStep::Nothing => return,
        // Every frame with plates off comes here: an already-retired pool has no plate to hide.
        PlateStep::Retire => {
            if script.nameplates_live() {
                crate::ui_host::script::safe_world::lend_to(world, script, |s| {
                    s.retire_nameplates(walk);
                });
            }
        }
        PlateStep::Sync(geometry) => {
            crate::ui_host::script::safe_world::lend_to(world, script, |s| {
                s.sync_nameplates(geometry, walk, states);
            });
        }
    }
    // The levels and colours flags clear behind a walk, whatever it did (`0x4f90bd` -> `0x7153a0`,
    // `0x4f90c4` -> `0x7153c0`).
    script.set_nameplate_levels(false);
    script.set_nameplate_colours(false);
}

/// The walk with every gate refusing (`0x72b38c`): each unit that can hold a plate, in the walk's
/// order; none while no plate is live, when there is nothing to release.
fn refuse_all(
    world: &PlateWorld,
    script: Option<&benilla_ui::script::UiScript>,
    walk: &mut Vec<PlateVisit>,
) -> PlateStep {
    if script.is_some_and(benilla_ui::script::UiScript::nameplates_live) {
        walk.extend(
            world
                .units
                .iter()
                .filter(|unit| matches!(unit.1.kind, EntityKind::Unit | EntityKind::Player))
                .map(|unit| PlateVisit {
                    key: unit.2 .0,
                    state: None,
                }),
        );
    }
    PlateStep::Retire
}

/// [`drive_vplates`]'s read: the gate over every unit into `walk`, in the walk's order, and each
/// shown plate's seat and state into `states`, in seat order. It runs no Lua.
fn gate_plates(
    p: PlateDrive,
    script: Option<&mut benilla_ui::script::UiScript>,
    (states, walk): (&mut Vec<PlateState>, &mut Vec<PlateVisit>),
) -> PlateStep {
    let PlateDrive {
        mode,
        world_ui,
        mut plates,
        world,
        names,
        net_commands,
        anchor_q,
        mut bucket,
        group,
        casts,
        threat,
        mut last_vp,
        mut stored_pos,
    } = p;
    // The world render returns ahead of its plate step with no rect to draw (`0x4f8f0d`,
    // `0x4f8f1e`): the plates stay as they are.
    if world.rect.0.is_some_and(|r| r.is_empty()) {
        return PlateStep::Nothing;
    }
    plates.0.clear();
    bucket.clear();
    // Every early return retires the plates first, or the widgets stay on screen; the reference
    // hides each live plate and returns it to the pool.
    if !mode.enemies && !mode.friends {
        stored_pos.clear();
        return refuse_all(&world, script.as_deref(), walk);
    }
    let (Ok((cam, cam_pose)), Ok((self_guid, self_tf, self_store))) =
        (world.camera.single(), world.self_q.single())
    else {
        stored_pos.clear();
        return refuse_all(&world, script.as_deref(), walk);
    };
    let Some(script) = script else {
        stored_pos.clear();
        return PlateStep::Nothing;
    };
    // No plate while the game UI is hidden (`[0xac80a8]`, `0x72b0a0`).
    if !world_ui.0 {
        stored_pos.clear();
        return refuse_all(&world, Some(&*script), walk);
    }
    let cam_tf = GlobalTransform::from(*cam_pose);
    let Some(rect) = world.rect.on(cam) else {
        stored_pos.clear();
        return refuse_all(&world, Some(&*script), walk);
    };
    // The whole screen sizes and bounds the plates (`0x615e10`), whatever the world frame's rect.
    let viewport = rect.window();
    // A plate's place is from the world frame's bottom left corner, which it is anchored to
    // (`0x725916`): the projected point has that corner taken off (`0x4f6e5a`, `0x4f6e6c`).
    let corner = rect.corner();
    let vp = cam.clip_from_view() * cam_tf.to_matrix().inverse();
    let resort_all = *last_vp != Some(vp);
    *last_vp = Some(vp);
    let basis = plate_basis(viewport);
    let gx = |v: f32| gx_px(v, basis);
    let window = world.window.single().ok();
    let my_level = self_store.and_then(|s| s.0.unit_level()).unwrap_or(1);
    let has_target = world.selection.target.is_some();

    let (pw, ph) = (gx(PLATE_W), gx(PLATE_H));
    let scale = window.map_or(1.0, |w| w.scale_factor());
    // Everything below is in window px, divided by this once for the widget layer's units.
    let seam = window.map_or(1.0, |w| crate::ui_host::script::seam_scale(w.height()));

    // Plates seat in squared-distance order from the gx point (0.4, 0.3), Y mirrored from the
    // reference's Y-up space; each later plate is solved off those already claimed. The undamped
    // diagonal: this is position, not size.
    let diag = viewport.length();
    let sort_pt = Vec2::new(0.4 * diag, viewport.y - 0.3 * diag);
    let in_arena = world
        .maps
        .as_deref()
        .zip(world.map.as_deref())
        .and_then(|(m, id)| m.0.instance_type(id.0))
        == Some(INSTANCE_TYPE_ARENA);
    let mut live_keys = std::collections::HashSet::new();
    let mut cands = Vec::new();
    for (entity, net, guid, tf, store) in &world.units {
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        // The unit's place in the walk (`0x4f6a77`); a gate below that refuses it leaves it with no
        // state, and the walk releases its plate (`0x72b38c`). The order is the query's (#1769).
        let visit = walk.len();
        walk.push(PlateVisit {
            key: guid.0,
            state: None,
        });
        // `NOT_SELECTABLE` (flags bit 25) never gets a plate, re-tested every tick. A plate hover
        // publishes the mouseover with no selectability check (unlike the world hover), so this
        // gate is what keeps such a unit's tooltip away.
        if store.is_some_and(|s| s.0.unit_flags() & (1 << 25) != 0) {
            continue;
        }
        // The plate gate's first test: health 0 or less (absent reads 0) has no plate. Feign death
        // keeps health, so it passes here.
        if store.is_none_or(|s| s.0.unit_health().unwrap_or(0) == 0) {
            continue;
        }
        // The world-object visibility test (`0x72b060` -> `0x77f0b0`, `0x734512`): a unit whose
        // body is not drawn gets no plate.
        if !world.shown.drawn(entity) {
            continue;
        }
        // The range leg, measured from the camera's unit, the player's body; skipped in arenas.
        if !in_arena && (tf.translation - self_tf.translation).length_squared() > MAX_DIST_SQ {
            continue;
        }
        // The bar colour is the unit's reaction toward us (by standing); the category is
        // [`plate_shown`]'s, so a not-at-war neutral NPC is a friendly plate with a yellow bar.
        let reaction = ring_reaction(
            world.factions.as_deref(),
            &world.reputations,
            &*group,
            store,
            self_store,
        );
        let is_player = net.kind == EntityKind::Player;
        let fields = store.map(|s| &s.0);
        let owner = fields.and_then(|f| f.unit_charmed_by().or_else(|| f.unit_created_by()));
        let player_owned = owner.is_some_and(|g| {
            g == self_guid.0
                || world
                    .index
                    .0
                    .get(&g)
                    .and_then(|&e| world.units.get(e).ok())
                    .is_some_and(|u| u.1.kind == EntityKind::Player)
        });
        let record = fields
            .and_then(|f| f.object_entry())
            .and_then(|e| names.creature_record(e));
        let attackable = crate::target::ring::can_attack_from_player(
            world.factions.as_deref(),
            &world.reputations,
            &*group,
            store,
            self_store,
            is_player,
        );
        let member_or_pet =
            crate::windows::focus::group_member_or_pet(&group, Some(self_guid.0), guid.0, |m| {
                if m == self_guid.0 {
                    self_store.map(|s| &s.0)
                } else {
                    world
                        .index
                        .0
                        .get(&m)
                        .and_then(|&e| world.units.get(e).ok())
                        .and_then(|u| u.4.map(|s| &s.0))
                }
            });
        let subject = PlateSubject {
            is_player,
            cooperates: crate::target::ring::cooperates_with_player(
                world.factions.as_deref(),
                &world.reputations,
                &*group,
                store,
                self_store,
                is_player,
            ),
            attackable,
            stealthed: fields.is_some_and(|f| f.unit_is_stealthed()),
            no_plate_type: !is_player && record.is_some_and(|r| r.type_flags & 0x10_0000 != 0),
            creature_type: if is_player {
                0
            } else {
                record.map_or(0, |r| r.creature_type)
            },
            reads_dead: fields.is_some_and(|f| f.unit_dynflag_dead()),
            member_or_pet,
            player_owned,
            created_marker: fields.is_some_and(|f| {
                f.unit_created_by().is_some()
                    && f.unit_summoned_by().is_none()
                    && f.unit_flags() & 0x200 != 0
            }),
            guardian: fields.is_some_and(|f| {
                f.unit_created_by().is_some()
                    && f.unit_charmed_by().is_none()
                    && f.unit_summoned_by().is_none()
            }),
        };
        if !plate_shown(&mode, &subject) {
            continue;
        }
        // Behind the camera or outside the world frame's rect there is no plate: the plate gate
        // destroys it before the seat, never clamping it in from off-screen.
        let anchor = overhead_anchor(
            entity,
            tf,
            &anchor_q.0,
            &anchor_q.1,
            &anchor_q.2,
            &anchor_q.3,
            &anchor_q.4,
        );
        let head = anchor + Vec3::Y * PLATE_LIFT;
        let Some(proj_screen) = crate::ui_host::pass::project_overlay(cam, &cam_tf, head, &rect)
            .map(|p| Vec2::new(p.x - corner.x, p.y + corner.y))
        else {
            continue;
        };
        // The focus pick's key, the projected point's view-space z (`0x715720` -> `0x4f6dc9`),
        // stored at the bind (`0x7256fe`-`0x72571c`) and re-stored on a held plate only when its
        // 2-D screen position moved (`dx*dx + dy*dy != 0.0`, `[0x9e418c]`) or the resort bit
        // (`[0xca1208] & 1`, set when the view-projection changed) is set (`0x7257dc`-`0x725827`).
        let proj_depth = (head - cam_pose.translation).dot(*cam_pose.forward());
        let (screen, depth) = match stored_pos.get(&guid.0).copied() {
            Some((prev_screen, prev_depth))
                if !resort_all && (proj_screen - prev_screen).length_squared() == 0.0 =>
            {
                (prev_screen, prev_depth)
            }
            _ => {
                stored_pos.insert(guid.0, (proj_screen, proj_depth));
                (proj_screen, proj_depth)
            }
        };
        live_keys.insert(guid.0);
        cands.push((
            screen.distance_squared(sort_pt),
            depth,
            screen,
            anchor,
            reaction,
            attackable,
            is_player,
            entity,
            guid,
            store,
            visit,
        ));
    }
    stored_pos.retain(|k, _| live_keys.contains(k));
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, depth, screen, anchor, reaction, attackable, is_player, entity, guid, store, visit) in
        cands
    {
        plates.0.insert(entity);
        let targeted = world.selection.target == Some(entity);
        // The seat order is the list's, sorted by that distance (`0x725722` -> `0x725530`).
        walk[visit].state = Some(states.len() as u32);

        let alpha = if !has_target || targeted {
            1.0
        } else {
            DIM_ALPHA
        };
        let class = mode
            .class_colours
            .then(|| store.and_then(|s| s.0.unit_class()))
            .flatten();
        let tint = plate_tint(reaction, is_player, class);
        // `WOW_VPLATE_TRACE=1` prints each plate rect in logical px.
        static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let trace = *TRACE.get_or_init(|| std::env::var("WOW_VPLATE_TRACE").as_deref() == Ok("1"));
        // The seat: the plate hangs from its top centre on the projected point, is solved off the
        // plates already claimed, then clamped half a plate inside the screen.
        let desired = Rect::new(
            screen.x - pw * 0.5,
            screen.y,
            screen.x + pw * 0.5,
            screen.y + ph,
        );
        let solved = if mode.allow_overlap {
            desired
        } else {
            bucket.resolve(desired, viewport)
        };
        // Snap the left edge, not the centre, which an odd width would put between texels; the
        // claim takes the snapped rect, so later plates dodge what is drawn.
        let top = device_snap(solved.min.y - corner.y, scale) + corner.y;
        let left = device_snap(solved.min.x + corner.x, scale) - corner.x;
        let plate = Rect::new(left, top, left + pw, top + ph);
        // Trace tag `vpl`, one line per plate per frame: anchor, camera, projected point, solve
        // and snapped rect, so plate jitter can be attributed to one of them.
        if benilla_assets::trace::enabled_for("vpl") {
            let (cp, cf) = (cam_pose.translation, cam_pose.forward());
            benilla_assets::trace::line(
                "vpl",
                &format!(
                    "e={} d={:.1} vp=({:.0},{:.0}) anchor=[{:.4},{:.4},{:.4}] cam=[{:.4},{:.4},{:.4}] \
                     fwd=[{:.4},{:.4},{:.4}] scr=({:.3},{:.3}) solved=({:.3},{:.3}) plate=({:.1},{:.1})",
                    entity.index(),
                    (anchor - self_tf.translation).length(),
                    viewport.x,
                    viewport.y,
                    anchor.x,
                    anchor.y,
                    anchor.z,
                    cp.x,
                    cp.y,
                    cp.z,
                    cf.x,
                    cf.y,
                    cf.z,
                    screen.x,
                    screen.y,
                    solved.min.x,
                    solved.min.y,
                    plate.min.x,
                    plate.min.y,
                ),
            );
        }
        bucket.claim(plate);
        // The mouseover, which a focused plate is this frame (`0x4fa0ff`), or the target lights
        // the bar.
        let lit = world.hovered.target == Some(entity) || targeted;
        if trace {
            eprintln!(
                "vplate-trace: viewport={viewport:?} screen=({:.2},{:.2}) plate=({:.1},{:.1})..({:.1},{:.1}) lit={lit}",
                screen.x, screen.y, plate.min.x, plate.min.y, plate.max.x, plate.max.y
            );
        }
        // ── The plate's state, handed to the widget layer ──
        //
        // The raid-target index is 1-based here, 0-based for the atlas cell.
        let mark = group.raid_target_index(guid.0);
        // The feed writes the target's plate alone (`0x720e6d`); every other plate's bar runs
        // on as its plate holds it.
        let cast = targeted.then(|| casts.source(guid.0)).flatten();
        let x_units = (plate.min.x + plate.max.x) * 0.5 / seam;
        let y_units = (viewport.y - plate.min.y) / seam;
        let record = store
            .and_then(|s| s.0.object_entry())
            .and_then(|e| names.creature_record(e));
        let view = plate_level(record, reaction, store, self_store, attackable, my_level);
        states.push(PlateState {
            // The unit's guid (`[unit+0xc38]`); a live unit's plate is released and re-bound at
            // 12340's release sites (`0x728cd1`, `0x72ce36`, `0x72cf01`, `0x72d02c`, `0x72b38c`).
            key: guid.0,
            top_centre: (x_units, y_units),
            // Raw health, not a fraction: `healthbar:GetValue()` is `[bar+0x320]`, and addons
            // divide it by the max.
            health: store.and_then(|s| s.0.unit_health()).unwrap_or(0) as f32,
            max_health: store
                .and_then(|s| s.0.unit_max_health())
                .unwrap_or(1)
                .max(1) as f32,
            bar_colour: [tint[0], tint[1], tint[2]],
            name: names
                .resolve_unit(guid.0, store, &net_commands)
                .map(str::to_owned)
                .unwrap_or_default(),
            level: view.level,
            skull: view.skull,
            level_colour: view.colour,
            elite: plate_elite(record, store),
            // 0-based for the atlas: `col = idx & 3`, `row = idx >> 2`.
            raid_icon: (mark >= 1).then(|| mark - 1),
            alpha,
            lit,
            target: targeted,
            depth,
            cast,
            // The active player's status on this unit's list (`0x98eb13`).
            threat: threat
                .as_deref()
                .map_or(0, |t| t.status(guid.0, self_guid.0)),
        });
    }
    // The widget layer rewrites the static anchors only when this moves, so an addon's own
    // re-anchoring survives between resizes.
    PlateStep::Sync(PlateGeometry {
        width: pw / seam,
        height: ph / seam,
        bar_off_x: gx(BAR_OFF_X) / seam,
        bar_off_y: gx(BAR_OFF_Y) / seam,
        bar_width: gx(BAR_W) / seam,
        bar_height: gx(BAR_H) / seam,
        level_off_x: gx(LEVEL_OFF_X) / seam,
        level_off_y: gx(LEVEL_OFF_Y) / seam,
        skull_size: gx(SKULL_SIZE) / seam,
        raid_size: gx(RAID_ICON_SIZE) / seam,
        flash_width: gx(FLASH_W) / seam,
        flash_height: gx(FLASH_H) / seam,
        flash_off_x: gx(FLASH_OFF_X) / seam,
        flash_off_y: gx(FLASH_OFF_Y) / seam,
        elite_width: gx(ELITE_W) / seam,
        elite_height: gx(ELITE_H) / seam,
        elite_off_x: gx(ELITE_OFF_X) / seam,
        elite_off_y: gx(ELITE_OFF_Y) / seam,
        cast_off: gx(CAST_OFF) / seam,
        cast_icon_size: gx(CAST_ICON_SIZE) / seam,
        name_height: text_px(NAME_H, basis) / seam,
        level_height: text_px(LEVEL_H, basis) / seam,
        // Deviation: a constant one-logical-pixel shadow, not the reference's 0.001 gx, which
        // draws 2 px thick and too heavy at larger windows. Divided by the seam, which the
        // shared text arm would otherwise scale it by.
        shadow_offset: 1.0 / seam,
    })
}

/// The plate driver's set; the overhead-name driver runs after it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct VPlateSet;

/// V-key nameplates: the toggles and the per-frame gate and draw.
pub(crate) struct VPlatesPlugin;

impl Plugin for VPlatesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VPlateMode>()
            .init_resource::<VPlates>()
            .init_resource::<PlateHover>()
            .add_systems(
                PostUpdate,
                (
                    // After the drain of the VM's `SetCVar`s (a binding body, the Names panel).
                    read_plate_cvars,
                    // The world render's plate step (`0x4f8ea0`): after the world update, so this
                    // projects through this frame's camera, and ahead of the UI's draw
                    // (`ui_host::script::extract::paint_script`), so the plates paint the same
                    // frame.
                    drive_vplates.in_set(crate::ui_host::script::UiPaint),
                )
                    .chain()
                    .in_set(VPlateSet),
            );
    }
}

/// A VM's one plate, bound to a unit, for the app's tests of what reaches a plate.
#[cfg(test)]
pub(crate) mod test_plate {
    use benilla_ui::script::{PlateGeometry, PlateState, PlateVisit, UiScript};

    /// A `WorldFrame` and one plate on `key`'s unit, through the walk the app drives.
    pub(crate) fn bind(script: &mut UiScript, key: u64) {
        bind_all(script, &[key]);
    }

    /// A `WorldFrame` and a plate on each of `keys`' units, in pool order, none the target's.
    pub(crate) fn bind_all(script: &mut UiScript, keys: &[u64]) {
        script.set_screen_size(1024.0, 768.0);
        script
            .run(
                r#"WorldFrame = CreateFrame("WorldFrame", "WorldFrame") WorldFrame:SetAllPoints()"#,
            )
            .unwrap();
        script.resolve();
        walk(script, keys);
    }

    /// The plate walk over `keys`' units, in pool order, none the target's.
    pub(crate) fn walk(script: &mut UiScript, keys: &[u64]) {
        let geometry = PlateGeometry {
            width: 128.0,
            height: 32.0,
            bar_off_x: 4.0,
            bar_off_y: 4.0,
            bar_width: 103.0,
            bar_height: 9.0,
            level_off_x: 11.8,
            level_off_y: 9.1,
            skull_size: 12.8,
            raid_size: 25.6,
            flash_width: 140.8,
            flash_height: 37.1,
            flash_off_x: -1.3,
            flash_off_y: -8.3,
            elite_width: 37.6,
            elite_height: 27.5,
            elite_off_x: 3.8,
            elite_off_y: -1.3,
            cast_off: 4.0,
            cast_icon_size: 12.8,
            name_height: 12.8,
            level_height: 11.0,
            shadow_offset: 1.0,
        };
        let state = |key| PlateState {
            key,
            top_centre: (500.0, 400.0),
            health: 1.0,
            max_health: 1.0,
            bar_colour: [1.0, 0.0, 0.0],
            name: "Unit".to_string(),
            level: Some(12),
            skull: false,
            level_colour: [1.0, 1.0, 0.0],
            elite: false,
            raid_icon: None,
            alpha: 1.0,
            lit: false,
            target: false,
            depth: 10.0,
            cast: None,
            threat: 0,
        };
        let states: Vec<PlateState> = keys.iter().map(|&k| state(k)).collect();
        let walk: Vec<PlateVisit> = (0..keys.len() as u32)
            .map(|i| PlateVisit {
                key: keys[i as usize],
                state: Some(i),
            })
            .collect();
        script.sync_nameplates(geometry, &walk, &states);
    }

    /// Whether the plate's name is red, the damage feedback's colour (`0x98e5b0`).
    pub(crate) fn red(script: &UiScript) -> bool {
        let (r, g, b, a) = script
            .eval::<(f32, f32, f32, f32)>(
                "return (select(7, WorldFrame:GetChildren():GetRegions())):GetTextColor()",
            )
            .unwrap();
        (r, g, b, a) == (1.0, 0.0, 0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The target edge ahead of `PLAYER_TARGET_CHANGED` (`0x524f54`): the clear stops the old
    /// target's plate (`0x524f2b` -> `0x524278`), its bar zeroed and hidden in the call, then the
    /// new target's plate takes the unit's running cast (a deviation from the refused feed at
    /// `0x524dc9`, see `target_set_tail`).
    #[test]
    fn a_target_change_stops_the_old_plate_and_feeds_the_new_before_the_event() {
        use benilla_ui::script::{PlateCastSource, PlateCastSpell, UiScript};
        const OLD: u64 = 0xF130_0000_0000_0001;
        const NEW: u64 = 0xF130_0000_0000_0002;
        let mut script = UiScript::new().unwrap();
        test_plate::bind_all(&mut script, &[OLD, NEW]);
        script.set_target_signalled(Some(OLD));
        let bolt = PlateCastSource {
            spell_id: 133,
            channel: false,
            start_ms: 0.0,
            end_ms: 2_500.0,
            not_interruptible: false,
            spell: Some(PlateCastSpell { icon: None }),
        };
        script.feed_nameplate_cast(OLD, Some(&bolt));
        script
            .run(
                r#"
                Seen = {}
                for i, p in ipairs({ WorldFrame:GetChildren() }) do
                    local who = i == 1 and "old" or "new"
                    local _, bar = p:GetChildren()
                    bar:SetScript("OnShow", function() Seen[#Seen + 1] = who .. " show" end)
                    bar:SetScript("OnHide", function()
                        local lo, hi = bar:GetMinMaxValues()
                        Seen[#Seen + 1] = who .. " hide " .. lo .. "-" .. hi .. " " .. bar:GetValue()
                    end)
                end
                local f = CreateFrame("Frame")
                f:RegisterEvent("PLAYER_TARGET_CHANGED")
                f:SetScript("OnEvent", function(_, e) Seen[#Seen + 1] = e end)
            "#,
            )
            .unwrap();
        let mut world = World::new();
        world.insert_non_send_resource(script);
        let (tx, _rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<NameCache>();
        world.init_resource::<Reputations>();
        world.init_resource::<crate::windows::party::GroupState>();
        world.init_resource::<crate::windows::guild::GuildCache>();
        let mut casts = crate::windows::cast::UnitCasts::default();
        casts.run_for_test(NEW, 133, 1);
        world.insert_resource(casts);
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(133, benilla_formats::SpellDisplay::default())]
                    .into_iter()
                    .collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        world.insert_resource(Selection {
            guid: Some(NEW),
            ..Default::default()
        });
        crate::windows::unit::target_set_tail(&mut world);
        let script = world.non_send_resource::<UiScript>().share();
        assert_eq!(
            script
                .eval::<String>("return table.concat(Seen, ',')")
                .unwrap(),
            "old hide 0-0 0,new show,PLAYER_TARGET_CHANGED"
        );
        // The clear (`0x524c30` -> `0x5241b0`) stops the target's plate ahead of its event.
        script.run("Seen = {}").unwrap();
        *world.resource_mut::<Selection>() = Selection::default();
        crate::windows::unit::target_set_tail(&mut world);
        let script = world.non_send_resource::<UiScript>();
        assert_eq!(
            script
                .eval::<String>("return table.concat(Seen, ',')")
                .unwrap(),
            "new hide 0-0 0,PLAYER_TARGET_CHANGED"
        );
        assert!(script.errors().is_empty(), "{:?}", script.errors());
    }

    /// The con colour at level 30 (grayband[6] = 7: green down to 23, gray at 22) and the low edge.
    #[test]
    fn con_color_matches_the_byte_table() {
        assert_eq!(con_color(30, 35), CON_RED);
        assert_eq!(con_color(30, 33), CON_ORANGE);
        assert_eq!(con_color(30, 28), CON_YELLOW);
        assert_eq!(
            con_color(30, 23),
            CON_GREEN,
            "gap 7 = grayband[6], still green"
        );
        assert_eq!(con_color(30, 22), CON_GRAY, "gap 8 crosses the band");
        assert_eq!(con_color(1, 1), CON_YELLOW);
        assert_ne!(
            con_color(5, 1),
            CON_GRAY,
            "grayband[1] = 4 ≥ the max gap at 5"
        );
        // 0xFFFF1919, 0xFFFF7F3F, 0xFF3FB23F.
        assert_eq!(CON_RED[1], 25.0 / 255.0);
        assert_eq!(CON_ORANGE[2], 63.0 / 255.0);
        assert_eq!(CON_GREEN[1], 178.0 / 255.0);
    }

    #[test]
    fn the_plate_snaps_on_the_device_grid_not_the_logical_one() {
        // At 2x every snapped value is a whole number of physical pixels.
        for (v, want) in [(10.0, 10.0), (10.2, 10.0), (10.3, 10.5), (10.6, 10.5)] {
            let got = device_snap(v, 2.0);
            assert_eq!(got, want, "{v} at 2×");
            assert_eq!((got * 2.0).fract(), 0.0, "{got} is a whole physical pixel");
        }
        assert_eq!(device_snap(10.4, 1.0), 10.0);
        assert_eq!(device_snap(10.6, 1.0), 11.0);
        assert_eq!((device_snap(10.4, 1.5) * 1.5).fract(), 0.0);
        assert_eq!((device_snap(10.9, 1.5) * 1.5).fract(), 0.0);
    }

    /// Name em 13 at 1152x648 as measured in the reference; at 2560x1440 the reference's 29 and
    /// the native 13 damp to 21.
    #[test]
    fn plate_text_sizes_take_the_damped_diagonal_basis() {
        let ref43 = plate_basis(Vec2::new(1024.0, 768.0));
        let refwin = plate_basis(Vec2::new(1152.0, 648.0));
        assert_eq!(text_px(NAME_H, ref43), 13.0);
        assert_eq!(text_px(LEVEL_H, ref43), 11.0);
        assert_eq!(text_px(NAME_H, refwin), 13.0);
        assert_eq!(text_px(LEVEL_H, refwin), 11.0);
        let big = plate_basis(Vec2::new(2560.0, 1440.0));
        assert_eq!(text_px(NAME_H, big), 21.0, "midway between 29 and 13");
        assert_eq!(text_px(NAME_H, 10_000.0), 32.0, "atlas-cell cap, raw law");
    }

    /// An app with the registry, the apply of the calls made where no `World` was lent, the
    /// engine writes' flush and a bare VM, which the first update's lend seeds.
    fn cvar_app() -> App {
        let mut app = App::new();
        app.add_systems(
            Update,
            (
                crate::ui_host::script_calls::apply_recorded_calls,
                crate::host::cvars::fire_cvar_changes,
                read_plate_cvars,
            )
                .chain(),
        )
        .init_resource::<crate::host::cvars::Cvars>()
        .init_resource::<VPlateMode>()
        .insert_non_send_resource(benilla_ui::script::UiScript::new().unwrap());
        app.update();
        app
    }

    fn mode(app: &App) -> (bool, bool) {
        let m = app.world().resource::<VPlateMode>();
        (m.enemies, m.friends)
    }

    fn cvars(app: &App) -> (Option<bool>, Option<bool>) {
        let c = app.world().resource::<crate::host::cvars::Cvars>();
        (
            c.flag("nameplateShowEnemies"),
            c.flag("nameplateShowFriends"),
        )
    }

    /// Both CVars register at `"0"` (`0x51ebbe`, `0x51ec4c`), so a fresh character draws no plates;
    /// a `SetCVar` moves its own category, and the logout's per-character drop clears both.
    #[test]
    fn the_two_cvars_switch_the_plate_categories() {
        let mut app = cvar_app();
        assert_eq!(mode(&app), (false, false), "boot: both off");
        assert_eq!(cvars(&app), (Some(false), Some(false)), "both registered");
        let run = |app: &mut App, lua: &str| {
            app.world()
                .non_send_resource::<benilla_ui::script::UiScript>()
                .run(lua)
                .unwrap();
            app.update();
        };
        run(&mut app, "SetCVar('nameplateShowEnemies', 1)");
        assert_eq!(mode(&app), (true, false));
        run(
            &mut app,
            "SetCVar('nameplateShowFriends', '1') SetCVar('nameplateShowEnemies', 0)",
        );
        assert_eq!(mode(&app), (false, true), "each CVar its own category");
        run(&mut app, "SetCVar('nameplateShowEnemies', 1)");
        crate::host::cvars::drop_character_cvars(app.world_mut());
        app.update();
        assert_eq!(
            mode(&app),
            (false, false),
            "per-character: off after logout"
        );
    }

    /// The V, Shift-V and Ctrl-V commands run the stock 3.3.5a bodies (`Bindings.xml:544-573`): V
    /// and Shift-V each show their own kind and hide the other, and turn their own kind off only
    /// when it alone shows; Ctrl-V shows both when neither shows and hides both otherwise.
    #[test]
    fn the_v_keys_run_the_stock_bodies() {
        benilla_formats::wow_data_or_skip!();
        let mut app = cvar_app();
        crate::ui_host::script::load_stock_bindings(
            &mut app
                .world_mut()
                .non_send_resource_mut::<benilla_ui::script::UiScript>(),
        );
        let key = |app: &mut App, command: &str| {
            assert!(app
                .world()
                .non_send_resource::<benilla_ui::script::UiScript>()
                .execute_binding(command, true)
                .unwrap());
            app.update();
            assert_eq!(
                cvars(app),
                (Some(mode(app).0), Some(mode(app).1)),
                "the plates follow the CVars"
            );
            mode(app)
        };

        assert_eq!(key(&mut app, "NAMEPLATES"), (true, false), "V: enemies on");
        assert_eq!(key(&mut app, "NAMEPLATES"), (false, false), "V again: off");
        assert_eq!(
            key(&mut app, "FRIENDNAMEPLATES"),
            (false, true),
            "Shift-V: friends on"
        );
        assert_eq!(
            key(&mut app, "NAMEPLATES"),
            (true, false),
            "V with friends showing: enemies on, friends off"
        );
        assert_eq!(
            key(&mut app, "ALLNAMEPLATES"),
            (false, false),
            "Ctrl-V with one showing: both off"
        );
        assert_eq!(
            key(&mut app, "ALLNAMEPLATES"),
            (true, true),
            "Ctrl-V: both on"
        );
        assert_eq!(
            key(&mut app, "NAMEPLATES"),
            (true, false),
            "V with both on turns friends off"
        );
        key(&mut app, "ALLNAMEPLATES");
        key(&mut app, "ALLNAMEPLATES");
        assert_eq!(
            key(&mut app, "FRIENDNAMEPLATES"),
            (false, true),
            "Shift-V with both on turns enemies off"
        );
    }

    /// The skull is the boss flag's (`0x98ef10` -> `0x715d70`), not a rank's: the flag shows it on
    /// a friendly or low unit; without it only a hostile ten levels up wears it.
    #[test]
    fn the_skull_reads_the_boss_flag_or_a_hostile_ten_levels_up() {
        assert!(plate_skull(true, 4, 1, 80), "a friendly flagged boss");
        assert!(!plate_skull(false, 1, 80, 80), "an even-level hostile");
        assert!(plate_skull(false, 1, 70, 60), "a hostile ten up");
        assert!(!plate_skull(false, 4, 70, 60), "a friendly ten up");
    }

    /// The skull's boss leg is the record's type flag `0x4` (`0x715d70`), which has no pet-number
    /// gate and ignores the rank: a rank-3 record without the flag shows its level.
    #[test]
    fn the_skull_boss_leg_is_the_type_flag_not_rank_three() {
        use crate::units::names::{type_flags, CreatureRecord};
        let rec = |rank: u32, type_flags: u32| CreatureRecord {
            rank,
            type_flags,
            ..Default::default()
        };
        let unflagged_rank_three = rec(3, 0);
        assert!(!plate_boss(Some(&unflagged_rank_three)));
        assert!(!plate_skull(
            plate_boss(Some(&unflagged_rank_three)),
            4,
            80,
            80
        ));
        // The boss leg reads no unit fields, so a pet-numbered flagged unit still wears it.
        assert!(plate_skull(
            plate_boss(Some(&rec(0, type_flags::BOSS))),
            4,
            1,
            80
        ));
        assert!(!plate_boss(None), "no record yet");
    }

    /// The elite icon (`0x98e6e0`) shows for the boss flag (`0x715d70`, no pet gate) or a gated
    /// rank (`0x718a00`) of 1 or 2; normal (0), rank 3, rare (4) and a pet-numbered elite hide.
    #[test]
    fn the_elite_icon_reads_the_boss_flag_or_an_elite_rank() {
        use crate::units::names::{type_flags, CreatureRecord};
        let rec = |rank: u32, type_flags: u32| CreatureRecord {
            rank,
            type_flags,
            ..Default::default()
        };
        let unit = |pet: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_PETNUMBER,
                pet,
            )]))
        };
        let free = unit(0);
        let pet = unit(7);
        assert!(plate_elite(Some(&rec(1, 0)), Some(&free)), "elite");
        assert!(plate_elite(Some(&rec(2, 0)), Some(&free)), "rare elite");
        assert!(
            plate_elite(Some(&rec(0, type_flags::BOSS)), Some(&free)),
            "boss flag, rank 0"
        );
        assert!(!plate_elite(Some(&rec(0, 0)), Some(&free)), "normal");
        assert!(!plate_elite(Some(&rec(3, 0)), Some(&free)), "rank 3");
        assert!(!plate_elite(Some(&rec(4, 0)), Some(&free)), "rare");
        assert!(!plate_elite(None, Some(&free)), "no record yet");
        assert!(
            !plate_elite(Some(&rec(1, 0)), Some(&pet)),
            "a pet-numbered elite"
        );
        assert!(
            plate_elite(Some(&rec(1, type_flags::BOSS)), Some(&pet)),
            "the boss flag has no pet gate"
        );
    }

    #[test]
    fn plate_tint_matches_the_byte_order() {
        assert_eq!(plate_tint(1, false, None), PLATE_HOSTILE);
        assert_eq!(
            plate_tint(1, true, None),
            PLATE_HOSTILE,
            "hostile beats player"
        );
        assert_eq!(
            plate_tint(2, false, None),
            PLATE_NEUTRAL,
            "unfriendly is yellow"
        );
        assert_eq!(plate_tint(3, false, None), PLATE_NEUTRAL);
        assert_eq!(
            plate_tint(3, true, None),
            PLATE_PLAYER,
            "player beats neutral"
        );
        assert_eq!(plate_tint(4, false, None), PLATE_FRIENDLY);
        assert_eq!(
            plate_tint(6, true, None),
            PLATE_PLAYER,
            "player beats friendly"
        );
    }

    /// `ShowClassColorInNameplate` colours a hostile player's bar by class (`0x98ee7e`); a hostile
    /// creature and a friendly player keep theirs.
    #[test]
    fn class_colours_paint_hostile_players_only() {
        let mage = [0x68, 0xcc, 0xef].map(|v| v as f32 / 255.0);
        assert_eq!(
            plate_tint(1, true, Some(8)),
            [mage[0], mage[1], mage[2], 1.0]
        );
        assert_eq!(
            plate_tint(1, false, Some(8)),
            PLATE_HOSTILE,
            "a creature keeps red"
        );
        assert_eq!(
            plate_tint(4, true, Some(8)),
            PLATE_PLAYER,
            "a friend keeps blue"
        );
    }

    /// The Combat panel's class-colour row reaches the plate mode.
    #[test]
    fn the_class_colour_cvar_reaches_the_plate_mode() {
        let mut app = cvar_app();
        assert!(
            !app.world().resource::<VPlateMode>().class_colours,
            "registered \"0\""
        );
        app.world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .run("SetCVar('ShowClassColorInNameplate', '1')")
            .unwrap();
        app.update();
        assert!(app.world().resource::<VPlateMode>().class_colours);
    }

    /// At 1024x768 (diagonal 1280) the frame is the border's native 128x32 px; at 1080p the
    /// reference's 220 and the native 128 damp to 174.
    #[test]
    fn plate_geometry_damps_past_the_native_knee() {
        let ref43 = plate_basis(Vec2::new(1024.0, 768.0));
        assert_eq!(gx_px(PLATE_W, ref43), 128.0);
        assert_eq!(gx_px(PLATE_H, ref43), 32.0);
        assert_eq!(gx_px(BAR_W, ref43), 103.0);
        assert_eq!(gx_px(BAR_H, ref43), 9.0);
        assert_eq!(
            gx_px(PLATE_W, plate_basis(Vec2::new(1920.0, 1080.0))),
            174.0,
            "midway between 220 and 128"
        );
        assert_eq!(gx_px(PLATE_W, plate_basis(Vec2::new(800.0, 600.0))), 100.0);
    }

    /// The plate gate's unit legs: the side CVars, critters, the dead-flag party rescue,
    /// the six owned-unit categories by side and the unattackable enemy player.
    #[test]
    fn plates_follow_the_side_and_owned_unit_cvars() {
        let mode = VPlateMode {
            enemies: true,
            friends: true,
            ..Default::default()
        };
        let mob = PlateSubject {
            attackable: true,
            creature_type: 7,
            ..Default::default()
        };
        assert!(plate_shown(&mode, &mob));
        let enemies_off = VPlateMode {
            enemies: false,
            ..mode
        };
        assert!(!plate_shown(&enemies_off, &mob));
        for creature_type in [8, 12] {
            let critter = PlateSubject {
                creature_type,
                ..mob
            };
            assert!(!plate_shown(&mode, &critter), "type {creature_type}");
        }
        let dead = PlateSubject {
            reads_dead: true,
            ..mob
        };
        assert!(!plate_shown(&mode, &dead));
        assert!(plate_shown(
            &mode,
            &PlateSubject {
                member_or_pet: true,
                ..dead
            }
        ));
        let owned = |creature_type, guardian, attackable| PlateSubject {
            player_owned: true,
            creature_type,
            guardian,
            attackable,
            ..Default::default()
        };
        for (side, attackable) in [(0, true), (1, false)] {
            let mut off = mode;
            off.totems[side] = false;
            assert!(!plate_shown(&off, &owned(11, false, attackable)));
            assert!(plate_shown(&off, &owned(1, false, attackable)));
            let mut off = mode;
            off.guardians[side] = false;
            assert!(!plate_shown(&off, &owned(1, true, attackable)));
            assert!(plate_shown(&off, &owned(11, true, attackable)));
            let mut off = mode;
            off.pets[side] = false;
            assert!(!plate_shown(&off, &owned(1, false, attackable)));
            assert!(plate_shown(&off, &owned(1, true, attackable)));
        }
        assert!(!plate_shown(
            &mode,
            &PlateSubject {
                created_marker: true,
                ..owned(1, false, true)
            }
        ));
        let pve_enemy = PlateSubject {
            is_player: true,
            ..Default::default()
        };
        assert!(
            !plate_shown(&mode, &pve_enemy),
            "neither friendly nor attackable"
        );
        assert!(plate_shown(
            &mode,
            &PlateSubject {
                cooperates: true,
                ..pve_enemy
            }
        ));
    }

    /// `0x98e8a0`: our inebriation (`PLAYER_BYTES_3` byte 1) or `PLAYER_FAKE_INEBRIATION` lowers
    /// an attackable unit's displayed level by `round(turn * 5.0)`, floored at 1, and the skull's
    /// 10-levels-up leg reads that adjusted level.
    #[test]
    fn drunk_adjusts_attackable_plate_level_and_skull_leg() {
        use benilla_protocol::field::{
            FIELD_PLAYER_BYTES_3, FIELD_PLAYER_FAKE_INEBRIATION, FIELD_UNIT_LEVEL,
        };
        let store_of =
            |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));
        let mob = store_of(&[(FIELD_UNIT_LEVEL, 81)]);
        let sober = store_of(&[(FIELD_UNIT_LEVEL, 70)]);
        let full_drunk = store_of(&[(FIELD_UNIT_LEVEL, 70), (FIELD_PLAYER_BYTES_3, 100 << 8)]);
        let fake_drunk = store_of(&[(FIELD_UNIT_LEVEL, 70), (FIELD_PLAYER_FAKE_INEBRIATION, 60)]);

        // Sober: 81 vs 70 (+11) -> skull.
        let v_sober = plate_level(None, 0, Some(&mob), Some(&sober), true, 70);
        assert_eq!(v_sober.level, Some(81));
        assert!(v_sober.skull);

        // Full drunk (100 -> -5): 81 - 5 = 76 (+6) -> no skull, level 76.
        let v_drunk = plate_level(None, 0, Some(&mob), Some(&full_drunk), true, 70);
        assert_eq!(v_drunk.level, Some(76));
        assert!(!v_drunk.skull);

        // Non-attackable unit keeps raw level even while drunk.
        let v_friendly = plate_level(None, 4, Some(&mob), Some(&full_drunk), false, 70);
        assert_eq!(v_friendly.level, Some(81));

        // Fake inebriation (60 -> -3): 81 - 3 = 78.
        let v_fake = plate_level(None, 0, Some(&mob), Some(&fake_drunk), true, 70);
        assert_eq!(v_fake.level, Some(78));

        // Floor at 1.
        let low_mob = store_of(&[(FIELD_UNIT_LEVEL, 2)]);
        let v_floor = plate_level(None, 0, Some(&low_mob), Some(&full_drunk), true, 70);
        assert_eq!(v_floor.level, Some(1));
    }
}
