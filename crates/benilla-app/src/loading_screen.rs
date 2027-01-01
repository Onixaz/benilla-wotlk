//! The loading screen: the full-screen splash and progress bar over world entry and cross-map
//! teleports. The art resolves `Map.dbc` → `LoadingScreens.dbc` → BLP for every map kind; the bar
//! is two layers, `Loading-BarBorder` and `Loading-BarFill` (Background, Glow and Glass are never
//! drawn in 1.12).
//!
//! Event-raised and readiness-cleared, as in the reference: it rises at the character pick's
//! `Connected` edge and at `SMSG_TRANSFER_PENDING` (the reference's two entries into the raise's
//! tail) and clears on a per-frame readiness poll. The reference's one blocking stretch
//! (`SMSG_NEW_WORLD`'s handler defers its work onto the deadline heap) also suppresses input, which
//! this client builds explicitly ([`input`]).
//!
//! A destination snap only ends a raise's wait ([`LoadingScreen::snap_landed`]). The screen clears
//! when the destination is scene-presentable ([`WorldLoadProgress`]), never on the body reaching
//! the ground.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::collections::HashMap;

use benilla_formats::{
    lit_dots, load_loading_screens, load_taxi_path_nodes, load_taxi_splines,
    load_world_map_continent_catalog, ship_route, DockLegs, LoadingScreenCatalog, ShipRoute,
    TaxiSplines, WorldMapContinentCatalog,
};

use benilla_assets::LockRecover;
use benilla_assets::MapCatalogRes;
use benilla_assets::{AssetSet, WorldAssets};
use benilla_world::terrain_stream::WorldLoadProgress;
use benilla_world::world_map::CurrentMap;

use crate::screen_layer::ScreenLayer;
use crate::ui_pass::{UiQuad, UiQuads, UvRect};

/// The cover's input half: while it is up the client takes no input (a source cut in `PreUpdate`).
pub(crate) mod input;
pub(crate) use input::CoverInput;

// The bar, from the loading screen's descriptor table: entry {cx, cy, halfW, halfH}, rect [cx ±
// halfW·0.5] × [cy ± halfH·0.5], fill right edge left + progress·halfW; Border {0.5, 0.075, 0.600,
// 0.050}, Fill {0.5, 0.075, 0.525, 0.025}. Fractions of the art's area, `cy` measured up from its
// bottom edge.
const BORDER_LEFT: f32 = 0.200; // 0.5 − 0.600·0.5
const BORDER_WIDTH: f32 = 0.600;
const BORDER_BOTTOM: f32 = 0.050; // 0.075 − 0.050·0.5
const BORDER_HEIGHT: f32 = 0.050;
const FILL_LEFT: f32 = 0.2375; // 0.5 − 0.525·0.5
const FILL_BOTTOM: f32 = 0.0625; // 0.075 − 0.025·0.5
const FILL_HEIGHT: f32 = 0.025;
const FILL_MAX_WIDTH: f32 = 0.525; // halfW; fill width = progress · FILL_MAX_WIDTH

/// The loading art is authored 4:3; a row with the wide flag swaps in a 16:10 companion on a display
/// at least 4:3 + 0.001 wide (`0x409f69`). The art's area keeps its aspect, pillarboxed on a wider
/// window and letterboxed on a narrower one, and the bar and tip sit inside it.
const BACKDROP_ASPECT: f32 = 4.0 / 3.0;
const WIDE_BACKDROP_ASPECT: f32 = 1.6;
const WIDE_WINDOW_THRESHOLD: f32 = BACKDROP_ASPECT + 0.001;

/// The art's area at `aspect` in a `window`, centred: pillarboxed on a wider window, letterboxed on
/// a narrower one (`0x40a270`'s viewport).
fn fit_area(window: Vec2, aspect: f32) -> Rect {
    let size = Vec2::new(
        (window.y * aspect).min(window.x),
        (window.x / aspect).min(window.y),
    );
    Rect::from_center_size(window * 0.5, size)
}

/// A rect given as fractions of `area`, `left` and `bottom` measured from its bottom-left, y up.
fn area_rect(area: Rect, left: f32, bottom: f32, width: f32, height: f32) -> Rect {
    let (w, h) = (area.width(), area.height());
    let min = Vec2::new(area.min.x + left * w, area.max.y - (bottom + height) * h);
    Rect::from_corners(min, min + Vec2::new(width * w, height * h))
}

/// The wide art's path: `Wide` before the file name's first `.`, or at the end with none
/// (`0x409fb0`).
fn wide_art_path(path: &str) -> String {
    match path.find('.') {
        Some(dot) => format!("{}Wide{}", &path[..dot], &path[dot..]),
        None => format!("{path}Wide"),
    }
}
/// The ship screen's world map: 4×3 tiles of 256 px over a 1002×668 sheet, the last column and row
/// cropped (`0x407c50`), each `Interface\WorldMap\World\World<n>` (`0x40a160`).
const SHEET_W: f32 = 1002.0;
const SHEET_H: f32 = 668.0;
const SHEET_TILE: f32 = 256.0;
/// The route's sprite sheet: dots from its bottom-left quarter, the departure marker from the
/// top-right, the arrival marker from the top-left (`0x408690`, `0x4089c0`).
const SHIP_ELEMENTS: &str = "Interface\\Glues\\LoadingScreens\\DynamicElements";
/// Half extents in the screen's unit square: a dot ±0.01 × ±0.015, a dock marker ±0.02 × ±0.0265.
const DOT_HALF: Vec2 = Vec2::new(0.01, 0.015);
const DOCK_HALF: Vec2 = Vec2::new(0.02, 0.0265);

/// Consecutive fully resident frames before the clear: debounces the post-teleport frame where
/// `ready` reads 0 against a nonzero `total`.
const CLEAR_AFTER_READY_FRAMES: u32 = 3;
/// Once the screen has been up this long, log which term still blocks the clear, every
/// [`WAIT_LOG_EVERY`] seconds.
const WAIT_LOG_AFTER: f32 = 3.0;
const WAIT_LOG_EVERY: f32 = 2.0;
/// How far (yd) a same-map snap must move the body to count as a load. It clears every combat
/// relocation (charge and intercept 25 yd, blink 20, knockbacks under 30), which also ends in a
/// server teleport and must never black out the screen.
const SNAP_LOAD_MIN_YD: f32 = 100.0;

/// Consecutive covered, in-world frames before the cover is on the glass: renders are serial, so
/// at 3 the two frames before have presented.
const COVER_PRESENT_FRAMES: u32 = 3;

/// Whether the entry cover has reached the glass. The first covered frame is the first whose
/// render can draw the cover, so synchronous work on it freezes character select on screen.
/// Counted in `First` so `PreUpdate` and `Update` readers see the same frame's answer.
#[derive(Resource, Default)]
pub(crate) struct EntryCover {
    /// Consecutive covered+in-world frames; reset the moment either goes false.
    frames: u32,
}

impl EntryCover {
    /// Whether the cover has had enough frames to reach the glass; true when no cover is up, since
    /// a consumer would otherwise wait forever (a capture that boots straight in world).
    pub(crate) fn presented(&self) -> bool {
        self.frames == 0 || self.frames >= COVER_PRESENT_FRAMES
    }

    /// A cover is up and not yet presented: a renderer draws nothing but the cover this frame.
    pub(crate) fn owes_a_present(&self) -> bool {
        self.frames > 0 && self.frames < COVER_PRESENT_FRAMES
    }

    /// A cover is up and the client is in world.
    pub(crate) fn covering(&self) -> bool {
        self.frames > 0
    }

    /// Covered frames so far.
    #[cfg(test)]
    pub(crate) fn frames(&self) -> u32 {
        self.frames
    }
}

impl EntryCover {
    /// One frame's count; the system and the tests both go through this.
    pub(crate) fn tick(&mut self, covered: bool) {
        self.frames = if covered {
            self.frames.saturating_add(1)
        } else {
            0
        };
    }
}

/// `First`: advance or reset the covered-frame count.
fn count_entry_cover(
    screen: Res<LoadingScreen>,
    state: Res<State<crate::char_select::ClientState>>,
    mut cover: ResMut<EntryCover>,
) {
    let in_world = *state.get() == crate::char_select::ClientState::InWorld;
    cover.tick(screen.covering() && in_world);
}

/// The `LoadingScreenID` → BLP path table; [`MapCatalogRes`] maps a map to its `LoadingScreenID`.
#[derive(Resource)]
pub(crate) struct LoadingScreenCatalogRes(LoadingScreenCatalog);

/// What the ship screen is built from; absent when a table or a texture is missing, and every
/// transport raise then draws the plain bar.
#[derive(Resource)]
pub(crate) struct ShipRouteData {
    splines: TaxiSplines,
    legs: DockLegs,
    continents: WorldMapContinentCatalog,
    /// The route's sprite sheet.
    elements: Handle<Image>,
    /// The world map's twelve tiles, 4 across and 3 down.
    tiles: Vec<Handle<Image>>,
}

/// A transport raise's outcome, settled by [`TransferRaise::pick`].
#[derive(Debug)]
enum ShipPick {
    /// The route drew: it replaces the art, tip and bar, and the screen keeps no map.
    Route(ShipRoute),
    /// We ride the named transport but its route did not build: any route on the screen goes, and
    /// the plain screen shows the destination's art.
    Failed,
    /// We ride no transport, or another: the plain screen, any route on it kept.
    NotAboard,
}

/// What a raise means for the tip of the day.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TipEdge {
    /// The glue→world entry: pick the next row and advance the cursor.
    Pick,
    /// Every other raise: this screen carries no tip.
    Clear,
}

/// Loading-screen state machine (event-raised, readiness-cleared).
#[derive(Resource, Default)]
pub(crate) struct LoadingScreen {
    active: bool,
    /// The screen hides the layers under it, as 12340's does from its raise (`0x40a990` clears the
    /// layer's see-through bit) until our create makes it see-through (`0x407ea0`) or drops it
    /// (`0x409550`). Our own cover can stand past that; [`Self::hides_the_ui`] does not.
    opaque: bool,
    /// A raise from an entry edge holds until the destination snap lands, so the old location's
    /// residency cannot clear a screen raised for the new one (at world entry the login vista is
    /// resident well before `SMSG_LOGIN_VERIFY_WORLD`).
    awaiting_snap: bool,
    /// The map this screen's art resolves from, as the reference keeps one, set by every raise;
    /// `None` is its `-1`, no backdrop. Not `CurrentMap`: vmangos can relocate a character inside
    /// `Player::LoadFromDB` (`Player.cpp:15020`), under a live screen. Its writers: the two raises
    /// store a map id, three other sites store `-1`.
    map: Option<u32>,
    /// The reference's texture handle, which latches the art: the draw reads the map id only to
    /// reject `-1`, and skips the resolver while the handle is set. Cleared by [`Self::dismiss`],
    /// never by a raise.
    art: Option<Handle<Image>>,
    /// The art resolved is the wide companion: the area is 16:10, else 4:3. Each resolve sets it
    /// (`0x409f5c` clears it before the pick); a screen with no art keeps the last one's.
    wide: bool,
    /// Plain black cover with no art or bar, for the world→glue cut; dropped once the state leaves
    /// `InWorld`.
    blackout: bool,
    /// Consecutive presentable frames while active ([`CLEAR_AFTER_READY_FRAMES`]).
    ready_frames: u32,
    /// Bar fill, 0..1, monotonic within a load: the raw residency ratio dips as the view moves.
    displayed: f32,
    /// The in-game UI load this screen covers, at a world entry or a `/reload`: its part of the
    /// bar.
    entry_ui: Option<EntryUiBar>,
    /// Decoded backdrop art by BLP path.
    art_cache: HashMap<String, Handle<Image>>,
    /// Which tip the next raise carries, taken by [`crate::game_tip::drive_game_tip`].
    pub(crate) tip_edge: Option<TipEdge>,

    /// `Time::elapsed_secs` at the last raise and at the last wait log line.
    active_since: f32,
    last_wait_log: f32,
    /// The avatar's position last frame, to measure a snap (applied in `Input`, a stage earlier).
    last_pos: Option<Vec3>,

    /// The ship route drawn in place of the art, tip and bar (`0x409010`). Only the dismiss and a
    /// failed route clear it: a plain raise onto a live screen keeps it, as the reference's does.
    ship: Option<ShipRoute>,
}

impl LoadingScreen {
    /// Whether the opaque cover is up; the world camera renders under it, never behind the glue.
    pub(crate) fn covering(&self) -> bool {
        self.active
    }

    /// Whether the screen takes the UI's layer out of the paint (`0x4a88b7`): no `OnUpdate`, no
    /// animation group and no world update runs under it.
    pub(crate) fn hides_the_ui(&self) -> bool {
        self.active && self.opaque
    }

    /// The screen stops hiding the UI: our player's init makes it see-through on a transport
    /// (`0x6e81c9`) or drops it (`0x6e81d3`), and so do the other steps that drop 12340's while
    /// ours waits for the scene.
    pub(crate) fn see_through(&mut self) {
        self.opaque = false;
    }

    /// The load behind the cover is in: where 12340's blocking load has returned, and its screen
    /// still stands until our player's init drops it (`0x6e81d3`) or a cinematic's begin does.
    pub(crate) fn loaded(&self) -> bool {
        self.active && self.ready_frames >= CLEAR_AFTER_READY_FRAMES
    }

    /// One more ready frame; the screen drops on its own once enough are in, unless a started
    /// cinematic holds it: the init skips its disable for one (`0x6e81b8`). Returns whether it dropped.
    fn count_ready(&mut self, held: bool) -> bool {
        self.ready_frames = self.ready_frames.saturating_add(1);
        if held || self.ready_frames < CLEAR_AFTER_READY_FRAMES {
            return false;
        }
        self.dismiss();
        true
    }

    /// The cinematic's begin takes the screen down at full black, ahead of `CINEMATIC_START`
    /// (`0x527fe0`, `0x527fec`): once per run, so a screen raised later in the flight stands.
    fn drop_for_cinematic(&mut self, run: Option<u64>, seen: &mut Option<u64>) {
        if run.is_some() && run != *seen && self.active {
            self.dismiss();
            info!("loading screen: cleared (cinematic begin)");
        }
        *seen = run;
    }

    /// A cover whose load is in, for tests.
    #[cfg(test)]
    pub(crate) fn test_loaded() -> Self {
        Self {
            active: true,
            opaque: true,
            ready_frames: CLEAR_AFTER_READY_FRAMES,
            ..Self::default()
        }
    }

    /// An active cover, for tests.
    #[cfg(test)]
    pub(crate) fn test_covering() -> Self {
        Self {
            active: true,
            opaque: true,
            ..Self::default()
        }
    }

    /// Take the pending raise's tip edge; read once, by [`crate::game_tip::drive_game_tip`].
    pub(crate) fn take_tip_edge(&mut self) -> Option<TipEdge> {
        self.tip_edge.take()
    }

    /// Raise the screen for a fresh load, its art latched to `map` for its life (a caller with no
    /// announced destination passes the current map). Only an edge that reaches the reference's
    /// transition entries calls this, never a snap ([`Self::snap_landed`]).
    fn raise(&mut self, reason: &str, awaiting_snap: bool, map: Option<u32>, now: f32) {
        self.active = true;
        self.opaque = true;
        self.blackout = false;
        self.awaiting_snap = awaiting_snap;
        self.map = map;
        self.ready_frames = 0;
        self.displayed = 0.0; // restart the fill for the new load
        self.entry_ui = None;
        self.active_since = now;
        self.last_wait_log = now;
        info!("loading screen: up ({reason}, map {map:?})");
    }

    /// `SMSG_CHANGEPLAYER_DIFFICULTY_RESULT` 6 (`0x52c57b`): up over the current map, held until
    /// [`Self::release_difficulty_change`].
    pub(crate) fn raise_for_difficulty_change(&mut self, map: Option<u32>, now: f32) {
        self.raise("difficulty change", true, map, now);
    }

    /// `ReloadUI()`'s plain raise over the current map (`0x52b02a` -> `0x40ab70`), with no snap
    /// to wait for: its UI load fills the whole bar, and the screen clears once it ends.
    pub(crate) fn raise_for_reload(&mut self, map: Option<u32>, now: f32) {
        self.raise("ReloadUI", false, map, now);
        self.entry_ui = Some(EntryUiBar::new(1.0));
    }

    /// The map the art resolves from, for tests.
    #[cfg(test)]
    pub(crate) fn map(&self) -> Option<u32> {
        self.map
    }

    /// Result 9's hide (`0x52c58d`): the hold ends, and the screen clears once the world under the
    /// body is ready, as every clear here does.
    pub(crate) fn release_difficulty_change(&mut self) {
        self.snap_landed(None);
        self.see_through();
    }

    /// `SMSG_TRANSFER_ABORTED`'s drop (`0x403910` -> `0x409550`): no snap will come, and the
    /// resident old world clears the screen.
    pub(crate) fn transfer_aborted(&mut self) {
        self.snap_landed(None);
        self.see_through();
    }

    /// The destination snap (`SMSG_NEW_WORLD` or `SMSG_LOGIN_VERIFY_WORLD`) landed: it ends the
    /// raise's wait and nothing else, not the art, the tip or the bar. The reference's handlers
    /// never touch the screen: the raise has three call sites, all inside the loading screen's own
    /// code. `map` is `None` for a same-map teleport ack.
    fn snap_landed(&mut self, map: Option<u32>) {
        if let (Some(raised), Some(dest)) = (self.map, map) {
            if raised != dest {
                info!("loading screen: snap landed on map {dest} — raised for map {raised}, art holds");
            }
        }
        self.awaiting_snap = false;
    }

    /// A far snap: a screen already up is this snap's own, so the snap only ends its wait. Returns
    /// `true` when no screen is up and the caller should raise one, our backstop for a port with no
    /// announcing edge (the reference's blocking world load needs none).
    #[must_use]
    fn far_snap(&mut self, map: u32) -> bool {
        if !self.active {
            return true;
        }
        self.snap_landed(Some(map));
        false
    }

    /// The dismiss, the only place a tip clears: the tip's only writers in the reference are the
    /// world entry's setter and this.
    fn dismiss(&mut self) {
        self.active = false;
        self.opaque = false;
        self.blackout = false;
        self.tip_edge = Some(TipEdge::Clear);
        // The reference clears the texture handle here: the next screen resolves its own art.
        self.art = None;
        // And the route (`0x409550` → `0x4094e0`).
        self.set_ship(None);
    }

    fn set_ship(&mut self, ship: Option<ShipRoute>) {
        self.ship = ship;
    }

    /// A ridden transport's leg change on this map (`0x40ae30`): up with no snap to wait for,
    /// showing the leg just left. A failed route clears any route and keeps the screen's last map,
    /// as the reference leaves its map id alone here.
    fn raise_for_ship_leg(&mut self, route: Option<ShipRoute>, now: f32) {
        let map = if route.is_some() { None } else { self.map };
        self.raise("ship leg", false, map, now);
        self.set_ship(route);
    }

    /// `SMSG_TRANSFER_PENDING`'s raise (`0x401480`): plain when no transport rides along
    /// (`0x40ab70`), else the transport raise (`0x40ad50`), which keeps no map once its route draws.
    fn raise_for_transfer(&mut self, map: u32, pick: ShipPick, now: f32) {
        match pick {
            ShipPick::Route(route) => {
                // No art resolves, so the area keeps the last screen's aspect, as the reference
                // keeps its wide flag.
                self.raise("transfer pending, ship route", true, None, now);
                self.set_ship(Some(route));
            }
            ShipPick::Failed => {
                self.raise("transfer pending", true, Some(map), now);
                self.set_ship(None);
            }
            ShipPick::NotAboard => self.raise("transfer pending", true, Some(map), now),
        }
    }
}

/// The bar's two textures, `Loading-BarBorder` and `Loading-BarFill`; absent when the border does
/// not load, and the screen is then its black alone.
#[derive(Resource)]
pub(crate) struct LoadingBar {
    border: Handle<Image>,
    fill: Handle<Image>,
}

pub(crate) struct LoadingScreenPlugin;

/// The loading screen's layer (z 9.0, `0x40aa83`): its edges and state, the tip's, then its paint
/// (`0x40a270`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LoadingCoverLayer;

impl Plugin for LoadingScreenPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LoadingScreen>()
            .init_resource::<EntryCover>()
            // In `First`, ahead of every consumer in `PreUpdate` and `Update`.
            .add_systems(First, count_entry_cover)
            .add_systems(Startup, setup_loading_screen.after(AssetSet::Open))
            // The loading screen's layer (z 9.0, `0x40aa83`), after the UI's and before the fading
            // screen's (z 10.0, `0x5ed53e`): a teleport snaps in the movement idle and the streamer
            // refocuses in the world update, so the cover lands on the same frame, never a flash.
            .add_systems(
                PostUpdate,
                (
                    follow_ship_leg,
                    drive_loading_screen,
                    paint_loading_screen.in_set(crate::screen_layer::LayerPaints),
                )
                    .chain()
                    .in_set(LoadingCoverLayer),
            );
        // The cover's input rule, registered here so the two cannot be registered apart.
        input::build(app);
    }
}

/// Startup: load the LoadingScreens catalog, the bar textures and the ship screen's tables.
fn setup_loading_screen(
    mut commands: Commands,
    world_assets: Option<ResMut<WorldAssets>>,
    mut images: ResMut<Assets<Image>>,
) {
    // `covering()` consumers act as covered while the screen is active, so missing art must still
    // leave a black cover: the paint draws its black with no texture at all.
    let Some(mut assets) = world_assets else {
        return;
    };

    // Catalog (LoadingScreenID → BLP path).
    match load_loading_screens(&mut assets.chain.lock_recover()) {
        Ok(c) => {
            info!("LoadingScreens.dbc: {} screens catalogued", c.len());
            commands.insert_resource(LoadingScreenCatalogRes(c));
        }
        Err(e) => {
            error!("LoadingScreens.dbc unavailable — plain black cover, no art: {e:#}");
            return;
        }
    }

    // The bar's two layers, as sRGB clamp sprites.
    let mut tex = |path: &str| assets.sprite_texture(path, &mut images);
    let Some(border) = tex("Interface\\Glues\\LoadingBar\\Loading-BarBorder.blp") else {
        error!("loading bar textures missing — plain black cover, no art");
        return;
    };
    let fill = tex("Interface\\Glues\\LoadingBar\\Loading-BarFill.blp").unwrap_or_default();
    commands.insert_resource(LoadingBar { border, fill });
    if let Some(data) = load_ship_route_data(&mut assets, &mut images) {
        commands.insert_resource(data);
    }
}

/// The ship screen's tables and textures, the world map tiles with their pixel sizes. The
/// reference loads the textures each time a route draws (`0x40a160`); they are the same files, so
/// they load once here. Any miss leaves no ship screen: the reference then draws its plain bar.
fn load_ship_route_data(
    assets: &mut WorldAssets,
    images: &mut Assets<Image>,
) -> Option<ShipRouteData> {
    let tables = {
        let mut chain = assets.chain.lock_recover();
        let splines = load_taxi_splines(&mut chain);
        let nodes = load_taxi_path_nodes(&mut chain);
        let continents = load_world_map_continent_catalog(&mut chain);
        (splines, nodes, continents)
    };
    let (splines, legs, continents) = match tables {
        (Ok(s), Ok(n), Ok(c)) => (s, DockLegs::build(&n), c),
        (s, n, c) => {
            let why = [s.err(), n.err(), c.err()]
                .into_iter()
                .flatten()
                .map(|e| format!("{e:#}"))
                .collect::<Vec<_>>()
                .join("; ");
            warn!("ship loading screen unavailable, transports show the plain bar: {why}");
            return None;
        }
    };
    let mut sized = |path: &str| assets.sprite_texture(path, images);
    let Some(elements) = sized(SHIP_ELEMENTS) else {
        warn!("ship loading screen unavailable: {SHIP_ELEMENTS} missing");
        return None;
    };
    let mut tiles = Vec::with_capacity(12);
    for i in 1..=12 {
        let path = format!("Interface\\WorldMap\\World\\World{i}");
        let Some(tile) = sized(&path) else {
            warn!("ship loading screen unavailable: {path} missing");
            return None;
        };
        tiles.push(tile);
    }
    info!(
        "ship loading screen: {} route rows, world map sheet loaded",
        splines.len()
    );
    Some(ShipRouteData {
        splines,
        legs,
        continents,
        elements,
        tiles,
    })
}

/// The world map sheet, 4 tiles across and 3 down from the top-left, stretched over the area
/// (`0x407c50`): a tile spans 256 px of the 1002×668 sheet, cut at its right and bottom edges,
/// and shows the matching corner of its texture.
fn sheet_tile_quads(area: Rect, tiles: &[Handle<Image>], out: &mut Vec<UiQuad>) {
    for (i, image) in tiles.iter().enumerate() {
        let (row, col) = ((i / 4) as f32, (i % 4) as f32);
        let (left, top) = (col * SHEET_TILE, row * SHEET_TILE);
        let width = (left + SHEET_TILE).min(SHEET_W) - left;
        let height = (top + SHEET_TILE).min(SHEET_H) - top;
        let min = area.min + area.size() * Vec2::new(left / SHEET_W, top / SHEET_H);
        let max = min + area.size() * Vec2::new(width / SHEET_W, height / SHEET_H);
        out.push(UiQuad {
            rect: Rect::from_corners(min, max),
            texture: Some(image.clone()),
            uv: UvRect::from_tex_coords([0.0, width / SHEET_TILE, 0.0, height / SHEET_TILE]),
            ..default()
        });
    }
}

/// What `SMSG_TRANSFER_PENDING`'s raise reads, in its handler.
#[derive(SystemParam)]
pub(crate) struct TransferRaise<'w, 's> {
    screen: Option<ResMut<'w, LoadingScreen>>,
    data: Option<Res<'w, ShipRouteData>>,
    player: Option<Res<'w, crate::player::Player>>,
    objects: Query<
        'w,
        's,
        (
            &'static crate::net::Guid,
            Option<&'static crate::net::ObjectStore>,
        ),
    >,
    templates: Option<Res<'w, crate::go_templates::GameObjectTemplates>>,
    // Real time: a load's long frames count in full, whatever the paced clock does.
    time: Option<Res<'w, Time<Real>>>,
}

impl TransferRaise<'_, '_> {
    /// `SMSG_TRANSFER_PENDING`: cover now, before the server unloads us, as both arms of the
    /// handler do (`0x4014ef`, `0x401509`), so this pass's paint already leaves the UI out.
    pub(crate) fn raise(&mut self, info: crate::net::PendingTransferInfo) {
        let pick = self.pick(info);
        let now = self.time.as_deref().map_or(0.0, Time::elapsed_secs);
        if let Some(screen) = self.screen.as_mut() {
            screen.raise_for_transfer(info.map_id, pick, now);
        }
    }

    /// `SMSG_TRANSFER_ABORTED`.
    pub(crate) fn abort(&mut self) {
        if let Some(screen) = self.screen.as_mut() {
            screen.transfer_aborted();
        }
    }

    /// Settle a transport raise (`0x40ad50`): it draws the route when we ride the transport the
    /// packet names and the route builds, from the leg that departs the map the packet says we
    /// leave.
    fn pick(&self, info: crate::net::PendingTransferInfo) -> ShipPick {
        // No entry, or no map after it, is the plain raise (`0x401480`).
        let (Some(entry), Some(from_map)) = (info.transport_entry, info.transport_map) else {
            return ShipPick::NotAboard;
        };
        if entry == 0 || from_map == u32::MAX {
            return ShipPick::NotAboard;
        }
        let aboard = self
            .player
            .as_ref()
            .and_then(|p| p.ride_entity())
            .and_then(|deck| self.objects.get(deck).ok())
            .filter(|(_, store)| store.and_then(|s| s.0.object_entry()) == Some(entry));
        let pick = match aboard {
            None => ShipPick::NotAboard,
            Some((guid, _)) => {
                // A type-15 template's path is its `data0` (property 35); any other type has none.
                let path = self
                    .templates
                    .as_ref()
                    .and_then(|t| t.get(guid.0))
                    .and_then(|t| t.mo_transport)
                    .map(|mo| mo.taxi_path_id);
                let route = path.zip(self.data.as_ref()).and_then(|(path, d)| {
                    let leg = d.legs.leg_departing(path, from_map).unwrap_or(u32::MAX);
                    ship_route(&d.splines, &d.legs, &d.continents, path, leg)
                });
                match route {
                    Some(route) => ShipPick::Route(route),
                    None => ShipPick::Failed,
                }
            }
        };
        info!("loading screen: transport {entry} leaving map {from_map} → {pick:?}");
        pick
    }
}

/// The glue world entry's raise over the roster's map, in its call (`0x4d9ecd`): up before the UI
/// loads behind it and the login goes, held across the server's character load. The tip rides this
/// raise alone: the reference's setter has one caller, in the same call.
pub(crate) fn raise_for_entry(world: &mut World) {
    let map = world
        .get_resource::<crate::char_select::Roster>()
        .and_then(|r| r.pending_map());
    let now = world
        .get_resource::<Time<Real>>()
        .map_or(0.0, |t| t.elapsed_secs());
    if let Some(mut screen) = world.get_resource_mut::<LoadingScreen>() {
        screen.raise("world entry", true, map, now);
        screen.entry_ui = Some(EntryUiBar::new(ENTRY_UI_SHARE));
        screen.tip_edge = Some(TipEdge::Pick);
    }
}

/// Our player's init drops the screen, or makes it see-through aboard a transport, unless it
/// started a cinematic, whose begin drops it (`0x6e81b8`-`0x6e81d3`, `0x527fe0`).
pub(crate) fn see_through_at_create(world: &mut World) {
    let held = world
        .get_resource::<crate::cinematic::Cinematic>()
        .is_some_and(|c| c.holds_loading_screen());
    if held {
        return;
    }
    if let Some(mut screen) = world.get_resource_mut::<LoadingScreen>() {
        screen.see_through();
    }
}

/// The camera target's transport's leg, last seen on this map, and the transport.
#[derive(Default)]
struct SeenShipLeg(Option<(Entity, u32)>);

/// A type-15 that changes leg on the current map with the camera's target aboard raises the screen
/// over the leg it left (`0x7134a0` → `0x40ae30`; the passenger test is `0x7132e0`'s, against the
/// camera's `+0x88` target, our [`crate::net::Embodied`]): Undercity to Grom'gol's mid-route
/// teleport and its wrap. The leg only updates while the transport samples this map.
///
/// Deviation: the reference stays silent until the transport's model has loaded (its first
/// sequence set); here the first sight of the transport with the target aboard, after boarding or a
/// worldport (whose re-create is a new object there), only records the leg.
#[allow(clippy::type_complexity)]
fn follow_ship_leg(
    player: Option<Res<crate::player::Player>>,
    embodied: Query<
        (
            Has<crate::net::SelfPlayer>,
            Option<&crate::transport::TransportRider>,
        ),
        With<crate::net::Embodied>,
    >,
    index: Res<crate::net::GuidIndex>,
    current_map: Option<Res<CurrentMap>>,
    transports: Query<(
        &crate::net::Guid,
        &crate::transport::Transport,
        &crate::transport::TransportAnchor,
    )>,
    mut worldports: MessageReader<crate::net::WorldportMessage>,
    templates: Res<crate::go_templates::GameObjectTemplates>,
    data: Option<Res<ShipRouteData>>,
    time: Res<Time<Real>>,
    mut seen: Local<SeenShipLeg>,
    mut screen: ResMut<LoadingScreen>,
) {
    if worldports.read().count() > 0 {
        seen.0 = None;
    }
    let (Some(player), Some(current_map)) = (player, current_map) else {
        return;
    };
    // Our own body's ride is the player's; a possessed unit's is its rider tail.
    let ride = match embodied.single() {
        Ok((true, _)) => player.ride_entity(),
        Ok((false, Some(rider))) => index.0.get(&rider.transport_guid).copied(),
        _ => None,
    };
    let Some((deck, (guid, transport, anchor))) =
        ride.and_then(|deck| transports.get(deck).ok().map(|t| (deck, t)))
    else {
        seen.0 = None;
        return;
    };
    let Some(leg) = transport.ship_leg_at(anchor) else {
        return;
    };
    if transport.sample_at(anchor, current_map.0).map != current_map.0 {
        return;
    }
    let previous = match seen.0 {
        Some((entity, previous)) if entity == deck => previous,
        _ => {
            seen.0 = Some((deck, leg));
            return;
        }
    };
    if previous == leg {
        return;
    }
    seen.0 = Some((deck, leg));
    let route = templates
        .get(guid.0)
        .and_then(|t| t.mo_transport)
        .zip(data.as_ref())
        .and_then(|(mo, d)| {
            ship_route(
                &d.splines,
                &d.legs,
                &d.continents,
                mo.taxi_path_id,
                previous,
            )
        });
    info!(
        "loading screen: transport {:#x} left leg {previous} for {leg} → route {}",
        guid.0,
        route.is_some()
    );
    screen.raise_for_ship_leg(route, time.elapsed_secs());
}

/// The route over the sheet (`0x408e10`): the dots up to the load's progress, then the two dock
/// markers on top, each a quarter of the route's sprite sheet centred on its point.
fn route_quads(
    area: Rect,
    route: &ShipRoute,
    displayed: f32,
    sheet: &Handle<Image>,
    out: &mut Vec<UiQuad>,
) {
    // A quarter of the sheet by its top-left UV, v down the image.
    let quarter = |u0: f32, v0: f32| UvRect::from_tex_coords([u0, u0 + 0.5, v0, v0 + 0.5]);
    let sprite = |at: [f32; 2], half: Vec2, uv: UvRect| {
        let c = Vec2::new(at[0], at[1]);
        UiQuad {
            rect: area_rect(area, c.x - half.x, c.y - half.y, 2.0 * half.x, 2.0 * half.y),
            texture: Some(sheet.clone()),
            uv,
            ..default()
        }
    };
    let lit = lit_dots(route.dots.len(), displayed);
    out.extend(
        route.dots[..lit.min(route.dots.len())]
            .iter()
            .map(|&at| sprite(at, DOT_HALF, quarter(0.0, 0.5))),
    );
    out.push(sprite(route.departure, DOCK_HALF, quarter(0.5, 0.0)));
    out.push(sprite(route.arrival, DOCK_HALF, quarter(0.0, 0.0)));
}

/// The bar's part a world entry's UI load fills, the rest being the world's residency: a world
/// entry raises the screen with its halving flag set (`0x4d9ecd`), so the fill takes half the UI
/// load's value (`0x4079d0`, `0.5` at `0x9e2ec4`).
const ENTRY_UI_SHARE: f32 = 0.5;

/// The in-game UI load under the screen: the share of its files run.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct EntryUiBar {
    /// The bar's part the load fills: [`ENTRY_UI_SHARE`] at a world entry, all of it at a
    /// `/reload`, which raises the screen with the flag clear (`0x52b027`), so the fill is the
    /// load's value alone.
    share: f32,
    fraction: f32,
    /// The load's latch was seen: its end, the latch's going, fills this part.
    armed: bool,
}

impl EntryUiBar {
    fn new(share: f32) -> Self {
        Self {
            share,
            ..Self::default()
        }
    }

    /// This frame's reading: the latch up with the load's progress, or the latch gone after it
    /// was seen, which is the load's end. Before the latch is armed nothing has run.
    fn track(&mut self, pending: bool, progress: Option<f32>) {
        if pending {
            self.armed = true;
            if let Some(p) = progress {
                self.fraction = self.fraction.max(p.clamp(0.0, 1.0));
            }
        } else if self.armed {
            self.fraction = 1.0;
        }
    }
}

/// Per frame: observe the lifecycle edges, run the raise and clear rules, resolve the backdrop and
/// set the bar.
#[allow(clippy::type_complexity)]
pub(crate) fn drive_loading_screen(
    mut screen: ResMut<LoadingScreen>,
    // Bundled to stay under Bevy's 16-parameter ceiling.
    stream: (
        Res<WorldLoadProgress>,
        Res<benilla_world::terrain_stream::ViewFocus>,
    ),
    context: (
        Option<Res<CurrentMap>>,
        Query<&Window, With<bevy::window::PrimaryWindow>>,
        Option<Res<crate::cinematic::Cinematic>>,
        Local<Option<u64>>,
    ),
    maps: Option<Res<MapCatalogRes>>,
    screens: Option<Res<LoadingScreenCatalogRes>>,
    mut assets: Option<ResMut<WorldAssets>>,
    mut images: ResMut<Assets<Image>>,
    player: Option<Res<crate::player::Player>>,
    // Real time: a load's long frames count in full, whatever the paced clock does.
    time: Res<Time<Real>>,
    // The cover holds until the warm pass has compiled its pipelines.
    warm: Res<crate::pipe_warm::WarmPass>,
    // The world-entry UI load runs behind this cover; the reference's reveal always has the UI up.
    // Its progress fills the bar's first part, and a `/reload`'s the whole bar.
    entry_ui: (
        Option<Res<crate::ui_script::PendingEntryUiLoad>>,
        Option<Res<crate::game_loop::UiInitInFlight>>,
        Option<Res<crate::ui_script::UiLoadProgress>>,
    ),
    edges: (
        Res<State<crate::char_select::ClientState>>,
        MessageReader<crate::net::WorldportMessage>,
        MessageReader<crate::net::TeleportMessage>,
        MessageReader<crate::net::LoggedOutMessage>,
        MessageReader<crate::net::DisconnectedMessage>,
        MessageReader<crate::net::CharacterLoginFailedMessage>,
    ),
) {
    let (state, mut worldports, mut teleports, mut logouts, mut lost, mut refusals) = edges;
    let (progress, focus) = (&stream.0, &stream.1);
    let (entry_ui_pending, ui_in_flight, entry_ui_progress) = entry_ui;
    let ui_loading = entry_ui_pending.is_some() || ui_in_flight.is_some();
    let now = time.elapsed_secs();
    let (current_map, window, cinematic, mut begun) = context;
    // A started cinematic's fade owns the drop (`0x6e81b8`); its begin drops the screen once per
    // run, at full black (`0x527fe0`).
    let held = cinematic
        .as_deref()
        .is_some_and(|c| c.holds_loading_screen());
    let run = cinematic.as_deref().and_then(|c| c.begun_run());
    if run != *begun {
        screen.drop_for_cinematic(run, &mut begun);
    }
    let map_id = current_map.as_ref().map(|m| m.0);
    // The physics hold releases on the same residency signal, so the body's world is live first.
    let player_settling = player.as_ref().is_some_and(|p| p.settling);

    // --- The edges. ---
    // A snap never re-raises a live screen ([`LoadingScreen::far_snap`]).
    for w in worldports.read() {
        if screen.far_snap(w.map_id) {
            screen.raise("worldport", false, Some(w.map_id), now);
            // 12340 raises none here, so ours hides nothing.
            screen.see_through();
        }
    }
    // A same-map teleport ends any awaited snap; whether it needs a screen is decided below.
    let teleported = teleports.read().next().is_some();
    if teleported {
        screen.snap_landed(None);
    }
    // Logout, a lost session or a refused login: `CharSelect` applies next frame, so cover the torn
    // down world with black (the reference's world→glue cut), and disarm a snap that will not come.
    let session_over = lost.read().any(|m| m.session_over);
    let refused = refusals.read().next().is_some();
    if logouts.read().next().is_some() || session_over || refused {
        screen.active = true;
        screen.see_through();
        screen.blackout = true;
        screen.awaiting_snap = false;
        screen.ready_frames = 0;
        info!(
            "loading screen: blackout ({})",
            if session_over {
                "session lost"
            } else if refused {
                "character login refused"
            } else {
                "logout"
            }
        );
    }
    if screen.blackout && *state.get() != crate::char_select::ClientState::InWorld {
        // The glue is up (it renders above this root); the cover's job is done.
        screen.dismiss();
    }

    // --- Backstop: the ground under the focus is not resident and nothing raised us. In world
    // only, since behind the glue nothing loads; and only while the focus is the body, since in a
    // cinematic or free-fly residency describes the camera's tile. ---
    if !screen.active
        && !progress.focus_resident
        && focus.follows_body()
        && *state.get() == crate::char_select::ClientState::InWorld
    {
        // Same map by construction: the ground under the body.
        screen.raise("focus not resident", false, map_id, now);
    }

    // --- At a snap, the same test against the clear's own predicate: a teleport inside the keep
    // band lands on resident terrain while the destination's buildings may still be arriving. ---
    let body = player.as_ref().map(|p| p.pos);
    let relocated = match (teleported, screen.last_pos, body) {
        (true, Some(was), Some(now_pos)) => was.distance(now_pos) >= SNAP_LOAD_MIN_YD,
        // No previous position (the entry frame): treat it as a relocation.
        (true, _, _) => true,
        _ => false,
    };
    screen.last_pos = body;
    if relocated
        && !screen.active
        && *state.get() == crate::char_select::ClientState::InWorld
        && !(progress.is_ready() && progress.presentable())
    {
        screen.raise("teleport, destination not presentable", false, map_id, now);
    }

    // --- Clear, sustained a few frames. ---
    if screen.active {
        if progress.is_ready()
            && progress.presentable()
            && !screen.awaiting_snap
            && !player_settling
            && warm.satisfied()
            && !ui_loading
        {
            if screen.count_ready(held) {
                info!(
                    "loading screen: cleared ({}/{} resident, {:.1}s)",
                    progress.ready,
                    progress.total,
                    now - screen.active_since
                );
            }
        } else {
            screen.ready_frames = 0;
            if now - screen.active_since > WAIT_LOG_AFTER
                && now - screen.last_wait_log >= WAIT_LOG_EVERY
            {
                screen.last_wait_log = now;
                info!(
                    "loading screen: waiting {:.1}s — {}/{} resident, {} placements pending, \
                     {} grounds pending, {} merges pending, awaiting_snap={}, settling={}, \
                     warm={}, ui_pending={}",
                    now - screen.active_since,
                    progress.ready,
                    progress.total,
                    progress.placements_pending,
                    progress.facets_pending,
                    progress.merge_pending,
                    screen.awaiting_snap,
                    player_settling,
                    warm.satisfied(),
                    ui_loading,
                );
            }
        }
    }

    if screen.active && !screen.blackout {
        resolve_art(
            &mut screen,
            &window,
            (maps.as_deref(), screens.as_deref()),
            &mut assets,
            &mut images,
        );
        // The bar: the UI load first, as the reference's TOC loader reports each file to it
        // (`0x814340` -> `0x40af90`); then residency, once the load is done and the snap has
        // landed (until then residency is still the old place's).
        let (ui_share, ui_done) = match screen.entry_ui.as_mut() {
            Some(bar) => {
                bar.track(ui_loading, entry_ui_progress.map(|p| p.0));
                let (share, done) = (bar.share, bar.fraction >= 1.0);
                let fill = bar.fraction * share;
                screen.displayed = screen.displayed.max(fill);
                (share, done)
            }
            None => (0.0, true),
        };
        if !screen.awaiting_snap && ui_done {
            let fill = ui_share + (1.0 - ui_share) * progress.fraction();
            screen.displayed = screen.displayed.max(fill);
        }
    }
}

/// The backdrop art, the reference's gate: the map id is read once per screen to resolve the
/// texture, so a raise onto a live screen repaints nothing.
fn resolve_art(
    screen: &mut LoadingScreen,
    window: &Query<&Window, With<bevy::window::PrimaryWindow>>,
    (maps, screens): (Option<&MapCatalogRes>, Option<&LoadingScreenCatalogRes>),
    assets: &mut Option<ResMut<WorldAssets>>,
    images: &mut Assets<Image>,
) {
    if screen.art.is_some() {
        return;
    }
    let (Some(map_id), Some(maps), Some(screens), Some(assets)) =
        (screen.map, maps, screens, assets.as_mut())
    else {
        return;
    };
    let row = maps
        .0
        .loading_screen_id(map_id)
        .and_then(|id| screens.0.row(id));
    let wide_window = window
        .single()
        .is_ok_and(|w| w.width() / w.height() >= WIDE_WINDOW_THRESHOLD);
    // The wide art first when the row and the window ask for it, then the normal art.
    let mut candidates = Vec::new();
    if let Some((base, has_wide)) = row {
        if has_wide && wide_window {
            candidates.push((wide_art_path(base), true));
        }
        candidates.push((base.to_string(), false));
    }
    let found = candidates.into_iter().find_map(|(path, is_wide)| {
        let handle = match screen.art_cache.get(&path) {
            Some(h) => Some(h.clone()),
            None => assets.sprite_texture(&path, images).inspect(|h| {
                screen.art_cache.insert(path.clone(), h.clone());
            }),
        }?;
        Some((handle, is_wide))
    });
    match found {
        Some((handle, wide)) => {
            // Each load starts at 4:3 (`0x409f5c` clears the wide flag before the pick).
            screen.wide = wide;
            screen.art = Some(handle);
            info!("loading screen: backdrop for map {map_id} resolved (wide={wide})");
        }
        // No retry: the reference writes `-1` into the map id and the draw returns on it.
        None => {
            screen.wide = false;
            warn!("loading screen: no backdrop for map {map_id} — plain black this load");
            screen.map = None;
        }
    }
}

/// The loading screen's paint (`0x40a270`), in its layer (z 9.0, `0x40aa83`), the frame its state
/// is set: the screen cleared black, then in the art's area the route over the world map
/// (`0x409010`), or else the art, the tip and the bar's fill and border.
#[allow(clippy::too_many_arguments)] // one paint's full input set
pub(crate) fn paint_loading_screen(
    screen: Res<LoadingScreen>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    bar: Option<Res<LoadingBar>>,
    ship: Option<Res<ShipRouteData>>,
    mut tips: ResMut<crate::game_tip::GameTips>,
    atlas: Option<Res<crate::ui_text::UiFontAtlas>>,
    mut quads: ResMut<UiQuads>,
) {
    let (true, Some(window)) = (screen.active, crate::screen_layer::window_size(&windows)) else {
        return;
    };
    let start = quads.overlays.len();
    let out = &mut quads.overlays;
    // The clear to black (`0x40a35c`), under the whole layer.
    out.push(UiQuad {
        rect: Rect::from_corners(Vec2::ZERO, window),
        color: [0.0, 0.0, 0.0, 1.0],
        ..default()
    });
    if !screen.blackout {
        let aspect = if screen.wide {
            WIDE_BACKDROP_ASPECT
        } else {
            BACKDROP_ASPECT
        };
        let area = fit_area(window, aspect);
        match (screen.ship.as_ref(), ship.as_deref()) {
            // The route, when one drew, replaces the art, tip and bar (`0x40a270` → `0x409010`).
            (Some(route), Some(data)) => {
                sheet_tile_quads(area, &data.tiles, out);
                route_quads(area, route, screen.displayed, &data.elements, out);
            }
            _ => {
                // The art (`0x4085a0`), or black: a null handle draws no quad. The tip draws only
                // with the resolved art (`0x4085a3`-`0x4085b2`), laid out in window space and
                // clipped to the art area (`0x40867f`); the bar draws either way.
                if let Some(art) = &screen.art {
                    out.push(UiQuad {
                        rect: area,
                        texture: Some(art.clone()),
                        ..default()
                    });
                    if let Some(atlas) = atlas.as_deref() {
                        out.extend_from_slice(tips.quads(atlas, window, area));
                    }
                }
                if let Some(bar) = bar.as_deref() {
                    bar_quads(area, screen.displayed, bar, out);
                }
            }
        }
    }
    // The layer, in paint order.
    for (z, q) in out[start..].iter_mut().enumerate() {
        q.layer = ScreenLayer::LoadingScreen;
        q.z_key = z as u64;
    }
}

/// The bar (`0x4090c0`): the fill, a horizontally uniform gradient whose width is the progress,
/// then the border over it.
fn bar_quads(area: Rect, progress: f32, bar: &LoadingBar, out: &mut Vec<UiQuad>) {
    let fill_width = progress.clamp(0.0, 1.0) * FILL_MAX_WIDTH;
    if fill_width > 0.0 {
        out.push(UiQuad {
            rect: area_rect(area, FILL_LEFT, FILL_BOTTOM, fill_width, FILL_HEIGHT),
            texture: Some(bar.fill.clone()),
            ..default()
        });
    }
    out.push(UiQuad {
        rect: area_rect(
            area,
            BORDER_LEFT,
            BORDER_BOTTOM,
            BORDER_WIDTH,
            BORDER_HEIGHT,
        ),
        texture: Some(bar.border.clone()),
        ..default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_art_goes_before_the_first_dot_keeping_the_extension() {
        assert_eq!(
            wide_art_path("Interface\\Glues\\LoadingScreens\\LoadScreenNorthrend.blp"),
            "Interface\\Glues\\LoadingScreens\\LoadScreenNorthrendWide.blp"
        );
        assert_eq!(wide_art_path("A\\B.BLP"), "A\\BWide.BLP");
        assert_eq!(wide_art_path("A\\B"), "A\\BWide");
    }

    #[test]
    fn the_area_keeps_its_aspect_inside_the_window() {
        // Wider than the art: pillarboxed, the full height.
        let a = fit_area(Vec2::new(1920.0, 1080.0), BACKDROP_ASPECT);
        assert_eq!(a, Rect::new(240.0, 0.0, 1680.0, 1080.0));
        // Narrower than the art: letterboxed, the full width.
        let a = fit_area(Vec2::new(1280.0, 1024.0), WIDE_BACKDROP_ASPECT);
        assert_eq!(a, Rect::new(0.0, 112.0, 1280.0, 912.0));
    }

    /// The bar's descriptor fractions on the area, `cy` up from its bottom.
    #[test]
    fn the_bar_sits_at_its_descriptor_fractions() {
        let area = Rect::new(0.0, 0.0, 1000.0, 1000.0);
        let border = area_rect(
            area,
            BORDER_LEFT,
            BORDER_BOTTOM,
            BORDER_WIDTH,
            BORDER_HEIGHT,
        );
        assert!((border.min.x - 200.0).abs() < 1e-3 && (border.max.x - 800.0).abs() < 1e-3);
        assert!((border.max.y - 950.0).abs() < 1e-3 && (border.min.y - 900.0).abs() < 1e-3);
        let fill = area_rect(
            area,
            FILL_LEFT,
            FILL_BOTTOM,
            0.5 * FILL_MAX_WIDTH,
            FILL_HEIGHT,
        );
        assert!((fill.min.x - 237.5).abs() < 1e-3 && (fill.width() - 262.5).abs() < 1e-3);
    }

    #[test]
    fn the_cover_counts_frames_to_the_glass_and_resets_the_moment_it_drops() {
        let mut cover = EntryCover::default();
        assert!(
            cover.presented(),
            "no cover up: nothing is watching the previous present, so nothing waits"
        );
        assert!(!cover.owes_a_present(), "no cover owes no present");

        cover.tick(true);
        assert_eq!(cover.frames(), 1);
        assert!(
            !cover.presented(),
            "the cover's own render has not committed yet"
        );
        assert!(cover.owes_a_present());

        cover.tick(true);
        assert!(!cover.presented(), "one render committed, not two");

        cover.tick(true);
        assert!(
            cover.presented(),
            "at COVER_PRESENT_FRAMES the cover is provably on the glass"
        );
        assert!(!cover.owes_a_present());

        // A reveal drops the count to zero in one frame; the next raise earns its own.
        cover.tick(false);
        assert_eq!(cover.frames(), 0);
        assert!(cover.presented());
        cover.tick(true);
        assert!(!cover.presented(), "the next raise starts its own count");
    }

    /// Our player's init skips the screen's disable for a cinematic it started (`0x6e81b8` past
    /// `0x6e81d3`): the screen stands, its load in, until the cinematic's begin drops it (`0x527fe0`).
    #[test]
    fn a_started_cinematic_holds_the_screen_until_its_begin_drops_it() {
        let mut screen = LoadingScreen::default();
        screen.raise("world entry", false, Some(0), 0.0);
        for _ in 0..CLEAR_AFTER_READY_FRAMES + 2 {
            assert!(!screen.count_ready(true), "held: no drop of its own");
        }
        assert!(screen.covering() && screen.loaded());
        let mut seen = None;
        screen.drop_for_cinematic(None, &mut seen);
        assert!(screen.covering(), "no run has begun");
        screen.drop_for_cinematic(Some(7), &mut seen);
        assert!(!screen.covering() && !screen.loaded());
        // A screen raised during the same run is not the begin's to drop.
        screen.raise("worldport", false, Some(1), 0.0);
        screen.drop_for_cinematic(Some(7), &mut seen);
        assert!(screen.covering());
        screen.dismiss();

        // With no cinematic the same frames drop it, as the init's disable does (`0x6e81d3`).
        screen.raise("world entry", false, Some(0), 0.0);
        assert!(!screen.loaded(), "a raise starts its own load");
        let dropped: Vec<bool> = (0..CLEAR_AFTER_READY_FRAMES)
            .map(|_| screen.count_ready(false))
            .collect();
        assert_eq!(dropped.last(), Some(&true));
        assert!(!screen.covering());
    }

    /// vmangos can relocate a character out of an expired instance inside `Player::LoadFromDB`, so
    /// `SMSG_LOGIN_VERIFY_WORLD` names another map than the roster did.
    #[test]
    fn a_relocating_snap_cannot_move_the_art_the_screen_was_raised_with() {
        let mut screen = LoadingScreen::default();
        // The pick edge: art from the roster row, Shadowfang Keep, snap still to come.
        screen.raise("world entry", true, Some(33), 0.0);
        screen.tip_edge = Some(TipEdge::Pick);
        screen.displayed = 0.4;

        // `SMSG_LOGIN_VERIFY_WORLD`: the server seats us on map 0, at the instance's exit.
        assert!(
            !screen.far_snap(0),
            "a screen is already up — its own snap must not raise a second one"
        );
        assert_eq!(
            screen.map,
            Some(33),
            "the backdrop is the raise's and holds the whole way — the report"
        );
        assert!(
            !screen.awaiting_snap,
            "the snap the raise was waiting for has landed"
        );
        assert_eq!(
            screen.tip_edge,
            Some(TipEdge::Pick),
            "and the tip just picked survives it — a raise is the only thing that could \
             have cleared it, and no raise happened"
        );
        assert!(
            (screen.displayed - 0.4).abs() < f32::EPSILON,
            "nor does the bar restart mid-load"
        );
        assert!(screen.active, "the screen stays up across its own snap");
    }

    /// A cross-map port with no announcing edge still gets a cover: our backstop, which the
    /// reference's blocking world load does not need.
    #[test]
    fn a_snap_with_nothing_covering_it_asks_for_a_raise() {
        let mut screen = LoadingScreen::default();
        assert!(screen.far_snap(1), "nothing is covering this load");
        assert!(
            !screen.active,
            "far_snap answers the question; the caller does the raising, with its own reason"
        );
    }

    #[test]
    fn only_the_dismiss_clears_the_tip() {
        let mut screen = LoadingScreen::default();
        screen.raise("world entry", true, Some(0), 0.0);
        screen.tip_edge = Some(TipEdge::Pick);

        screen.raise("transfer pending", true, Some(389), 0.0);
        assert_eq!(
            screen.tip_edge,
            Some(TipEdge::Pick),
            "no raise clears a tip"
        );

        screen.dismiss();
        assert_eq!(screen.tip_edge, Some(TipEdge::Clear), "the dismiss does");
        assert!(!screen.active);
    }

    fn route() -> ShipRoute {
        ShipRoute {
            departure: [0.8, 0.4],
            arrival: [0.3, 0.3],
            dots: vec![[0.8, 0.4], [0.5, 0.5], [0.3, 0.3]],
        }
    }

    /// `0x40ad50`: a drawn route leaves the screen no map; a failed one clears any route and shows
    /// the destination's art; riding nothing keeps whatever is up.
    #[test]
    fn a_transport_raise_draws_its_route_or_falls_back_to_the_destinations_art() {
        let mut screen = LoadingScreen::default();
        screen.raise_for_transfer(0, ShipPick::Route(route()), 0.0);
        assert!(screen.active && screen.awaiting_snap);
        assert_eq!(screen.map, None, "the route replaces the art");
        assert_eq!(screen.ship, Some(route()));

        // A plain raise onto the live screen keeps the route but points the map.
        screen.raise_for_transfer(1, ShipPick::NotAboard, 0.0);
        assert_eq!(screen.ship, Some(route()), "riding nothing keeps it");
        assert_eq!(screen.map, Some(1));

        screen.raise_for_transfer(0, ShipPick::Failed, 0.0);
        assert_eq!(screen.ship, None, "a failed route clears the one up");
        assert_eq!(screen.map, Some(0));

        screen.raise_for_transfer(0, ShipPick::Route(route()), 0.0);
        screen.dismiss();
        assert_eq!(screen.ship, None, "the dismiss clears the route");
    }

    /// `0x40ae30`: no snap to wait for; a failed route keeps the screen's last map.
    #[test]
    fn a_ship_leg_raise_waits_for_no_snap_and_keeps_the_last_map_when_its_route_fails() {
        let mut screen = LoadingScreen::default();
        screen.raise("world entry", true, Some(0), 0.0);
        screen.dismiss();
        screen.raise_for_ship_leg(None, 1.0);
        assert!(screen.active && !screen.awaiting_snap);
        assert_eq!(screen.map, Some(0), "the map id the last raise left");
        assert_eq!(screen.ship, None);
        screen.dismiss();
        screen.raise_for_ship_leg(Some(route()), 2.0);
        assert_eq!((screen.map, screen.ship.clone()), (None, Some(route())));
    }

    /// The screen hides the UI from a raise to our create, or to the drop: a started cinematic's
    /// begin takes it down in the create's place (`0x6e81b8`, `0x527fe0`), and the difficulty
    /// change's result 9 and an abort drop 12340's in their handlers.
    #[test]
    fn a_raise_hides_the_ui_until_the_screen_is_see_through_or_gone() {
        let raised = || {
            let mut screen = LoadingScreen::default();
            assert!(!screen.hides_the_ui());
            screen.raise("transfer pending", true, Some(0), 0.0);
            assert!(screen.hides_the_ui());
            screen
        };
        for drop in [
            LoadingScreen::see_through as fn(&mut LoadingScreen),
            LoadingScreen::release_difficulty_change,
            LoadingScreen::transfer_aborted,
        ] {
            let mut screen = raised();
            drop(&mut screen);
            assert!(screen.covering() && !screen.hides_the_ui());
        }
        let mut screen = raised();
        screen.drop_for_cinematic(Some(1), &mut None);
        assert!(!screen.covering() && !screen.hides_the_ui());
        // A raise onto the standing cover hides the UI again.
        let mut screen = raised();
        screen.see_through();
        screen.raise("ship leg", false, None, 0.0);
        assert!(screen.hides_the_ui());
    }

    /// The reference's raises store the map id with no guard.
    #[test]
    fn a_raise_onto_a_live_screen_repoints_the_map_but_never_the_picture() {
        let mut screen = LoadingScreen::default();
        screen.raise("world entry", true, Some(33), 0.0);
        screen.art = Some(Handle::default()); // the first paint resolved Shadowfang Keep's art

        screen.raise("transfer pending", true, Some(389), 0.0);
        assert_eq!(screen.map, Some(389), "the map id is re-pointed, unguarded");
        assert!(
            screen.art.is_some(),
            "…and the picture is not: the texture is still the one this screen resolved"
        );

        // The dismiss is the only thing that lets the next screen resolve its own.
        screen.dismiss();
        assert!(screen.art.is_none());
    }

    /// The tip draws only with the resolved backdrop (`0x4085a3`-`0x4085b2`); with no backdrop the
    /// bar still draws.
    #[test]
    fn the_tip_draws_only_with_the_resolved_backdrop() {
        use bevy::ecs::system::RunSystemOnce;
        benilla_formats::wow_data_or_skip!();
        let Some(atlas) = crate::ui_text::UiFontAtlas::for_test(1.0) else {
            return;
        };
        let sheet = atlas.image();
        let mut tips = crate::game_tip::GameTips::default();
        tips.set_shown_for_test(Some("|cffffd100Tip:|r Talk to the innkeeper.\r\n"));
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<UiQuads>();
        app.insert_resource(tips);
        app.insert_resource(atlas);
        app.insert_resource(LoadingBar {
            border: Handle::default(),
            fill: Handle::default(),
        });
        app.world_mut().spawn((
            Window {
                resolution: UVec2::new(1024, 768).into(),
                ..default()
            },
            bevy::window::PrimaryWindow,
        ));
        let run = |app: &mut App, art: Option<Handle<Image>>| -> Vec<UiQuad> {
            let mut screen = LoadingScreen::test_covering();
            screen.art = art;
            screen.displayed = 0.5;
            app.world_mut().resource_mut::<UiQuads>().overlays.clear();
            app.insert_resource(screen);
            app.world_mut()
                .run_system_once(paint_loading_screen)
                .expect("the paint runs");
            app.world().resource::<UiQuads>().overlays.clone()
        };

        let without = run(&mut app, None);
        assert_eq!(
            without.len(),
            3,
            "black cover, the bar's fill and its border"
        );
        assert!(
            without.iter().all(|q| q.texture.as_ref() != Some(&sheet)),
            "no tip without the backdrop"
        );
        assert!(
            without.iter().any(|q| q.texture.is_some()),
            "the bar's border still draws"
        );

        let with = run(&mut app, Some(Handle::default()));
        assert!(
            with.iter()
                .filter(|q| q.texture.as_ref() == Some(&sheet))
                .count()
                > 2,
            "the tip draws over the resolved backdrop"
        );
        let area = Rect::new(0.0, 0.0, 1024.0, 768.0);
        assert!(with
            .iter()
            .filter(|q| q.texture.as_ref() == Some(&sheet))
            .all(|q| q.layer == ScreenLayer::LoadingScreen && q.clip == Some(area)));
    }

    /// A world entry's UI part of the bar: nothing before the load's latch is armed, its progress
    /// while the latch stands, and full once the latch it saw is gone.
    #[test]
    fn the_entry_ui_part_follows_the_load_and_fills_at_its_end() {
        let mut bar = EntryUiBar::new(ENTRY_UI_SHARE);
        bar.track(false, None);
        assert_eq!(
            bar.fraction, 0.0,
            "the raise precedes the latch: nothing ran yet"
        );
        bar.track(true, None);
        assert_eq!(bar.fraction, 0.0, "the latch armed, no slice yet");
        bar.track(true, Some(0.4));
        assert_eq!(bar.fraction, 0.4);
        bar.track(true, Some(0.3));
        assert_eq!(bar.fraction, 0.4, "monotonic");
        bar.track(false, None);
        assert_eq!(bar.fraction, 1.0, "the latch gone: the UI is up");
    }
}
