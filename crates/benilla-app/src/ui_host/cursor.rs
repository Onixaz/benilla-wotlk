//! The mouse cursor: the `Interface\Cursor\*.blp` set as a hardware cursor, as the reference shows
//! it. The mode comes from the world classifier and FrameXML; a held payload shows its icon under
//! the `Item` cursor's arrow, composited to 32×32 and uploaded the same way.
//!
//! On macOS winit's cursor-rect route reverts to the arrow on every mouse move under a
//! continuously redrawing Metal view, so this builds an `NSCursor` per mode, disables the window's
//! cursor rects and sets the cursor directly; mouselook uses `NSCursor::hide`/`unhide`. Elsewhere
//! winit's `CursorIcon::Custom` works and hide-on-look is `CursorOptions.visible`.

use benilla_assets::AssetSet;
use bevy::prelude::*;

/// The held cursor payload's icon path. `covered` drops it: the reference's world transition
/// resets the cursor before the loading screen goes up, the plain arrow with no overlay.
fn payload_icon(script: &benilla_ui::script::UiScript, covered: bool) -> Option<String> {
    if covered {
        return None;
    }
    script.cursor_payload()?.icon()
}

/// The cursor's side in texels: every cursor image is 32×32 RGBA8.
const CURSOR_SIDE: usize = 32;

/// A file's texels as the client copies them into a cursor image (`0x6160b0`): a 32×32 file as is,
/// a 64×64 one 2×2 box-filtered with rounding and alpha 0xFF, any other size all zero.
fn cursor_image(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    const LEN: usize = CURSOR_SIDE * CURSOR_SIDE * 4;
    let mut out = vec![0u8; LEN];
    match (w, h) {
        (32, 32) if rgba.len() >= LEN => out.copy_from_slice(&rgba[..LEN]),
        (64, 64) if rgba.len() >= 4 * LEN => {
            let at = |x: usize, y: usize, c: usize| u32::from(rgba[(y * 64 + x) * 4 + c]);
            for y in 0..CURSOR_SIDE {
                for x in 0..CURSOR_SIDE {
                    let o = (y * CURSOR_SIDE + x) * 4;
                    for c in 0..3 {
                        let sum = at(2 * x, 2 * y, c)
                            + at(2 * x + 1, 2 * y, c)
                            + at(2 * x, 2 * y + 1, c)
                            + at(2 * x + 1, 2 * y + 1, c);
                        out[o + c] = ((sum + 2) >> 2) as u8;
                    }
                    out[o + 3] = 0xFF;
                }
            }
        }
        _ => {}
    }
    out
}

/// The cursor while it holds an item, money or a spell (`0x6162c0`): the `Item` cursor, the arrow,
/// with the held icon showing through each of its texels at alpha 0.
fn held_cursor(frame: &[u8], icon: &[u8]) -> Vec<u8> {
    let (frame, icon) = (frame.as_chunks::<4>().0, icon.as_chunks::<4>().0);
    frame
        .iter()
        .zip(icon)
        .flat_map(|(f, i)| if f[3] == 0 { i } else { f })
        .copied()
        .collect()
}

/// A held payload's 32×32 cursor: its icon under the `Item` cursor (`0x616630`, `0x6164b0`,
/// `0x6162c0`). `None` when the icon does not decode; a missing `Item.blp` leaves its image zero,
/// so the icon shows alone (`0x6163b0`).
fn decode_payload_cursor_rgba(
    assets: &mut benilla_assets::WorldAssets,
    path: &str,
) -> Option<Vec<u8>> {
    let (w, h, rgba) = assets.decode_rgba(path)?;
    let icon = cursor_image(w, h, &rgba);
    let frame = assets.decode_rgba(&cursor_path("Item")).map_or_else(
        || cursor_image(0, 0, &[]),
        |(w, h, f)| cursor_image(w, h, &f),
    );
    Some(held_cursor(&frame, &icon))
}

/// Every stem [`crate::target::WorldCursor::stem`] can name, preloaded at startup.
const CURSOR_STEMS: &[&str] = &[
    "Point",
    // A GameObject whose cursor name is Point, refused (`0x70ce75`).
    "UnablePoint",
    "Attack",
    "UnableAttack",
    "Speak",
    "UnableSpeak",
    "Pickup",
    "UnablePickup",
    // The loot pouch: auto-loot XOR shift.
    "LootAll",
    "UnableLootAll",
    "Interact",
    "UnableInteract",
    "Buy",
    "UnableBuy",
    "Inspect", // the Ctrl-hover magnifier (ShowInspectCursor) and the text GameObject cursor
    "UnableInspect",
    "Trainer",
    "UnableTrainer",
    "Taxi",
    "UnableTaxi",
    "Skin",
    "UnableSkin",
    // The insignia pair by the player's side: SkinHorde(20) and SkinAlliance(21).
    "SkinHorde",
    "UnableSkinHorde",
    "SkinAlliance",
    "UnableSkinAlliance",
    "Repair", // the repair-mode base, grayed only where a template names it
    "UnableRepair",
    // The data-driven GameObject cursors; PickLock is grayed only where a template names it (`0x70ce75`).
    "Mail",
    "UnableMail",
    "Mine",
    "UnableMine",
    "GatherHerbs",
    "UnableGatherHerbs",
    "PickLock",
    "UnablePickLock",
    // The spell-targeting pair: Cast(2) and UnableCast(22).
    "Cast",
    "UnableCast",
    // The NPC cursors the 3.3.5a table adds (`0xad280c`).
    "RepairNPC",
    "UnableRepairNPC",
    "Innkeeper",
    "UnableInnkeeper",
    "Quest",
    "UnableQuest",
    "QuestRepeatable",
    "UnableQuestRepeatable",
    "QuestTurnIn",
    "UnableQuestTurnIn",
    "vehichleCursor",
    "UnablevehichleCursor",
];

/// A cursor stem's archive path.
fn cursor_path(stem: &str) -> String {
    format!("Interface\\Cursor\\{stem}.blp")
}

/// A creature cursor name outside the mode table, which the platform caches decode from its own
/// file on first show (`0x715f20` formats the path, `0x616830` loads it).
fn named_stem(cursor: &DisplayedCursor) -> bool {
    matches!(cursor.0.kind, crate::target::CursorKind::Named(_))
}

/// The displayed cursor, the client's one sticky mode cell; [`crate::target::WorldCursor`] is one
/// of its two writers.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct DisplayedCursor(pub(crate) crate::target::WorldCursor);

/// The base the cell was last restored to with the pointer over the UI; `None` over the world and
/// with no VM. The world frame's exit resets in the focus change (`0x4f5c62`) and counts as that
/// restore, as a cursor verb's write does; interim until the base is a held cell (#1757).
#[derive(Resource, Default)]
pub(crate) struct CursorRestore {
    base: Option<crate::target::WorldCursor>,
}

/// The base mode cell (`[0xc25de4]`), which a reset restores: Repair while `ShowRepairCursor`
/// holds, Cast while a spell awaits its click or a gift wrap is armed, else Point.
fn base_mode(repair: bool, cast: bool) -> crate::target::WorldCursor {
    use crate::target::{CursorKind, WorldCursor};
    if repair {
        WorldCursor {
            kind: CursorKind::Repair,
            unable: false,
        }
    } else if cast {
        WorldCursor {
            kind: CursorKind::Cast,
            unable: false,
        }
    } else {
        WorldCursor::default()
    }
}

/// The mode cell as a cursor verb writes it inside its call, and the device cursor's art that
/// call rebuilds (`0x6162c0`), queued for the loan's end before the call returns.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct CursorLive<'w, 's> {
    displayed: Option<ResMut<'w, DisplayedCursor>>,
    restore: Option<ResMut<'w, CursorRestore>>,
    /// The art refresh's queue; macOS rebuilds the cursor in its own drive instead.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    commands: Commands<'w, 's>,
}

impl CursorLive<'_, '_> {
    /// A cursor verb's write: the mode set (`0x616800`: `SetCursor` at `0x510901`, the sell and
    /// inspect cursors) or, with no mode, the reset to the base (`0x616920`: `ResetCursor`
    /// `0x510920`, `SetCursor(nil)` `0x51086c`); the device cursor is rebuilt in the same call
    /// (`0x616818`, `0x616937` -> `0x6162c0`). `targeting`: a spell awaits its click. Answers
    /// whether the mode moved (`0x616811`, `0x616930`), `None` with no cell.
    pub(crate) fn write(
        &mut self,
        write: benilla_ui::script::CursorWrite,
        targeting: bool,
    ) -> Option<bool> {
        use crate::target::{CursorKind, WorldCursor};
        use benilla_ui::script::UiCursorMode;
        let base = base_mode(write.repair, targeting || write.wrap);
        let mode = |kind, unable| WorldCursor { kind, unable };
        let shown = match write.mode {
            Some(UiCursorMode::Buy) => mode(CursorKind::Buy, false),
            Some(UiCursorMode::UnableBuy) => mode(CursorKind::Buy, true),
            Some(UiCursorMode::Inspect) => mode(CursorKind::Inspect, false),
            Some(UiCursorMode::Cast) => mode(CursorKind::Cast, false),
            Some(UiCursorMode::CastError) => mode(CursorKind::Cast, true),
            Some(UiCursorMode::Point) => WorldCursor::default(),
            None => base,
        };
        let (Some(displayed), Some(restore)) =
            (self.displayed.as_deref_mut(), self.restore.as_deref_mut())
        else {
            return None;
        };
        let moved = displayed.0 != shown;
        displayed.0 = shown;
        restore.base = Some(base);
        #[cfg(not(target_os = "macos"))]
        {
            let icon = write.payload_icon;
            self.commands.queue(move |world: &mut World| {
                other::refresh_cursor_art(world, shown, icon);
            });
        }
        #[cfg(target_os = "macos")]
        let _ = write.payload_icon;
        Some(moved)
    }

    /// The held payload changed inside its call: the device cursor is rebuilt from the mode cell
    /// and the payload's icon (`0x6162c0`), as the setter's texture release (`0x6164b0` at
    /// `0x616506`) and the clear's drop (`0x6167e0` at `0x6167f3`) do.
    pub(crate) fn payload_changed(&mut self, icon: Option<String>) {
        #[cfg(not(target_os = "macos"))]
        {
            let Some(shown) = self.displayed.as_deref().map(|d| d.0) else {
                return;
            };
            self.commands.queue(move |world: &mut World| {
                other::refresh_cursor_art(world, shown, icon);
            });
        }
        #[cfg(target_os = "macos")]
        let _ = icon;
    }
}

/// The world frame's cursor write, in its layer update after the hit test: with the pointer on
/// the world it sets the mode of what the hit test found (`0x4fa283`, `0x4fa293`), or the
/// targeting mode or the reset with nothing hit (`0x4fa314`, `0x4fa31e`). Over a frame that names
/// a unit (`0x4fa21d`) the object track writes too: the targeting test's mode while a spell awaits
/// its click (`0x4f81de`, `0x4f81ff`), else the reset, as its hit has no distance (`0x4f828a`,
/// `0x4f8363`). Over any other frame it writes nothing (`0x4fa270`), and the cell keeps what a
/// cursor verb wrote. The crossing's reset is the exit's own (`0x4f5c62`, in the focus change);
/// the one restore kept here is a derived base moving over the UI, and an exit run with no
/// `World` lent, both interim until the base is a held cell with its own writers (#1757). A write
/// that moves the mode fires `CURSOR_UPDATE` (`0x616824`, `0x616909`, `0x616943`).
pub(crate) fn write_world_cursor(world: &mut World) {
    let shown = |world: &World| world.get_resource::<DisplayedCursor>().map(|d| d.0);
    let before = shown(world);
    world
        .run_system_cached(write_world_cursor_cell)
        .expect("the world frame's cursor write runs");
    // Under the cover the park holds the arrow, so a write there is no change of mode.
    let covered = world
        .get_resource::<crate::ui_host::loading_screen::LoadingScreen>()
        .is_some_and(|s| s.covering());
    if !covered && shown(world) != before {
        crate::ui_host::script::safe_world::raise(world, "CURSOR_UPDATE", Vec::new());
    }
}

/// [`write_world_cursor`]'s write of the cell.
fn write_world_cursor_cell(
    world: Res<crate::target::WorldCursor>,
    over_ui: Res<crate::ui_host::script::PointerOverUi>,
    focus: Option<Res<crate::target::FocusFrameUnit>>,
    script: Option<bevy::ecs::system::NonSend<benilla_ui::script::UiScript>>,
    targeting: Option<Res<crate::spell::targeting::SpellTargeting>>,
    mut restore: ResMut<CursorRestore>,
    mut displayed: ResMut<DisplayedCursor>,
) {
    if !over_ui.0 {
        displayed.0 = *world;
        restore.base = None;
        return;
    }
    let repair = script.as_ref().is_some_and(|s| s.repair_mode());
    let aiming = targeting.as_deref().is_some_and(|t| t.active());
    let cast = aiming
        || script
            .as_ref()
            .is_some_and(|s| s.gift_wrap_armed().is_some());
    let base = base_mode(repair, cast);
    if focus.is_some_and(|f| f.0.is_some()) {
        let mode = if aiming { *world } else { base };
        if displayed.0 != mode {
            displayed.0 = mode;
        }
        restore.base = Some(base);
        return;
    }
    if restore.base != Some(base) {
        restore.base = Some(base);
        displayed.0 = base;
    }
}

/// Under the loading cover, and with no VM (the glue screens), the cursor is parked on the plain
/// arrow, mode 1, and the device cursor follows (`0x6162c0`): a drain where 12340 writes in
/// calls (#1929).
fn park_displayed_cursor(world: &mut World) {
    let covering = world
        .get_resource::<crate::ui_host::loading_screen::LoadingScreen>()
        .is_some_and(|s| s.covering());
    if !covering && world.contains_non_send::<benilla_ui::script::UiScript>() {
        return;
    }
    let arrow = crate::target::WorldCursor::default();
    if let Some(mut displayed) = world.get_resource_mut::<DisplayedCursor>() {
        if displayed.0 != arrow {
            displayed.0 = arrow;
        }
    }
    if let Some(mut restore) = world.get_resource_mut::<CursorRestore>() {
        restore.base = None;
    }
    #[cfg(not(target_os = "macos"))]
    other::refresh_cursor_art(world, arrow, None);
}

/// The cursor's writes in the world frame's layer update, which the object track (`0x4fa329`)
/// follows.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct WorldCursorSet;

pub(crate) struct CursorPlugin;

impl Plugin for CursorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DisplayedCursor>()
            .init_resource::<CursorRestore>()
            // The world frame's layer update: its cursor write, on the hit test's verdict
            // (`0x4fa314`, `0x4fa31e`) and ahead of the object track (`0x4fa329`).
            .add_systems(
                crate::game_loop::WorldFrameWork,
                write_world_cursor
                    .in_set(WorldCursorSet)
                    .after(crate::target::WorldPick),
            );
        #[cfg(target_os = "macos")]
        app.add_systems(Startup, macos::setup.after(AssetSet::Open))
            .add_systems(
                Update,
                // The cursor slot of the layer drain, as on the other platforms: a handler's
                // write after it stands at the frame's end.
                park_displayed_cursor.in_set(crate::game_loop::LayerDrain::Cursor),
            )
            .add_systems(
                PostUpdate,
                macos::drive
                    // After the tick, whose calls and world frame wrote the cell this frame.
                    .in_set(crate::game_loop::RenderStep::Layers)
                    // After the controller's look grab and the loading cover, as the other
                    // platforms' software cursor: the frame's last word on the pointer.
                    .after(crate::game_world::cinematic::FadeLayer),
            );
        #[cfg(not(target_os = "macos"))]
        app.init_resource::<other::PayloadCursorImages>()
            .init_resource::<other::CursorApplied>()
            .add_systems(Startup, other::setup.after(AssetSet::Open))
            // The world frame's update, after its hit test's mode write (`0x4fa314`, `0x4fa31e`)
            // and ahead of the object track (`0x4fa329`), sets the cursor art in that call's slot.
            .add_systems(
                crate::game_loop::WorldFrameWork,
                other::drive
                    .in_set(WorldCursorSet)
                    .after(write_world_cursor)
                    .run_if(resource_exists::<crate::runtime::video::VideoConfig>),
            )
            .add_systems(
                Update,
                park_displayed_cursor.in_set(crate::game_loop::LayerDrain::Cursor),
            )
            .add_systems(
                PostUpdate,
                // The device's cursor draw, over every presented frame (`0x687a90`), last in the
                // frame's paint: the cursor's quad is packed with the layers'.
                other::place_software_cursor
                    .in_set(crate::ui_host::screen_layer::LayerPaints)
                    .in_set(crate::game_loop::RenderStep::Layers)
                    .run_if(resource_exists::<crate::runtime::video::VideoConfig>)
                    .after(crate::game_world::cinematic::FadeLayer),
            );
    }
}

/// `WOW_CURSOR_TRACE=1`: cached once at first check.
fn cursor_trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_CURSOR_TRACE").is_some())
}

/// Non-macOS: winit's custom cursor, swapped on change; hide-on-look is in `player::control`. With
/// `gxCursor` off the OS cursor is a transparent image and the cursor draws in the frame instead,
/// at the pointer, as the reference's device draws its cursor texture over each frame it presents
/// (`0x687a90`), so it moves at the frame rate.
#[cfg(not(target_os = "macos"))]
mod other {
    use super::{cursor_path, cursor_trace_enabled, payload_icon, CURSOR_STEMS};
    use benilla_assets::{cursor_texture, WorldAssets};
    use bevy::platform::collections::{HashMap, HashSet};
    use bevy::prelude::*;
    use bevy::window::{CursorIcon, CustomCursor, CustomCursorImage, PrimaryWindow};

    /// Stem → decoded cursor image, preloaded at startup.
    #[derive(Resource, Default)]
    pub(super) struct CursorImages(pub(super) HashMap<String, Handle<Image>>);

    /// Held-payload icon path → its 32×32 cursor, built on first use and cached.
    #[derive(Resource, Default)]
    pub(super) struct PayloadCursorImages(pub(super) HashMap<String, Handle<Image>>);

    /// The in-frame cursor `gxCursor` off draws: the transparent OS cursor shown meanwhile, and
    /// the image the quad pass paints over every layer (`0x687a90`).
    #[derive(Resource)]
    pub(crate) struct SoftwareCursor {
        blank: Handle<Image>,
        image: Option<Handle<Image>>,
    }

    impl SoftwareCursor {
        /// The image the frame draws, for tests.
        #[cfg(test)]
        pub(super) fn image(&self) -> Option<&Handle<Image>> {
            self.image.as_ref()
        }
    }

    /// What the device cursor last showed and the payload icons that failed to decode: shared by
    /// the world frame's drive and the in-call rebuilds so one cursor change reaches the window once.
    #[derive(Resource, Default)]
    pub(super) struct CursorApplied {
        /// The key of the cursor last handed the window: OS state, so not a
        /// [`crate::ui_host::script::VmMemo`].
        last_set: Option<String>,
        decode_failed: HashSet<String>,
        /// `WOW_CURSOR_TRACE=1`: the hit test's verdict last printed.
        last_pick: Option<crate::target::WorldCursor>,
        /// The primary window entity last resolved, so a refresh does not query every frame.
        window: Option<Entity>,
    }

    /// Load every mode cursor (`0x6163b0`): the transparent OS stand-in, the images, then the
    /// device cursor set to the default mode (`0x616499`).
    pub(super) fn setup(world: &mut World) {
        let Some(blank) = world
            .get_resource_mut::<Assets<Image>>()
            .map(|mut images| images.add(cursor_texture(1, 1, vec![0; 4])))
        else {
            return;
        };
        world.insert_resource(SoftwareCursor { blank, image: None });
        if world.contains_resource::<WorldAssets>() {
            let mut map = HashMap::default();
            world.resource_scope::<WorldAssets, ()>(|world, mut world_assets| {
                let Some(mut images) = world.get_resource_mut::<Assets<Image>>() else {
                    return;
                };
                for stem in CURSOR_STEMS {
                    match world_assets.decode_cursor(&cursor_path(stem), &mut images) {
                        Some(handle) => {
                            map.insert(stem.to_string(), handle);
                        }
                        None => warn!("cursor {stem}.blp missing/undecodable — mode falls back"),
                    }
                }
            });
            world.insert_resource(CursorImages(map));
        }
        drive(world);
    }

    /// Set the device cursor to what `0x6162c0` builds: the held payload's `icon` over the `Item`
    /// cursor, else the mode cell `cursor`'s image; `None` `icon` (or under the cover) shows the
    /// mode alone. A repeat of what the window shows is skipped.
    pub(crate) fn refresh_cursor_art(
        world: &mut World,
        cursor: crate::target::WorldCursor,
        icon: Option<String>,
    ) {
        let Some(hw_cursor) = world
            .get_resource::<crate::runtime::video::VideoConfig>()
            .map(|v| v.hw_cursor)
        else {
            return;
        };
        if !world.contains_resource::<CursorApplied>() {
            return;
        }
        let window = {
            let cached = world.resource::<CursorApplied>().window;
            if let Some(entity) = cached.filter(|&e| world.get::<PrimaryWindow>(e).is_some()) {
                Some(entity)
            } else {
                let found = {
                    let mut windows = world.query_filtered::<Entity, With<PrimaryWindow>>();
                    windows.single(world).ok()
                };
                if let Some(entity) = found {
                    world.resource_mut::<CursorApplied>().window = Some(entity);
                }
                found
            }
        };
        let Some(window) = window else {
            return;
        };
        let frame = world
            .get_resource::<bevy::diagnostic::FrameCount>()
            .map_or(0, |f| f.0);
        let pick = world.get_resource::<crate::target::WorldCursor>().copied();
        // `WOW_CURSOR_TRACE=1`: a line per change of the hit test's verdict and per cursor handed
        // to the window, each with its frame, so a verdict and its cursor read in one frame.
        let tracing = cursor_trace_enabled();
        if let Some(pick) =
            pick.filter(|p| tracing && world.resource::<CursorApplied>().last_pick != Some(*p))
        {
            let mut applied = world.resource_mut::<CursorApplied>();
            eprintln!("[cursor-trace] frame {frame} pick {}", pick.stem());
            applied.last_pick = Some(pick);
        }
        let traced = |key: &str| {
            if tracing {
                eprintln!("[cursor-trace] frame {frame} set {key}");
            }
        };
        let covered = world
            .get_resource::<crate::ui_host::loading_screen::LoadingScreen>()
            .is_some_and(|s| s.covering());
        let icon = if covered { None } else { icon };
        // A hardware/software flip re-sends whatever is showing.
        let mode = if hw_cursor { "hw" } else { "sw" };

        if let Some(icon) = icon {
            let key = format!("{mode}:{icon}");
            let (skip, decode_failed) = {
                let applied = world.resource::<CursorApplied>();
                (
                    applied.last_set.as_deref() == Some(key.as_str()),
                    applied.decode_failed.contains(&icon),
                )
            };
            if skip {
                return; // already showing this icon
            }
            let cached = world
                .get_resource::<PayloadCursorImages>()
                .and_then(|p| p.0.get(&icon).cloned());
            let handle = match cached {
                Some(handle) => Some(handle),
                None if !decode_failed => {
                    let rgba = world
                        .get_resource_mut::<WorldAssets>()
                        .and_then(|mut a| super::decode_payload_cursor_rgba(&mut a, &icon));
                    let made = rgba.and_then(|rgba| {
                        world
                            .get_resource_mut::<Assets<Image>>()
                            .map(|mut images| images.add(cursor_texture(32, 32, rgba)))
                    });
                    match made {
                        Some(handle) => {
                            if let Some(mut payload_cursors) =
                                world.get_resource_mut::<PayloadCursorImages>()
                            {
                                payload_cursors.0.insert(icon.clone(), handle.clone());
                            }
                            Some(handle)
                        }
                        None => {
                            warn!(
                                "cursor payload icon {icon} missing/undecodable — mode cursor kept"
                            );
                            world
                                .resource_mut::<CursorApplied>()
                                .decode_failed
                                .insert(icon.clone());
                            None
                        }
                    }
                }
                None => None,
            };
            if let Some(handle) = handle {
                show_cursor_in_world(world, window, hw_cursor, handle);
                traced(&key);
                world.resource_mut::<CursorApplied>().last_set = Some(key);
                return;
            }
            // Decode failed: fall through to the mode cursor.
        }

        if !world.contains_resource::<CursorImages>() {
            return;
        }
        let stem = cursor.stem();
        let key = format!("{mode}:{stem}");
        if world.resource::<CursorApplied>().last_set.as_deref() == Some(key.as_str()) {
            return;
        }
        let handle =
            world.resource_scope::<CursorImages, Option<Handle<Image>>>(|world, mut cursors| {
                if super::named_stem(&super::DisplayedCursor(cursor))
                    && !cursors.0.contains_key(&stem)
                {
                    let decoded = if world.contains_resource::<WorldAssets>() {
                        world.resource_scope::<WorldAssets, Option<Handle<Image>>>(
                            |world, mut assets| {
                                world
                                    .get_resource_mut::<Assets<Image>>()
                                    .and_then(|mut images| {
                                        assets.decode_cursor(&cursor_path(&stem), &mut images)
                                    })
                            },
                        )
                    } else {
                        None
                    };
                    // 0x6168c8: a named file that does not load zeroes the cursor image, so the
                    // cursor shows nothing; cached, so the miss is tried once.
                    let handle = decoded.unwrap_or_else(|| {
                        warn!("cursor {stem}.blp missing/undecodable — the cursor is blank");
                        world
                            .get_resource_mut::<Assets<Image>>()
                            .map_or_else(Handle::default, |mut images| {
                                images.add(cursor_texture(1, 1, vec![0; 4]))
                            })
                    });
                    cursors.0.insert(stem.clone(), handle);
                }
                cursors
                    .0
                    .get(&stem)
                    .or_else(|| cursors.0.get(stem.trim_start_matches("Unable")))
                    .or_else(|| cursors.0.get("Point"))
                    .cloned()
            });
        if let Some(handle) = handle {
            show_cursor_in_world(world, window, hw_cursor, handle);
            traced(&key);
        }
        world.resource_mut::<CursorApplied>().last_set = Some(key);
    }

    /// Show `handle` on the window: the OS cursor, or with `gxCursor` off its transparent stand-in
    /// with `handle` kept for the in-frame quad.
    fn show_cursor_in_world(
        world: &mut World,
        window: Entity,
        hw_cursor: bool,
        handle: Handle<Image>,
    ) {
        if !hw_cursor {
            if let Some(blank) = world
                .get_resource::<SoftwareCursor>()
                .map(|sw| sw.blank.clone())
            {
                world
                    .get_resource_mut::<SoftwareCursor>()
                    .expect("present above")
                    .image = Some(handle);
                world.entity_mut(window).insert(cursor_icon(blank));
                return;
            }
        }
        world.entity_mut(window).insert(cursor_icon(handle));
    }

    /// A custom cursor with hotspot `(0, 0)`, the vanilla cursors' top-left tip.
    fn cursor_icon(handle: Handle<Image>) -> CursorIcon {
        CursorIcon::Custom(CustomCursor::Image(CustomCursorImage {
            handle,
            texture_atlas: None,
            flip_x: false,
            flip_y: false,
            rect: None,
            hotspot: (0, 0),
        }))
    }

    /// Show the held payload's icon when it resolves, else the displayed mode (then its base stem,
    /// then Point), with the art `0x6162c0` builds (`0x4fa314` in the world frame's update).
    pub(super) fn drive(world: &mut World) {
        if !world.contains_resource::<crate::runtime::video::VideoConfig>() {
            return;
        }
        let cursor = world
            .get_resource::<super::DisplayedCursor>()
            .map_or_default(|d| d.0);
        let covered = world
            .get_resource::<crate::ui_host::loading_screen::LoadingScreen>()
            .is_some_and(|s| s.covering());
        let icon = world
            .get_non_send_resource::<benilla_ui::script::UiScript>()
            .and_then(|s| payload_icon(s, covered));
        refresh_cursor_art(world, cursor, icon);
    }

    /// The cursor's hot spot inside its 32×32 image, in physical px: `(0, 0)`, the top-left tip,
    /// as the art rebuild hands it to the device (`0x6163a6`).
    pub(super) const CURSOR_HOTSPOT: Vec2 = Vec2::ZERO;

    /// The software cursor's quad: 32 physical px square, its hot spot at the pointer, the
    /// texture's top-left at the pointer minus the hot spot (`0x687a90`).
    pub(super) fn software_cursor_quad(
        image: Handle<Image>,
        pointer: Vec2,
        scale: f32,
    ) -> crate::ui_host::pass::UiQuad {
        let side = super::CURSOR_SIDE as f32 / scale;
        let min = pointer - CURSOR_HOTSPOT / scale;
        crate::ui_host::pass::UiQuad {
            rect: Rect::from_corners(min, min + Vec2::splat(side)),
            layer: crate::ui_host::screen_layer::ScreenLayer::Cursor,
            texture: Some(image),
            ..default()
        }
    }

    /// Paint the in-frame cursor over every screen layer, the pointer read at the draw
    /// (`0x687a90`), shown only with `gxCursor` off, the pointer inside the window and the OS
    /// cursor not hidden by mouselook.
    pub(super) fn place_software_cursor(
        video: Res<crate::runtime::video::VideoConfig>,
        cursor: Option<Res<SoftwareCursor>>,
        covered: Option<Res<crate::ui_host::loading_screen::input::CoveredPointer>>,
        window: Option<Single<(&Window, &bevy::window::CursorOptions), With<PrimaryWindow>>>,
        mut quads: ResMut<crate::ui_host::pass::UiQuads>,
    ) {
        let Some(cursor) = cursor else {
            return;
        };
        let Some(image) = cursor.image.clone() else {
            return;
        };
        if video.hw_cursor {
            return;
        }
        let Some((window, options)) = window.as_ref().map(|w| **w) else {
            return;
        };
        if !options.visible {
            return;
        }
        let at = window
            .cursor_position()
            .or_else(|| covered.and_then(|c| c.position(window)));
        let Some(p) = at else {
            return;
        };
        // `0x687a90` draws nothing with the pointer off the client rect.
        if p.x < 0.0 || p.y < 0.0 || p.x >= window.width() || p.y >= window.height() {
            return;
        }
        quads
            .overlays
            .push(software_cursor_quad(image, p, window.scale_factor()));
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::collections::{HashMap, HashSet};

    use crate::player::CameraControl;
    use benilla_assets::LockRecover;
    use benilla_assets::WorldAssets;
    use benilla_formats::read_texture_rgba;
    use bevy::prelude::*;
    use objc2::rc::Retained;
    use objc2::ClassType; // brings `alloc()` into scope
    use objc2_app_kit::{NSApplication, NSCursor, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData, NSPoint};

    use super::{cursor_path, payload_icon, CURSOR_STEMS};

    /// The built `NSCursor` per mode stem, and each named stem once shown; non-send, as AppKit
    /// types are main-thread only.
    pub(super) struct NativeCursors(HashMap<String, Retained<NSCursor>>);

    /// Held-payload icon path → its 32×32 `NSCursor`, built on first use and cached.
    pub(super) struct PayloadCursors(HashMap<String, Retained<NSCursor>>);

    /// Build every mode's `NSCursor`; exclusive, so it runs on the main thread.
    pub(super) fn setup(world: &mut World) {
        // Ahead of the early returns: `drive` reads it every frame.
        world.insert_non_send_resource(PayloadCursors(HashMap::new()));
        // No client data: one warning, not one per stem.
        if world.get_resource::<WorldAssets>().is_none() {
            warn!("no client data — the OS cursor stands in for every mode cursor");
            return;
        }
        let mut cursors = HashMap::new();
        for stem in CURSOR_STEMS {
            let Some((w, h, rgba)) = world.get_resource_mut::<WorldAssets>().and_then(|wa| {
                read_texture_rgba(&mut wa.chain.lock_recover(), &cursor_path(stem)).ok()
            }) else {
                warn!("cursor {stem}.blp missing/undecodable — mode falls back");
                continue;
            };
            match build_cursor(w, h, &rgba) {
                Some(cursor) => {
                    cursors.insert(stem.to_string(), cursor);
                }
                None => warn!("failed to build NSCursor for {stem}.blp — mode falls back"),
            }
        }
        if cursors.is_empty() {
            warn!("no cursor BLPs available — using the OS cursor");
            return;
        }
        world.insert_non_send_resource(NativeCursors(cursors));
    }

    /// Disable the window's cursor rects once, set the payload or mode cursor while not looking,
    /// and hide or unhide it across mouselook.
    pub(super) fn drive(
        cursors: Option<NonSendMut<NativeCursors>>,
        mut payload_cursors: NonSendMut<PayloadCursors>,
        script: Option<NonSend<benilla_ui::script::UiScript>>,
        mut world_assets: Option<ResMut<WorldAssets>>,
        mode: Res<super::DisplayedCursor>,
        screen: Res<crate::ui_host::loading_screen::LoadingScreen>,
        rig: Res<CameraControl>,
        cinematic: Option<Res<crate::game_world::cinematic::Cinematic>>,
        movie: Option<Res<crate::game_world::movie::MoviePlaying>>,
        mut focus: MessageReader<bevy::window::WindowFocused>,
        // The `Local`s below remember OS state, which outlives the VM, so none is a
        // [`crate::ui_host::script::VmMemo`].
        mut was_looking: Local<bool>,
        mut rects_disabled: Local<bool>,
        mut decode_failed: Local<HashSet<String>>,
        mut last_set: Local<Option<String>>,
        // The last `set` cursor's pointer, the drift baseline; only compared, never dereferenced.
        mut last_ptr: Local<usize>,
    ) {
        let Some(mut cursors) = cursors else {
            return;
        };
        // macOS resets the cursor to the arrow on every activation: re-assert on focus gain.
        for ev in focus.read() {
            if ev.focused {
                *last_set = None;
            }
        }
        let held_icon = script
            .as_ref()
            .and_then(|s| payload_icon(s, screen.covering()));
        if let Some(icon) = &held_icon {
            if !payload_cursors.0.contains_key(icon) && !decode_failed.contains(icon) {
                let built = world_assets.as_mut().and_then(|a| {
                    let rgba = super::decode_payload_cursor_rgba(a, icon)?;
                    build_cursor(32, 32, &rgba)
                });
                match built {
                    Some(cursor) => {
                        payload_cursors.0.insert(icon.clone(), cursor);
                    }
                    None => {
                        warn!("cursor payload icon {icon} missing/undecodable — mode cursor kept");
                        decode_failed.insert(icon.clone());
                    }
                }
            }
        }
        // A cinematic or a movie hides the pointer too, through the one cursor bit (`0x528be5`,
        // `0x523604`); `CursorOptions.visible` is inert here, so they join the look's hide/unhide
        // pair, keeping AppKit's hide counter balanced.
        let looking = rig.holds_cursor()
            || cinematic.is_some_and(|c| c.hides_cursor())
            || movie.is_some_and(|m| m.is_playing());
        let stem = mode.0.stem();
        if super::named_stem(&mode) && !cursors.0.contains_key(&stem) {
            let decoded = world_assets.as_mut().and_then(|wa| {
                let (w, h, rgba) =
                    read_texture_rgba(&mut wa.chain.lock_recover(), &cursor_path(&stem)).ok()?;
                build_cursor(w, h, &rgba)
            });
            // 0x6168c8: a named file that does not load zeroes the cursor image, so the cursor
            // shows nothing; cached, so the miss is tried once.
            let built = decoded.or_else(|| {
                warn!("cursor {stem}.blp missing/undecodable — the cursor is blank");
                build_cursor(32, 32, &[0; 32 * 32 * 4])
            });
            if let Some(cursor) = built {
                cursors.0.insert(stem.clone(), cursor);
            }
        }
        // The key names the chosen cursor, so `NSCursor::set`, a WindowServer round-trip that can
        // stall the main thread for milliseconds, fires only on a change or a drift.
        let key = held_icon
            .as_ref()
            .filter(|icon| payload_cursors.0.contains_key(icon.as_str()))
            .map(|icon| format!("payload:{icon}"))
            .unwrap_or_else(|| format!("mode:{stem}"));
        let cursor = held_icon
            .as_ref()
            .and_then(|icon| payload_cursors.0.get(icon.as_str()))
            .or_else(|| cursors.0.get(stem.as_str()))
            .or_else(|| cursors.0.get(stem.trim_start_matches("Unable")))
            .or_else(|| cursors.0.get("Point"));
        // SAFETY: main thread, guaranteed by the `NonSend` params; hide and unhide stay balanced
        // across the look transition.
        unsafe {
            if !*rects_disabled {
                if let Some(mtm) = MainThreadMarker::new() {
                    if let Some(window) = NSApplication::sharedApplication(mtm)
                        .windows()
                        .firstObject()
                    {
                        window.disableCursorRects();
                        *rects_disabled = true;
                    }
                }
            }
            if looking && !*was_looking {
                NSCursor::hide();
                // The next un-look re-asserts even an unchanged cursor.
                *last_set = None;
            } else if !looking && *was_looking {
                NSCursor::unhide();
            }
            if !looking {
                // Assert on a key change or on drift: winit's view and AppKit's activation resets
                // set the arrow at any moment, and a held payload's key never changes during a
                // carry. `currentCursor` is an app-local read, free every frame.
                let drifted = *last_ptr != 0
                    && Retained::as_ptr(&NSCursor::currentCursor()) as usize != *last_ptr;
                if drifted || last_set.as_deref() != Some(key.as_str()) {
                    if let Some(cursor) = cursor {
                        cursor.set();
                        *last_ptr = Retained::as_ptr(cursor) as usize;
                        // `WOW_CURSOR_TRACE=1`: the assert and drift timeline.
                        if super::cursor_trace_enabled() {
                            eprintln!(
                                "[cursor-trace] set {key} ({:#x}){}",
                                *last_ptr,
                                if drifted { " [healed drift]" } else { "" }
                            );
                        }
                        *last_set = Some(key);
                    }
                }
            }
        }
        *was_looking = looking;
    }

    /// RGBA → `NSCursor`, via PNG and `NSImage::initWithData`.
    fn build_cursor(width: u32, height: u32, rgba: &[u8]) -> Option<Retained<NSCursor>> {
        let buf = image::RgbaImage::from_raw(width, height, rgba.to_vec())?;
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(buf)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .ok()?;
        let data = NSData::with_bytes(&png);
        let image = NSImage::initWithData(NSImage::alloc(), &data)?;
        // Hotspot: the vanilla cursors' top-left tip.
        Some(NSCursor::initWithImage_hotSpot(
            NSCursor::alloc(),
            &image,
            NSPoint { x: 0.0, y: 0.0 },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::{CursorKind, WorldCursor};
    use bevy::ecs::system::RunSystemOnce;

    const CAST_GREY: WorldCursor = WorldCursor {
        kind: CursorKind::Cast,
        unable: true,
    };
    const SWORD: WorldCursor = WorldCursor {
        kind: CursorKind::Attack,
        unable: false,
    };

    /// One frame from `standing`: `lua`, what a FrameXML hover handler did, with the `World` lent, then the world frame's write and the park.
    fn frame(standing: WorldCursor, world: WorldCursor, over_ui: bool, lua: &str) -> WorldCursor {
        frame_armed(standing, world, over_ui, lua, false)
    }

    /// One frame; `armed` parks the base at Cast.
    fn frame_armed(
        standing: WorldCursor,
        world: WorldCursor,
        over_ui: bool,
        lua: &str,
        armed: bool,
    ) -> WorldCursor {
        frame_covered(standing, world, over_ui, lua, armed, false)
    }

    /// One frame; `covered` raises the loading cover.
    fn frame_covered(
        standing: WorldCursor,
        world: WorldCursor,
        over_ui: bool,
        lua: &str,
        armed: bool,
        covered: bool,
    ) -> WorldCursor {
        let mut app = App::new();
        let script = benilla_ui::script::UiScript::new().unwrap();
        app.insert_non_send_resource(script);
        app.init_resource::<CursorRestore>();
        app.insert_resource(if covered {
            crate::ui_host::loading_screen::LoadingScreen::test_covering()
        } else {
            crate::ui_host::loading_screen::LoadingScreen::default()
        });
        app.insert_resource(world);
        app.insert_resource(crate::ui_host::script::PointerOverUi(over_ui));
        app.insert_resource(DisplayedCursor(standing));
        let mut targeting = crate::spell::SpellTargeting::default();
        if armed {
            // Feed Pet's own bare item word.
            targeting.enter(6991, crate::spell::CastCommit::Spell, 0x0010);
        }
        app.insert_resource(targeting);
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.run(lua))
            .expect("a VM")
            .unwrap();
        settle(&mut app)
    }

    /// The frame's two steps after its calls: the world frame's write, then the park.
    fn settle(app: &mut App) -> WorldCursor {
        app.world_mut()
            .run_system_once(write_world_cursor)
            .expect("the world frame writes");
        app.world_mut()
            .run_system_once(park_displayed_cursor)
            .expect("the park runs");
        app.world().resource::<DisplayedCursor>().0
    }

    /// A cursor image keeps a 32×32 file's texels and alpha, 2×2-averages a 64×64 one with rounding
    /// and alpha 0xFF, and is zero for any other size (`0x6160b0`).
    #[test]
    fn a_cursor_image_copies_32_filters_64_and_zeroes_the_rest() {
        let mut small = vec![0u8; 32 * 32 * 4];
        small[..4].copy_from_slice(&[10, 20, 30, 0]);
        assert_eq!(cursor_image(32, 32, &small), small, "as is, alpha kept");

        let mut big = vec![0u8; 64 * 64 * 4];
        // The first output texel's 2×2 block: red 0,1,1,1 (sum 3) and green 0,0,1,1 (sum 2).
        for (x, y, r, g) in [(0, 0, 0, 0), (1, 0, 1, 0), (0, 1, 1, 1), (1, 1, 1, 1)] {
            big[(y * 64 + x) * 4..][..2].copy_from_slice(&[r, g]);
        }
        let out = cursor_image(64, 64, &big);
        assert_eq!(
            &out[..4],
            &[1, 1, 0, 0xFF],
            "(sum + 2) >> 2 per channel, opaque"
        );

        assert!(cursor_image(16, 16, &[0xFF; 16 * 16 * 4])
            .iter()
            .all(|&b| b == 0));
    }

    /// The software cursor's quad sorts over every screen layer and sits at the pointer minus its
    /// hot spot, 32 physical px square (`0x687a90`).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_software_cursor_quad_sorts_over_every_layer_at_the_pointer() {
        use crate::ui_host::screen_layer::ScreenLayer;
        let pointer = Vec2::new(300.0, 220.0);
        let q = other::software_cursor_quad(Handle::default(), pointer, 2.0);
        assert_eq!(q.layer, ScreenLayer::Cursor);
        let min = pointer - other::CURSOR_HOTSPOT / 2.0;
        assert_eq!(q.rect.min, min, "the hot spot is at the pointer");
        assert_eq!(q.rect.size(), Vec2::splat(16.0), "32 physical px at dpi 2");
        let key = |layer: ScreenLayer, z: u64| (layer, z);
        for layer in [
            ScreenLayer::Ui,
            ScreenLayer::LoadingScreen,
            ScreenLayer::Fade,
        ] {
            assert!(
                key(layer, u64::MAX) < key(q.layer, q.z_key),
                "{layer:?}: the cursor draws over every layer (0x687a90)"
            );
        }
    }

    /// The world frame's update drives the cursor's art after its hit test's mode write
    /// (`0x4fa314`): running the schedule alone hands the mode to the window cursor.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_world_frame_work_drives_the_cursor_after_its_hit_test() {
        use crate::target::{CursorKind, WorldCursor};
        use bevy::window::PrimaryWindow;
        let attack = WorldCursor {
            kind: CursorKind::Attack,
            unable: false,
        };
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.init_resource::<bevy::diagnostic::FrameCount>();
        app.init_resource::<crate::ui_host::pass::UiQuads>();
        app.add_schedule(Schedule::new(crate::game_loop::WorldFrameWork));
        app.insert_resource(crate::runtime::video::VideoConfig {
            hw_cursor: false,
            ..default()
        });
        app.insert_resource(attack);
        app.insert_resource(crate::ui_host::script::PointerOverUi(false));
        app.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        app.add_plugins(CursorPlugin);
        app.update();
        let handle = Handle::<Image>::default();
        app.insert_resource(other::CursorImages(
            [("Attack".to_string(), handle.clone())]
                .into_iter()
                .collect(),
        ));
        assert!(
            app.world()
                .resource::<other::SoftwareCursor>()
                .image()
                .is_none(),
            "no cursor driven before the world frame's update"
        );
        app.world_mut()
            .run_schedule(crate::game_loop::WorldFrameWork);
        assert_eq!(
            app.world().resource::<DisplayedCursor>().0,
            attack,
            "the hit test's verdict is the mode"
        );
        assert_eq!(
            app.world()
                .resource::<other::SoftwareCursor>()
                .image()
                .cloned(),
            Some(handle),
            "the mode's cursor art is driven inside the world frame's update"
        );
    }

    /// A client app with an OS cursor, a window and the cursor images, ready for a verb to run
    /// with the `World` lent; the default arrow is already on the device cursor.
    #[cfg(not(target_os = "macos"))]
    fn cursor_app() -> App {
        use bevy::window::PrimaryWindow;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.init_resource::<bevy::diagnostic::FrameCount>();
        app.init_resource::<crate::ui_host::pass::UiQuads>();
        app.insert_resource(crate::runtime::video::VideoConfig {
            hw_cursor: false,
            ..default()
        });
        app.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        let point = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(benilla_assets::cursor_texture(1, 1, vec![0, 0, 0, 0xFF]));
        let cast = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(benilla_assets::cursor_texture(1, 1, vec![0xFF, 0, 0, 0xFF]));
        app.insert_resource(other::CursorImages(
            [("Point".to_string(), point), ("Cast".to_string(), cast)]
                .into_iter()
                .collect(),
        ));
        app.add_plugins(CursorPlugin);
        // No VM: the park runs once and sets the arrow on the device cursor.
        app.update();
        app
    }

    /// `SetCursor` and `ResetCursor` rebuild the device cursor inside their call (`0x616800` ->
    /// `0x616818` -> `0x6162c0`, `0x616920` -> `0x616937` -> `0x6162c0`): no later frame pass is
    /// needed for the art.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_cursor_verb_rebuilds_the_device_cursor_inside_its_call() {
        let mut app = cursor_app();
        let image = |app: &App| {
            app.world()
                .resource::<other::SoftwareCursor>()
                .image()
                .cloned()
                .expect("the parked arrow drove the art")
        };
        let images = app.world().resource::<other::CursorImages>();
        let point = images.0["Point"].clone();
        let cast = images.0["Cast"].clone();
        assert_eq!(image(&app), point, "startup set the default mode's arrow");
        let script = benilla_ui::script::UiScript::new().unwrap();
        let lua = script.lua().clone();
        install_art_probe(&lua, "ArtIsCast", cast.clone());
        install_art_probe(&lua, "ArtIsPoint", point.clone());
        app.insert_non_send_resource(script);
        let inside = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<bool>(r#"SetCursor("CAST_CURSOR") return ArtIsCast()"#)
        })
        .expect("a VM")
        .expect("the chunk runs");
        assert!(
            inside,
            "the set's call rebuilt the cursor art before it returned (0x616818)"
        );
        assert_eq!(image(&app), cast);
        let inside = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<bool>("ResetCursor() return ArtIsPoint()")
        })
        .expect("a VM")
        .expect("the chunk runs");
        assert!(
            inside,
            "the reset's call rebuilt the cursor art before it returned (0x616937)"
        );
        assert_eq!(image(&app), point);
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.run(r#"SetCursor("CAST_CURSOR")"#)
        })
        .expect("a VM")
        .expect("the chunk runs");
        assert_eq!(image(&app), cast);
        app.world_mut()
            .remove_non_send_resource::<benilla_ui::script::UiScript>();
        app.world_mut()
            .run_system_once(park_displayed_cursor)
            .expect("the park runs");
        assert_eq!(
            image(&app),
            point,
            "with no VM the park drives the plain arrow (0x4f5c62 -> 0x616920)"
        );
    }

    /// A vendor-row pickup rebuilds the device cursor to the row's icon inside its call
    /// (`0x616720` at `0x520d93` -> `0x6164b0` at `0x6167cf` -> `0x6162c0` at `0x616506`).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_vendor_pickup_rebuilds_the_device_cursor_inside_its_call() {
        use benilla_ui::script::{MerchantItem, MerchantState};
        let path = "Interface\\Icons\\INV_Drink_18";
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script.set_merchant(Some(MerchantState {
            items: vec![MerchantItem {
                name: Some("Refreshing Spring Water".into()),
                texture: Some(path.to_string()),
                price: 25,
                quantity: 1,
                num_available: -1,
                item_id: 159,
                max_stack: Some(1),
                ..Default::default()
            }],
            ..Default::default()
        }));
        let mut app = cursor_app();
        app.insert_non_send_resource(script);
        let held = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(benilla_assets::cursor_texture(1, 1, vec![0, 0, 0xFF, 0xFF]));
        app.world_mut()
            .resource_mut::<other::PayloadCursorImages>()
            .0
            .insert(path.to_string(), held.clone());
        let point = app.world().resource::<other::CursorImages>().0["Point"].clone();
        let lua = app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .lua()
            .clone();
        install_art_probe(&lua, "ArtIsHeld", held.clone());
        let inside = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<bool>("PickupMerchantItem(1) return ArtIsHeld()")
        })
        .expect("a VM")
        .expect("the chunk runs");
        assert!(
            inside,
            "the vendor grab composed the row icon before it returned (0x6162c0)"
        );
        assert_eq!(
            app.world()
                .resource::<other::SoftwareCursor>()
                .image()
                .cloned(),
            Some(held)
        );
        let inside = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<bool>("PickupMerchantItem(1) return ArtIsHeld() == false")
        })
        .expect("a VM")
        .expect("the chunk runs");
        assert!(
            inside,
            "the toggle-off cleared the held art inside the call (0x519280 -> 0x6167e0)"
        );
        assert_eq!(
            app.world()
                .resource::<other::SoftwareCursor>()
                .image()
                .cloned(),
            Some(point)
        );
    }

    /// A stable-pet pickup rebuilds the device cursor to the pet's family icon inside its call
    /// (`0x6165b0` at `0x520d1b` -> `0x6164b0` at `0x616620` -> `0x6162c0`).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_stable_pickup_rebuilds_the_device_cursor_inside_its_call() {
        use benilla_protocol::messages::StabledPet;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let families =
            benilla_formats::load_creature_families(&mut chain).expect("creature families");
        let foods = benilla_formats::load_pet_food_names(&mut chain).expect("pet foods");
        let icon = families.icon(1).expect("family 1's icon").to_string();
        let mut names = crate::units::names::NameCache::default();
        names.insert_creature(
            299,
            Some(crate::units::names::CreatureRecord {
                name: "Wolf".into(),
                pet_family: 1,
                ..Default::default()
            }),
        );
        let script = benilla_ui::script::UiScript::new().unwrap();
        let mut app = cursor_app();
        app.insert_resource(names);
        app.insert_resource(crate::frames::pet_stats::PetFamilyTables { families, foods });
        app.insert_resource(crate::frames::stable::StableOpen::default());
        app.world_mut()
            .resource_mut::<crate::frames::stable::StableOpen>()
            .open(
                0x42,
                4,
                vec![StabledPet {
                    pet_number: 1,
                    creature_entry: 299,
                    level: 70,
                    name: "Rex".into(),
                    flags: 0,
                }],
            );
        app.insert_non_send_resource(script);
        let held =
            app.world_mut()
                .resource_mut::<Assets<Image>>()
                .add(benilla_assets::cursor_texture(
                    1,
                    1,
                    vec![0xFF, 0, 0xFF, 0xFF],
                ));
        app.world_mut()
            .resource_mut::<other::PayloadCursorImages>()
            .0
            .insert(icon, held.clone());
        let lua = app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .lua()
            .clone();
        install_art_probe(&lua, "ArtIsHeld", held.clone());
        let inside = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<bool>("PickupStablePet(0) return ArtIsHeld()")
        })
        .expect("a VM")
        .expect("the chunk runs");
        assert!(
            inside,
            "the stable grab composed the family icon before it returned (0x6162c0)"
        );
        assert_eq!(
            app.world()
                .resource::<other::SoftwareCursor>()
                .image()
                .cloned(),
            Some(held)
        );
    }

    /// A Lua global `name` that answers whether the device cursor's image is `handle`, read off
    /// the lent `World` inside the chunk.
    #[cfg(not(target_os = "macos"))]
    fn install_art_probe(lua: &mlua::Lua, name: &str, handle: Handle<Image>) {
        let check = lua
            .create_function(move |_, ()| {
                Ok(crate::ui_host::script::safe_world::with_world(|world| {
                    world
                        .get_resource::<other::SoftwareCursor>()
                        .and_then(|sw| sw.image().cloned())
                        == Some(handle.clone())
                })
                .unwrap_or(false))
            })
            .unwrap();
        lua.globals().set(name, check).unwrap();
    }

    /// A payload pickup rebuilds the device cursor to the held icon inside its call (`0x6164b0`
    /// at `0x616506` -> `0x6162c0`), and `ClearCursor` restores the mode's cursor inside its own
    /// (`0x519280` -> `0x6167e0` at `0x6167f3` -> `0x6162c0`).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_payload_change_rebuilds_the_device_cursor_inside_its_call() {
        let path = "Interface\\Icons\\INV_Misc_Food_16";
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script.set_container(
            0,
            Some(benilla_ui::script::ContainerState {
                bag_family: 0,
                name: None,
                num_slots: 16,
                slots: std::collections::HashMap::from([(
                    1,
                    benilla_ui::script::ContainerSlot {
                        item_id: 1,
                        texture: Some(path.to_string()),
                        count: 1,
                        quality: Some(1),
                        bar_placeable: true,
                        ..Default::default()
                    },
                )]),
            }),
        );
        let mut app = cursor_app();
        app.insert_non_send_resource(script);
        let held = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(benilla_assets::cursor_texture(1, 1, vec![0, 0xFF, 0, 0xFF]));
        app.world_mut()
            .resource_mut::<other::PayloadCursorImages>()
            .0
            .insert(path.to_string(), held.clone());
        let image = |app: &App| {
            app.world()
                .resource::<other::SoftwareCursor>()
                .image()
                .cloned()
                .expect("the art is set")
        };
        let point = app.world().resource::<other::CursorImages>().0["Point"].clone();
        let lua = app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .lua()
            .clone();
        install_art_probe(&lua, "ArtIsHeld", held.clone());
        install_art_probe(&lua, "ArtIsPoint", point.clone());
        let inside = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<bool>("PickupContainerItem(0, 1) return ArtIsHeld()")
        })
        .expect("a VM")
        .expect("the chunk runs");
        assert!(
            inside,
            "the pickup's call composed the held icon before it returned (0x6162c0)"
        );
        assert_eq!(image(&app), held);
        let inside = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<bool>("ClearCursor() return ArtIsPoint()")
        })
        .expect("a VM")
        .expect("the chunk runs");
        assert!(
            inside,
            "the clear's call restored the mode's cursor before it returned (0x6167f3)"
        );
        assert_eq!(image(&app), point);
    }

    /// The held cursor is the `Item` cursor with the icon in each of its alpha-0 texels (`0x6162c0`).
    #[test]
    fn the_held_icon_shows_only_where_the_item_cursor_is_clear() {
        let frame = [1, 2, 3, 0xFF, 9, 9, 9, 0];
        let icon = [50, 60, 70, 0xFF, 80, 90, 100, 0xFF];
        assert_eq!(
            held_cursor(&frame, &icon),
            [1, 2, 3, 0xFF, 80, 90, 100, 0xFF]
        );
    }

    /// On the install: `Item.blp` is a 32×32 image whose arrow keeps its alpha and whose clear
    /// texels let the icon through; a 64×64 file would come out opaque and hide the icon.
    #[test]
    fn the_item_cursor_is_an_arrow_over_a_clear_field() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let (w, h, rgba) =
            benilla_formats::read_texture_rgba(&mut chain, &cursor_path("Item")).expect("Item.blp");
        assert_eq!((w, h), (32, 32));
        let image = cursor_image(w, h, &rgba);
        let clear = image
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|t| t[3] == 0)
            .count();
        assert!(clear > 0 && clear < 32 * 32, "{clear} clear texels");
        assert_ne!(image[3], 0, "the arrow's tip is the top-left texel");
    }

    /// The insignia kinds draw from the preloaded table; a creature's own cursor name is the one
    /// stem decoded on demand (`0x715f20`).
    #[test]
    fn only_a_named_creature_cursor_decodes_on_demand() {
        for kind in [CursorKind::SkinHorde, CursorKind::SkinAlliance] {
            for unable in [false, true] {
                let stem = WorldCursor { kind, unable }.stem();
                assert!(CURSOR_STEMS.contains(&stem.as_str()), "{stem} preloads");
                assert!(!named_stem(&DisplayedCursor(WorldCursor { kind, unable })));
            }
        }
        // A GameObject's template may name any cursor of the table, lit or refused (`0x70ce68`).
        for (name, kind) in crate::target::CURSOR_TABLE {
            for unable in [false, true] {
                let stem = WorldCursor { kind, unable }.stem();
                assert!(CURSOR_STEMS.contains(&stem.as_str()), "{name}: {stem}");
            }
        }
        let directions = WorldCursor {
            kind: CursorKind::Named("Directions"),
            unable: true,
        };
        assert_eq!(directions.stem(), "UnableDirections");
        assert!(named_stem(&DisplayedCursor(directions)));
        assert_eq!(
            cursor_path("Directions"),
            r"Interface\Cursor\Directions.blp"
        );
    }

    /// The reference parks cursor index 1 before the loading screen goes up.
    #[test]
    fn the_loading_cover_parks_the_plain_arrow_over_every_other_rule() {
        for (over_ui, lua, armed) in [
            (false, "", false),
            (true, "", true),
            (true, "SetCursor(\"CAST_CURSOR\")", true),
            (false, "", true),
        ] {
            assert_eq!(
                frame_covered(SWORD, SWORD, over_ui, lua, armed, true),
                WorldCursor::default(),
                "covered: the arrow wins (over_ui={over_ui}, armed={armed}, lua={lua:?})"
            );
        }
        // Uncovered, the same frame keeps the world's verdict.
        assert_eq!(
            frame_covered(SWORD, SWORD, false, "", false, false),
            SWORD,
            "no cover, no park"
        );
    }

    /// `ResetCursor` restores the base cell: blue over the UI while armed, grey only in the world,
    /// and no item validity verdict.
    #[test]
    fn an_armed_spell_parks_the_base_at_cast_so_the_ui_reads_blue() {
        const GREY: WorldCursor = CAST_GREY;
        const BLUE: WorldCursor = WorldCursor {
            kind: CursorKind::Cast,
            unable: false,
        };
        // In the world an item-only word greys.
        assert_eq!(frame_armed(BLUE, GREY, false, "", true), GREY);
        // Crossing into the UI restores the base.
        assert_eq!(frame_armed(GREY, GREY, true, "", true), BLUE);
        // A bag slot's `ResetCursor()` resolves to the base, whatever the slot holds:
        assert_eq!(frame_armed(GREY, GREY, true, "ResetCursor()", true), BLUE);
        // the blue means a spell is armed, not that the item is a legal target.
        assert_eq!(frame_armed(GREY, GREY, true, "ResetCursor()", true), BLUE);
        // Nothing armed: the base is Point.
        assert_eq!(
            frame_armed(GREY, WorldCursor::default(), true, "ResetCursor()", false),
            WorldCursor::default()
        );
    }

    /// A UI element that writes no cursor does not invent one.
    #[test]
    fn only_the_world_and_framexml_write_the_cursor() {
        // Over the world the classifier's verdict applies.
        assert_eq!(frame(CAST_GREY, SWORD, false, ""), SWORD);
        // Over the UI with nothing armed the base is Point.
        assert_eq!(frame(SWORD, SWORD, true, ""), WorldCursor::default());
        assert_eq!(
            frame(SWORD, SWORD, true, "ResetCursor()"),
            WorldCursor::default()
        );
        // A FrameXML write wins and stays, or the unit-frame lit/grey split would be stamped over.
        let lit = WorldCursor {
            kind: CursorKind::Cast,
            unable: false,
        };
        assert_eq!(
            frame(
                WorldCursor::default(),
                SWORD,
                true,
                "SetCursor(\"CAST_CURSOR\")"
            ),
            lit
        );
        assert_eq!(
            frame(lit, SWORD, true, "SetCursor(\"CAST_ERROR_CURSOR\")"),
            CAST_GREY
        );
    }

    /// Each cursor verb and the world frame's hover signal `CURSOR_UPDATE` in their own step when
    /// the mode moves and not when it stands (`0x616824`, `0x616943`); a listener's own reset
    /// there applies nested.
    #[test]
    fn a_mode_change_fires_cursor_update_and_the_same_mode_does_not() {
        let mut app = App::new();
        app.insert_non_send_resource(benilla_ui::script::UiScript::new().unwrap());
        app.init_resource::<DisplayedCursor>();
        app.init_resource::<CursorRestore>();
        app.init_resource::<crate::spell::SpellTargeting>();
        app.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
        app.insert_resource(crate::ui_host::script::PointerOverUi(false));
        app.insert_resource(WorldCursor::default());
        fn run(app: &mut App, lua: &str) {
            crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.run(lua))
                .expect("a VM")
                .unwrap();
        }
        run(
            &mut app,
            "Updates, Back = 0, false
             local f = CreateFrame('Frame') f:RegisterEvent('CURSOR_UPDATE')
             f:SetScript('OnEvent', function()
                 Updates = Updates + 1
                 if Back then Back = false ResetCursor() end
             end)",
        );
        run(
            &mut app,
            "SetCursor('POINT_CURSOR') ResetCursor() assert(Updates == 0, Updates)
             SetCursor('BUY_CURSOR') assert(Updates == 1, Updates)
             SetCursor('BUY_CURSOR') assert(Updates == 1, Updates)
             ResetCursor() assert(Updates == 2, Updates)
             ResetCursor() assert(Updates == 2, Updates)",
        );

        app.insert_resource(SWORD);
        for _ in 0..2 {
            app.world_mut()
                .run_system_once(write_world_cursor)
                .expect("the world frame writes");
            run(&mut app, "assert(Updates == 3, Updates)");
        }

        run(
            &mut app,
            "Back = true SetCursor('BUY_CURSOR') assert(Updates == 5, Updates)",
        );
        assert_eq!(
            app.world().resource::<DisplayedCursor>().0,
            WorldCursor::default()
        );
    }

    /// Arming a gift wrap locks the paper (`0x6d67fb`), then sets the cast cursor (`0x6d6809`).
    #[test]
    fn a_gift_wrap_arm_signals_the_lock_before_the_cursor() {
        let mut app = App::new();
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        let paper = benilla_ui::script::ContainerSlot {
            item_id: 5042,
            guid: 1,
            ..default()
        };
        script.set_container(
            0,
            Some(benilla_ui::script::ContainerState {
                bag_family: 0,
                name: None,
                num_slots: 16,
                slots: std::collections::HashMap::from([(1, paper)]),
            }),
        );
        app.insert_non_send_resource(script);
        app.init_resource::<DisplayedCursor>();
        app.init_resource::<CursorRestore>();
        let fired = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.run(
                "Fired = '' local f = CreateFrame('Frame')
                 f:RegisterEvent('CURSOR_UPDATE') f:RegisterEvent('ITEM_LOCK_CHANGED')
                 f:RegisterEvent('ITEM_LOCKED')
                 f:SetScript('OnEvent', function(_, event) Fired = Fired .. event .. ' ' end)",
            )
            .unwrap();
            s.arm_gift_wrap(0, 1);
            s.eval::<String>("return Fired").unwrap()
        })
        .expect("a VM");
        assert_eq!(fired, "ITEM_LOCK_CHANGED ITEM_LOCKED CURSOR_UPDATE ");
    }

    /// `ShowContainerSellCursor` bails on the spell-targeting test first, so an armed spell keeps
    /// its cursor.
    #[test]
    fn the_sell_cursor_does_not_paint_over_an_armed_spell() {
        // The gate reads the targeting cursor through the lent view.
        let mut app = App::new();
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script.set_container(
            0,
            Some(benilla_ui::script::ContainerState {
                bag_family: 0,
                name: None,
                num_slots: 16,
                slots: std::collections::HashMap::from([(
                    1,
                    benilla_ui::script::ContainerSlot::default(),
                )]),
            }),
        );
        app.insert_non_send_resource(script);
        app.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
        app.insert_resource(CAST_GREY);
        app.insert_resource(crate::ui_host::script::PointerOverUi(true));
        app.insert_resource(DisplayedCursor(CAST_GREY));
        app.init_resource::<CursorRestore>();
        let mut targeting = crate::spell::SpellTargeting::default();
        targeting.enter(6991, crate::spell::CastCommit::Spell, 0x0010);
        app.insert_resource(targeting);
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.run("ShowContainerSellCursor(0, 1)")
        })
        .expect("a VM")
        .unwrap();
        assert_eq!(
            settle(&mut app),
            WorldCursor {
                kind: CursorKind::Cast,
                unable: false
            },
            "an armed spell suppresses the sell cursor entirely — the armed base shows instead"
        );
    }
}
