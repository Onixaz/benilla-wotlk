//! The world map, as 12340 runs it, over a catalog the app pushes once and the world read at
//! each call through the lent view. The selection is four cells, `[0xaccf04]` continent, `[0xaccf08]` zone,
//! `[0xaccf0c]` `DungeonMap` row and `[0xaccf10]` direct `WorldMapArea` row, with one writer, the
//! setter `0x546310`: it rebuilds the landmark list and fires `WORLD_MAP_UPDATE` before it returns,
//! so a handler reading the map inside a selection verb sees the new one.
//!
//! The cells are 0-based with -1 for none, as the reference keeps them; Lua reads them plus one.
//! Continent -1 is the Azeroth sheet and -2 a map selected by its row (an instance or a dungeon
//! floor), or with no row the cosmic sheet. Projection is the engine's (`0x544140`), so every
//! position verb answers for the selection of the moment it is called.

use std::cell::Cell;
use std::collections::HashMap;

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::ftol_arg;

/// A world position: the `Map.dbc` id and the world `(x, y)`, x north and y west.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldMapPoint {
    pub map: u32,
    pub x: f32,
    pub y: f32,
    /// The height the floor lookup reads (`0x5442a3`); 0 where the reference projects a flat
    /// point: a landmark, a quest POI, an unstreamed party member.
    pub z: f32,
}

impl WorldMapPoint {
    /// A point at height 0.
    pub fn flat(map: u32, x: f32, y: f32) -> Self {
        Self { map, x, y, z: 0.0 }
    }
}

/// One `WorldMapArea.dbc` row below a continent: a zone, a city, or an instance map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapZoneView {
    /// The row id, which the selection and `SetMapByID` hold.
    pub id: u32,
    /// `AreaTable.dbc`'s localized name, "Elwynn Forest".
    pub name: String,
    pub area_id: u32,
    pub map_id: u32,
    /// The map the row is drawn on, -1 for its own (`+0x20`): map 530's blood elf zones are 0.
    pub display_map_id: i32,
    /// The row a zoom out returns to (`+0x28`), 0 for none.
    pub parent_world_map_id: u32,
    /// The `Interface\WorldMap\<file>\` art folder, `WorldMapArea`'s `AreaName`.
    pub map_file: String,
    /// The loc rect `(left, right, top, bottom)`: left and right are world y, top and bottom x.
    pub loc_rect: (f32, f32, f32, f32),
    pub overlays: Vec<WorldMapOverlayView>,
    /// `DefaultDungeonFloor` (`+0x24`): a `DungeonMap` row the setter opens the row on when
    /// positive, -1 on a map whose floor 0 is the terrain.
    pub default_dungeon_floor: i32,
}

impl WorldMapZoneView {
    /// The map the row is drawn on (`+0x20`, else `+0x4`), which places it on a continent.
    fn shown_map(&self) -> u32 {
        u32::try_from(self.display_map_id).unwrap_or(self.map_id)
    }

    fn has_rect(&self) -> bool {
        has_rect(self.loc_rect)
    }
}

/// A rect with any corner off zero, the builders' `2.384e-7` test (`0x547eb0`, `0x547170`).
fn has_rect((a, b, c, d): (f32, f32, f32, f32)) -> bool {
    const EPS: f32 = 2.384_185_8e-7;
    [a, b, c, d].iter().any(|v| v.abs() >= EPS)
}

/// A POI icon source: an `AreaPOI.dbc` row, or the guard-directions marker (`SMSG_GOSSIP_POI`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapPoiView {
    pub name: String,
    /// The second tooltip line; empty for none.
    pub description: String,
    /// `Icon[9]`, indexed by the row's world state (`0x545a30`).
    pub icons: [u32; 9],
    pub pos: WorldMapPoint,
    pub flags: u32,
    pub area_id: u32,
    /// The exploration gate its `AreaID` resolves to (`0x546310`).
    pub explore: WorldMapExploreGate,
    pub world_state_id: u32,
    /// `WorldMapLink`, the `DungeonMap` row `ClickLandmark` opens; 0 for none.
    pub map_link: u32,
}

/// An `AreaPOI` row's exploration gate, from its `AreaID`'s `AreaTable` row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum WorldMapExploreGate {
    /// `AreaID < 1`: no gate.
    #[default]
    Open,
    /// An `AreaID` no row carries: the lookup fails and the row never shows.
    Never,
    /// A row with `ExplorationLevel < 0`: shown whenever there is a player.
    Free,
    /// Shown once this `PLAYER_EXPLORED_ZONES` bit is set.
    Bit(u32),
}

/// A sub-area's map art, drawn over the zone tiles once revealed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapOverlayView {
    /// `Interface\WorldMap\<Zone>\<TexName>`; the Lua appends the piece number.
    pub texture: String,
    pub width: u32,
    pub height: u32,
    pub offset_x: u32,
    pub offset_y: u32,
    /// `MapPointX`, `MapPointY` (`+0x18`, `+0x1c`).
    pub map_point: (u32, u32),
    /// The explore bits of the area slots that need one; any one set reveals.
    pub explore_bits: Vec<u32>,
    /// A slot's area has `ExplorationLevel < 0`, which reveals with nothing explored.
    pub always_revealed: bool,
    /// `HitRect*` `(top, left, bottom, right)` in detail-frame pixels, edges inclusive.
    pub hit_rect: (u32, u32, u32, u32),
    /// The first area slot's `AreaTable` name, the hover label; `None` is walked past.
    pub area_name: Option<String>,
}

/// A continent's `WorldMapContinent.dbc` row: its tiles on the Azeroth sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldMapSheet {
    /// ADT tile bounds `(left, right, top, bottom)`.
    pub tiles: (u32, u32, u32, u32),
    pub offset: (f32, f32),
    pub scale: f32,
    /// The last column (`+0x34`): 0 on Outland, which the Azeroth sheet does not click.
    pub clickable: bool,
}

impl WorldMapSheet {
    /// The `(u0, v0, u1, v1)` click box on the sheet (`0x547eb0`).
    fn rect(&self) -> (f32, f32, f32, f32) {
        let (left, right, top, bottom) = self.tiles;
        let s = self.scale;
        let u = ((31.3125 - s * 32.0) + self.offset.0) * SHEET_U;
        let v = ((20.875 - s * 32.0) + self.offset.1) * SHEET_V;
        (
            left as f32 * s * SHEET_U + u,
            top as f32 * s * SHEET_V + v,
            (right + 1) as f32 * s * SHEET_U + u,
            (bottom + 1) as f32 * s * SHEET_V + v,
        )
    }
}

/// `1/62.625` and `1/41.75`, the Azeroth sheet's span in tiles (`0x547eb0`).
const SHEET_U: f32 = 0.015_968_064;
const SHEET_V: f32 = 0.023_952_097;

/// One continent: its `AreaID` 0 row, its zones and its sheet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapContinentView {
    /// The continent's `WorldMapArea` row id.
    pub id: u32,
    pub map_id: u32,
    /// `Map.dbc`'s localized name, the dropdown label.
    pub name: String,
    pub map_file: String,
    pub loc_rect: (f32, f32, f32, f32),
    pub sheet: Option<WorldMapSheet>,
    /// The 128×128 `.zmp` bitmap as 1-based indices into [`Self::zones`], 0 for none.
    pub zone_grid: Vec<u16>,
    /// The rows drawn on this map, sorted by name: the Lua zone index.
    pub zones: Vec<WorldMapZoneView>,
    /// The overlays whose `WorldMapArea` row is this continent's own, in `WorldMapOverlay.dbc`
    /// order.
    pub overlays: Vec<WorldMapOverlayView>,
}

impl WorldMapContinentView {
    fn row(&self) -> WorldMapZoneView {
        WorldMapZoneView {
            id: self.id,
            name: self.name.clone(),
            map_id: self.map_id,
            display_map_id: -1,
            map_file: self.map_file.clone(),
            loc_rect: self.loc_rect,
            ..Default::default()
        }
    }
}

/// One `DungeonMap.dbc` row, a floor of a map.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldMapDungeonView {
    pub id: u32,
    pub map_id: u32,
    pub floor_index: i32,
    /// `(min, max)` of world y and of world x.
    pub y: (f32, f32),
    pub x: (f32, f32),
    pub parent_world_map_id: u32,
}

/// One `DungeonMapChunk.dbc` row: the floor of a WMO group from a height up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldMapChunkView {
    pub map_id: u32,
    /// The group's MOGP id (`+0x8`), the key `WMOAreaTable` joins on.
    pub wmo_group_id: u32,
    /// The `DungeonMap` row (`+0xc`).
    pub dungeon_map_id: i32,
    pub min_z: f32,
}

/// One `WorldMapTransforms.dbc` row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldMapTransformView {
    pub map_id: u32,
    pub x: (f32, f32),
    pub y: (f32, f32),
    pub new_map_id: u32,
    pub offset: (f32, f32),
    pub new_dungeon_map_id: u32,
}

/// The static catalog, built once from the DBCs (`0x547eb0`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapCatalog {
    pub continents: Vec<WorldMapContinentView>,
    /// The rows on no continent, or with no rect (`[0xbe8f3c]`), in file order.
    pub orphans: Vec<WorldMapZoneView>,
    pub dungeon_maps: Vec<WorldMapDungeonView>,
    /// `DungeonMapChunk.dbc`, in file order: a map's rows in one run, a group's within it.
    pub dungeon_chunks: Vec<WorldMapChunkView>,
    pub transforms: Vec<WorldMapTransformView>,
    /// `Map.dbc`'s entrance (`+0x2c..+0x34`) by map, for maps with one.
    pub entrances: HashMap<u32, WorldMapPoint>,
    /// `AreaPOI.dbc`, in file order.
    pub pois: Vec<WorldMapPoiView>,
}

/// The active player as the map reads it at the call (`0x547170`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldMapPlayer {
    pub pos: WorldMapPoint,
    /// The zone `AreaTable` id the resolver matches (`[0xbd080c]`).
    pub zone: u32,
    /// The MOGP id of the WMO group the player stands in, 0 in none (`[0xbd0814]`).
    pub wmo_group: u32,
}

/// The four selection cells, as the reference keeps them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldMapSelection {
    pub continent: i32,
    pub zone: i32,
    pub dungeon_map: i32,
    pub direct: i32,
}

impl Default for WorldMapSelection {
    fn default() -> Self {
        Self {
            continent: -1,
            zone: -1,
            dungeon_map: -1,
            direct: -1,
        }
    }
}

/// A landmark slot (`[0xbe8f1c]`, 20 bytes): its source and its place on the displayed map.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Landmark {
    Poi(usize, (f32, f32)),
    Marker((f32, f32)),
}

/// The catalog row an overlay belongs to: a continent's own row, a zone row, or an orphan row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlayRow {
    Continent(usize),
    Zone(usize, usize),
    Orphan(usize),
}

/// A revealed overlay slot: its row and its index in that row's `WorldMapOverlay` list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OverlaySlot {
    row: OverlayRow,
    index: usize,
}

/// The engine-side world map.
#[derive(Default)]
pub struct WorldMapState {
    catalog: WorldMapCatalog,
    selection: WorldMapSelection,
    world_states: HashMap<u32, i32>,
    landmarks: Vec<Landmark>,
    /// The setter's revealed overlays (`[0xbe8f2c]`, count `[0xbe8ee4]`), in `WorldMapOverlay.dbc`
    /// order.
    overlays: Vec<OverlaySlot>,
    /// The floor lookup's last map and its first chunk row (`[0xbe8ef8]`, `[0xbe8efc]`).
    chunk_cache: Cell<(u32, usize)>,
    /// The arrow frames' wrapper ids, built once per session.
    pub(crate) arrow_world: Option<(u32, u32)>,
    pub(crate) arrow_mini: Option<(u32, u32)>,
}

fn explored_bit(explored: &[u32], n: u32) -> bool {
    explored
        .get((n / 32) as usize)
        .is_some_and(|w| w & (1 << (n % 32)) != 0)
}

/// `1/(64·533.33)`, yards to `.zmp` cells over 128 (`0x543e50`).
const GRID_K: f32 = 2.929_687_6e-5;

impl WorldMapState {
    fn continent(&self, c: i32) -> Option<&WorldMapContinentView> {
        usize::try_from(c)
            .ok()
            .and_then(|c| self.catalog.continents.get(c))
    }

    /// Any `WorldMapArea` row by id, the reference's `[0xad4edc]` lookup.
    fn row(&self, id: i32) -> Option<WorldMapZoneView> {
        let id = u32::try_from(id).ok()?;
        self.catalog
            .continents
            .iter()
            .find_map(|c| {
                if c.id == id {
                    return Some(c.row());
                }
                c.zones.iter().find(|z| z.id == id).cloned()
            })
            .or_else(|| self.catalog.orphans.iter().find(|o| o.id == id).cloned())
    }

    /// A row's map and loc rect, read in place: [`Self::row`] clones the names and overlays,
    /// which a projection never reads.
    fn row_place(&self, id: i32) -> Option<(u32, (f32, f32, f32, f32))> {
        let id = u32::try_from(id).ok()?;
        self.catalog
            .continents
            .iter()
            .find_map(|c| {
                if c.id == id {
                    return Some((c.map_id, c.loc_rect));
                }
                c.zones
                    .iter()
                    .find(|z| z.id == id)
                    .map(|z| (z.map_id, z.loc_rect))
            })
            .or_else(|| {
                self.catalog
                    .orphans
                    .iter()
                    .find(|o| o.id == id)
                    .map(|o| (o.map_id, o.loc_rect))
            })
    }

    fn dungeon(&self, id: i32) -> Option<&WorldMapDungeonView> {
        let id = u32::try_from(id).ok().filter(|&id| id != 0)?;
        self.catalog.dungeon_maps.iter().find(|d| d.id == id)
    }

    /// The displayed row's id (`0x543770`): a continent's zone or own row, else the direct cell.
    fn current_id(&self) -> i32 {
        let s = self.selection;
        match self.continent(s.continent) {
            Some(c) => match usize::try_from(s.zone).ok().and_then(|z| c.zones.get(z)) {
                Some(z) => z.id as i32,
                None => c.id as i32,
            },
            None if s.continent >= 0 => -1,
            None => s.direct,
        }
    }

    /// The dungeon cell as its readers take it: none unless a row is selected directly.
    fn current_dungeon(&self) -> i32 {
        if self.selection.direct == -1 {
            -1
        } else {
            self.selection.dungeon_map
        }
    }

    /// `0x543920`: the first transform holding a position, applied; the position itself and no
    /// dungeon row otherwise.
    fn transform(&self, p: WorldMapPoint) -> (WorldMapPoint, u32) {
        self.catalog
            .transforms
            .iter()
            .find(|t| {
                t.map_id == p.map
                    && (t.x.0..=t.x.1).contains(&p.x)
                    && (t.y.0..=t.y.1).contains(&p.y)
            })
            .map_or((p, 0), |t| {
                (
                    WorldMapPoint {
                        map: t.new_map_id,
                        x: p.x + t.offset.0,
                        y: p.y + t.offset.1,
                        z: p.z,
                    },
                    t.new_dungeon_map_id,
                )
            })
    }

    /// `0x5439e0`: the `DungeonMap` row of WMO group `group` on `map` at height `z`, -1 for none
    /// or an id of 0. From the map's cached first row, the last row of the group's run with
    /// `MinZ <= z` wins (`0x543a94`); the walk ends with the group's run or the map's.
    fn floor_at(&self, map: u32, group: u32, z: f32) -> i32 {
        if map == 0 || group == 0 {
            return -1;
        }
        let start = match self.chunk_cache.get() {
            (m, i) if m == map => i,
            _ => {
                self.chunk_cache.set((map, 0));
                0
            }
        };
        let (mut in_map, mut in_group, mut floor) = (false, false, -1);
        for (i, row) in self.catalog.dungeon_chunks.iter().enumerate().skip(start) {
            if row.map_id != map {
                if in_map {
                    break;
                }
                continue;
            }
            if !in_map {
                in_map = true;
                self.chunk_cache.set((map, i));
            }
            if row.wmo_group_id == group {
                in_group = true;
                if row.min_z <= z {
                    floor = row.dungeon_map_id;
                }
            } else if in_group {
                break;
            }
        }
        floor
    }

    /// The floor under the player on `map` (`0x5439e0` over `[0xbd0814]`, called at `0x5478ce`),
    /// -1 for none.
    fn player_floor(&self, map: u32, player: &WorldMapPlayer) -> i32 {
        self.floor_at(map, player.wmo_group, player.pos.z)
    }

    /// [`Self::project_on`] with no floor passed in.
    pub(crate) fn project(&self, p: WorldMapPoint) -> ((f32, f32), bool) {
        self.project_on(p, 0)
    }

    /// `0x544140`: a world position on the displayed map, `(0, 0)` off it. The second value is
    /// the Outland flag the Azeroth sheet raises for map 530 (`0x212`), which every caller but
    /// the corpse's honours by hiding. A `floor` below 1 is looked up instead: the WMO group
    /// under the player read at the call (`0x5442a6`, `0x5442b1`).
    fn project_on(&self, p: WorldMapPoint, floor: i32) -> ((f32, f32), bool) {
        self.project_inner(p, floor, || {
            super::read_live(|l| l.world_map_wmo_group()).unwrap_or(0)
        })
    }

    /// [`Self::project_on`] over `wmo_group`, for a caller that already read it in its one view.
    fn project_with(&self, p: WorldMapPoint, floor: i32, wmo_group: u32) -> ((f32, f32), bool) {
        self.project_inner(p, floor, || wmo_group)
    }

    /// `0x544140` over `wmo_group`, read only where the floor lookup runs (`0x5442b1`).
    fn project_inner(
        &self,
        p: WorldMapPoint,
        floor: i32,
        wmo_group: impl FnOnce() -> u32,
    ) -> ((f32, f32), bool) {
        const OFF: ((f32, f32), bool) = ((0.0, 0.0), false);
        let s = self.selection;
        let (t, t_dungeon) = self.transform(p);
        if s.continent == -1 {
            if let Some(sheet) = self
                .catalog
                .continents
                .iter()
                .rev()
                .find(|c| c.map_id == t.map)
                .and_then(|c| c.sheet)
            {
                let u = (sheet.offset.0 * SHEET_U + 0.5) - t.y * 2.994_012e-5 * sheet.scale;
                let v = (sheet.offset.1 * SHEET_V + 0.5) - t.x * 4.491_018_3e-5 * sheet.scale;
                return ((u, v), t.map == 530);
            }
        }
        if s.continent >= 0
            && self
                .continent(s.continent)
                .is_none_or(|c| c.map_id != t.map)
        {
            return OFF;
        }
        let Some((row_map, row_rect)) = self.row_place(self.current_id()) else {
            return OFF;
        };
        if row_map != p.map && row_map != t.map {
            return OFF;
        }
        // A zone's rect is in its own map's coordinates; a continent's in the drawn map's.
        let pos = if s.zone < 0 { t } else { p };
        let at_floor = if floor > 0 {
            floor
        } else {
            self.floor_at(p.map, wmo_group(), p.z)
        };
        let shown = self.current_dungeon();
        let floor = if at_floor == shown {
            self.dungeon(at_floor)
        } else if t_dungeon as i32 == shown {
            self.dungeon(shown)
        } else if shown > 0 {
            return OFF;
        } else {
            None
        };
        let (y_lo, y_hi, x_lo, x_hi) = match floor {
            Some(d) => (d.y.0, d.y.1, d.x.0, d.x.1),
            None => (row_rect.1, row_rect.0, row_rect.3, row_rect.2),
        };
        let axis = |input: f32, lo: f32, hi: f32| {
            if input - lo == 0.0 || hi - lo == 0.0 {
                0.0
            } else {
                1.0 - (input - lo) / (hi - lo)
            }
        };
        let (u, v) = (axis(pos.y, y_lo, y_hi), axis(pos.x, x_lo, x_hi));
        if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
            ((u, v), false)
        } else {
            OFF
        }
    }

    /// A vehicle's point as `0x54c592`-`0x54c5da` tests it: none on the world sheet, where
    /// `0x544140` returns false (`0x5441ff`), and none with a coordinate within 2^-22 of 0.
    pub(crate) fn vehicle_point(&self, p: WorldMapPoint) -> Option<(f32, f32)> {
        if self.selection.continent == -1 {
            return None;
        }
        let (u, v) = self.project(p).0;
        (u.abs() >= 2.0 * f32::EPSILON && v.abs() >= 2.0 * f32::EPSILON).then_some((u, v))
    }

    /// A unit's blip (`0x5444f0`): the projection, hidden on the Outland flag.
    pub(crate) fn blip(&self, p: Option<WorldMapPoint>) -> (f32, f32) {
        match p.map(|p| self.project(p)) {
            Some((uv, false)) => uv,
            _ => (0.0, 0.0),
        }
    }

    /// `0x543e50`: the zone under map UV `(x, y)` through the displayed rect, its corners carried
    /// onto the drawn map, as a 1-based index into the continent's zones.
    fn grid_zone(&self, x: f32, y: f32) -> Option<u16> {
        let s = self.selection;
        let id = self.current_id();
        if id == -1 || s.continent == -2 {
            return None;
        }
        let cont = self.continent(s.continent)?;
        let row = self.row(id)?;
        let (left, right, top, bottom) = row.loc_rect;
        let (tl, _) = self.transform(WorldMapPoint::flat(row.map_id, top, left));
        let (br, _) = self.transform(WorldMapPoint::flat(row.map_id, bottom, right));
        let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        if tl.y - br.y == 0.0 || tl.x - br.x == 0.0 {
            return None;
        }
        let f2 = 0.5 - (br.y + (1.0 - x) * (tl.y - br.y)) * GRID_K;
        let f3 = 0.5 - ((1.0 - y) * (tl.x - br.x) + br.x) * GRID_K;
        if !(0.0..=1.0).contains(&f2) || !(0.0..=1.0).contains(&f3) {
            return None;
        }
        let row = (f3 * -128.0) as i32;
        let col = (f2 * 128.0) as i32;
        let cell = usize::try_from(col - row * 128).ok()?;
        match cont.zone_grid.get(cell).copied().unwrap_or(0) {
            0 => None,
            z => Some(z),
        }
    }

    /// A stored overlay slot's view in the catalog.
    fn overlay_view(&self, slot: OverlaySlot) -> Option<&WorldMapOverlayView> {
        let list = match slot.row {
            OverlayRow::Continent(ci) => &self.catalog.continents.get(ci)?.overlays,
            OverlayRow::Zone(ci, zi) => &self.catalog.continents.get(ci)?.zones.get(zi)?.overlays,
            OverlayRow::Orphan(oi) => &self.catalog.orphans.get(oi)?.overlays,
        };
        list.get(slot.index)
    }

    /// The `WorldMapArea` row `id` and its `WorldMapOverlay` rows in file order.
    fn overlay_row(&self, id: u32) -> Option<(OverlayRow, &[WorldMapOverlayView])> {
        for (ci, c) in self.catalog.continents.iter().enumerate() {
            if c.id == id {
                return Some((OverlayRow::Continent(ci), &c.overlays));
            }
            if let Some(zi) = c.zones.iter().position(|z| z.id == id) {
                return Some((OverlayRow::Zone(ci, zi), &c.zones[zi].overlays));
            }
        }
        self.catalog
            .orphans
            .iter()
            .enumerate()
            .find_map(|(oi, o)| (o.id == id).then_some((OverlayRow::Orphan(oi), &o.overlays[..])))
    }

    /// The setter's overlay list (`0x546707`-`0x5468c6`): with a player object, the displayed
    /// row's overlays in `WorldMapOverlay.dbc` order, each revealed by an area slot whose
    /// exploration bit is set or whose `ExplorationLevel` is negative (`0x546813`).
    fn overlay_list(&self, words: Option<&[u32]>) -> Vec<OverlaySlot> {
        let Some(words) = words else {
            return Vec::new(); // 0x546707: no active player object
        };
        let s = self.selection;
        if s.continent == -2 {
            return Vec::new(); // 0x546716: a direct row builds no overlays
        }
        if s.zone < 0 && s.direct < 1 {
            return Vec::new(); // 0x546720-0x546732
        }
        let area_id = if s.continent < 0 {
            s.direct // 0x54676f
        } else {
            let Some(c) = self.continent(s.continent) else {
                return Vec::new();
            };
            if s.zone < 0 {
                c.id as i32 // 0x546766
            } else {
                let Some(z) = c.zones.get(s.zone as usize) else {
                    return Vec::new();
                };
                z.id as i32 // 0x54675a
            }
        };
        let Ok(area_id) = u32::try_from(area_id) else {
            return Vec::new();
        };
        let Some((row, list)) = self.overlay_row(area_id) else {
            return Vec::new();
        };
        list.iter()
            .enumerate()
            .filter(|(_, o)| {
                o.always_revealed || o.explore_bits.iter().any(|&b| explored_bit(words, b))
            })
            .map(|(index, _)| OverlaySlot { row, index })
            .collect()
    }

    /// `0x5445f0`'s level gates on a POI's `Flags`.
    fn poi_level_passes(&self, poi: &WorldMapPoiView) -> bool {
        let s = self.selection;
        let f = poi.flags;
        let zone_or_direct = !((s.continent < 0 || s.zone < 0) && s.continent != -2);
        if zone_or_direct && f & 0x04 == 0 {
            return false;
        }
        if s.continent == -1 && f & 0x10 == 0 {
            return false;
        }
        if s.zone < 0 && s.direct < 0 && f & 0x08 == 0 {
            return false;
        }
        if f & 0x400 != 0 {
            let zone = self
                .continent(s.continent)
                .and_then(|c| usize::try_from(s.zone).ok().and_then(|z| c.zones.get(z)));
            if !zone.is_some_and(|z| z.area_id == poi.area_id && z.map_id == poi.pos.map) {
                return false;
            }
        }
        true
    }

    /// The setter's two lists: the landmark list (`0x546310`'s first half): each `AreaPOI` row
    /// past its level, map, exploration and world-state gates, then the guard marker, ungated;
    /// and the revealed overlay list (`0x546707`-`0x5468c6`). The player's presence, explored
    /// words, gossip point and WMO group are read once through the lent view.
    fn rebuild_lists(&mut self) {
        // One lent view serves every row's read: no value moves while the builder runs.
        let (landmarks, overlays) = super::read_live(|l| {
            let words = l.world_map_explored_words();
            let marker = l.world_map_gossip_poi();
            let wmo_group = l.world_map_wmo_group();
            let landmarks =
                self.landmark_list(words.as_deref(), marker.as_ref(), wmo_group, &|id| {
                    l.world_state(id)
                });
            let overlays = self.overlay_list(words.as_deref());
            (landmarks, overlays)
        })
        .unwrap_or_else(|| (self.landmark_list(None, None, 0, &|_| None), Vec::new()));
        self.landmarks = landmarks;
        self.overlays = overlays;
    }

    /// [`Self::rebuild_lists`]' landmark list over the explored `words` (their presence is the player
    /// object's), the gossip `marker`, the WMO `wmo_group`, and `live` for a world state's value
    /// where a view lends the table (`None`: the set values stand in).
    fn landmark_list(
        &self,
        words: Option<&[u32]>,
        marker: Option<&WorldMapPoiView>,
        wmo_group: u32,
        live: &dyn Fn(u32) -> Option<i32>,
    ) -> Vec<Landmark> {
        let degenerate = |(u, v): (f32, f32)| u.abs() < 2.384_185_8e-7 && v.abs() < 2.384_185_8e-7;
        let has_player = words.is_some();
        let mut landmarks = Vec::new();
        for (i, poi) in self.catalog.pois.iter().enumerate() {
            let uv = if self.poi_level_passes(poi) {
                match self.project_with(poi.pos, 0, wmo_group) {
                    (uv, false) => uv,
                    (_, true) => (0.0, 0.0),
                }
            } else {
                (0.0, 0.0)
            };
            if degenerate(uv) {
                continue;
            }
            let explored = match poi.explore {
                WorldMapExploreGate::Open => true,
                WorldMapExploreGate::Never => false,
                WorldMapExploreGate::Free => has_player,
                WorldMapExploreGate::Bit(b) => words.is_some_and(|w| explored_bit(w, b)),
            };
            // The builder reads the value as it runs (`0x5464ff`).
            let state = poi.world_state_id == 0
                || live(poi.world_state_id)
                    .unwrap_or_else(|| self.stored_world_state(poi.world_state_id))
                    != 0;
            if explored && state {
                landmarks.push(Landmark::Poi(i, uv));
            }
        }
        if let Some(marker) = marker {
            // A zero world position is skipped before the projection (`0x5465fb`).
            if marker.pos.x.abs() >= 2.384_185_8e-7 || marker.pos.y.abs() >= 2.384_185_8e-7 {
                if let (uv, false) = self.project_with(marker.pos, 0, wmo_group) {
                    if !degenerate(uv) {
                        landmarks.push(Landmark::Marker(uv));
                    }
                }
            }
        }
        landmarks
    }

    /// The setter `0x546310`: a zone with a default floor opens as its row; then the landmarks
    /// and overlays. The caller fires `WORLD_MAP_UPDATE`.
    fn set_map(&mut self, mut c: i32, mut z: i32, mut d: i32) {
        let s = &mut self.selection;
        if let Some(cont) = usize::try_from(c)
            .ok()
            .and_then(|i| self.catalog.continents.get(i))
        {
            let zone = usize::try_from(z).ok().and_then(|i| cont.zones.get(i));
            s.zone = if zone.is_some() { z } else { -1 };
            s.direct = -1;
            s.dungeon_map = -1;
            match zone.filter(|r| r.default_dungeon_floor >= 1) {
                None => {
                    s.continent = c;
                    self.rebuild_lists();
                    return;
                }
                Some(row) => {
                    d = row.default_dungeon_floor;
                    z = row.id as i32;
                    c = -2;
                }
            }
        }
        s.zone = -1;
        s.dungeon_map = d;
        s.direct = if c == -2 { z } else { -1 };
        s.continent = c;
        self.rebuild_lists();
    }

    /// `0x50f490`, the refresh the data edges run: the setter over the current cells.
    fn refresh(&mut self) {
        let s = self.selection;
        if s.direct == -1 {
            self.set_map(s.continent, s.zone, -1);
        } else {
            self.set_map(s.continent, s.direct, s.dungeon_map);
        }
    }

    /// The current-zone lookup (`0x547170`): the player's continent and zone, else the row
    /// of the instance map on the floor under the player, else the zone holding the instance's
    /// entrance; `(-2, -1, -1)` is the cosmic sheet. `player` is read at the call.
    pub(crate) fn current_zone(&self, player: Option<WorldMapPlayer>) -> (i32, i32, i32) {
        let Some(player) = player else {
            return (-1, -1, -1);
        };
        let (t, t_dungeon) = self.transform(player.pos);
        let found = self
            .catalog
            .continents
            .iter()
            .position(|c| c.map_id == t.map);
        let Some(ci) = found else {
            if let Some(orphan) = self
                .catalog
                .orphans
                .iter()
                .find(|o| o.map_id == player.pos.map)
            {
                // The floor under the player when positive (`0x5474db`), else the transform's
                // row, else the lookup's own answer.
                let floor = self.player_floor(orphan.map_id, &player);
                let dungeon = if floor < 1 && t_dungeon != 0 {
                    t_dungeon as i32
                } else {
                    floor
                };
                return (-2, orphan.id as i32, dungeon);
            }
            if let Some(&entrance) = self
                .catalog
                .entrances
                .get(&t.map)
                .filter(|e| has_rect((e.x, e.y, 0.0, 0.0)))
            {
                let (e, _) = self.transform(entrance);
                if let Some(ci) = self
                    .catalog
                    .continents
                    .iter()
                    .position(|c| c.map_id == e.map)
                {
                    let fx = 0.5 - e.x * GRID_K;
                    let fy = 0.5 - e.y * GRID_K;
                    if (0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy) {
                        let cell = (fy * 128.0) as i32 - (fx * -128.0) as i32 * 128;
                        let zi = usize::try_from(cell)
                            .ok()
                            .and_then(|i| self.catalog.continents[ci].zone_grid.get(i))
                            .copied()
                            .unwrap_or(0);
                        if zi != 0 {
                            return (ci as i32, i32::from(zi) - 1, -1);
                        }
                    }
                    return self.zone_of(ci, player.zone, &player);
                }
            }
            return (-2, -1, -1);
        };
        self.zone_of(ci, player.zone, &player)
    }

    /// `0x547170`'s zone walk, as the setter's three cells: the row of the player's zone with a
    /// rect; a rectless row opens directly on the floor under the player when one resolves
    /// (`0x5478da`), else leaves its parent; zone -1 is the continent map.
    fn zone_of(&self, ci: usize, area: u32, player: &WorldMapPlayer) -> (i32, i32, i32) {
        let zones = &self.catalog.continents[ci].zones;
        let mut found = -1;
        for z in zones.iter().filter(|z| z.area_id == area) {
            if z.has_rect() {
                found = zones
                    .iter()
                    .position(|r| r.id == z.id)
                    .map_or(-1, |i| i as i32);
                break;
            }
            let floor = self.player_floor(z.map_id, player);
            if floor >= 0 {
                return (-2, z.id as i32, floor);
            }
            if z.parent_world_map_id != 0 {
                if let Some(i) = zones.iter().position(|r| r.id == z.parent_world_map_id) {
                    found = i as i32;
                }
            }
        }
        (ci as i32, found, -1)
    }

    /// The overlay pre-search (`0x545110`): a revealed overlay whose hit rect holds the cursor,
    /// edges inclusive, names its first area; a nameless one is walked past.
    fn overlay_hover(&self, x: f32, y: f32) -> Option<String> {
        self.overlays
            .iter()
            .filter_map(|&slot| self.overlay_view(slot))
            .find_map(|o| {
                let (top, left, bottom, right) = o.hit_rect;
                let (xlo, xhi) = (left as f32 * 0.000_998_004, right as f32 * 0.000_998_004);
                let (ylo, yhi) = (top as f32 * 0.001_497_006, bottom as f32 * 0.001_497_006);
                let inside = xhi - xlo != 0.0
                    && yhi - ylo != 0.0
                    && (xlo..=xhi).contains(&x)
                    && (ylo..=yhi).contains(&y);
                if inside {
                    o.area_name.clone()
                } else {
                    None
                }
            })
    }

    /// `0x544420`: the row under the cursor; a continent's on the Azeroth sheet, a zone's through
    /// the grid, never the displayed zone itself.
    fn hover_row(&self, x: f32, y: f32) -> Option<WorldMapZoneView> {
        let s = self.selection;
        match s.continent {
            -2 => None,
            -1 => self
                .catalog
                .continents
                .iter()
                .find(|c| {
                    c.sheet.is_some_and(|sh| {
                        let (u0, v0, u1, v1) = sh.rect();
                        sh.clickable && (u0..=u1).contains(&x) && (v0..=v1).contains(&y)
                    })
                })
                .map(WorldMapContinentView::row),
            c => {
                let cont = self.continent(c)?;
                let zi = self.grid_zone(x, y)?;
                if s.zone >= 0 && i32::from(zi) - 1 == s.zone {
                    return None;
                }
                cont.zones.get(zi as usize - 1).cloned()
            }
        }
    }

    /// `UpdateMapHighlight`'s answer (`0x545110`).
    fn highlight(&self, x: f32, y: f32) -> Hover {
        if self.selection.zone >= 0 {
            if let Some(name) = self.overlay_hover(x, y) {
                return Hover::Name(Some(name));
            }
        }
        let Some(row) = self.hover_row(x, y) else {
            return Hover::Miss;
        };
        if self.selection.zone >= 0 {
            return Hover::Name(Some(row.name).filter(|n| !n.is_empty()));
        }
        if !row.has_rect() {
            return Hover::Miss;
        }
        let name = Some(row.name.clone()).filter(|n| !n.is_empty());
        let file = row.map_file.clone();
        let continent_row = row.area_id == 0;
        let sheet = continent_row
            .then(|| {
                self.catalog
                    .continents
                    .iter()
                    .find(|c| c.map_id == row.map_id)
                    .and_then(|c| c.sheet)
            })
            .flatten();
        let (w, h, dim) = if continent_row {
            match sheet {
                Some(sh) => {
                    let w = (sh.tiles.1 as i64 - sh.tiles.0 as i64 + 1) as f32;
                    let h = (sh.tiles.3 as i64 - sh.tiles.2 as i64 + 1) as f32;
                    (w, h, ((h * 512.0) / w) as i64 as u32)
                }
                None => (64.0, 64.0, 0x80),
            }
        } else {
            let (l, r, t, b) = row.loc_rect;
            let (w, h) = (l - r, t - b);
            (w, h, ((h * 128.0) / w) as i64 as u32)
        };
        let pot = highlight_pot(dim);
        if continent_row {
            let (tpx, tpy) = if w <= h { (w / h, 1.0) } else { (1.0, h / w) };
            let geometry = sheet.map(|sh| {
                let s = sh.scale;
                let sx = (31.3125 - s * 32.0) + sh.tiles.0 as f32 * s + sh.offset.0;
                let sy = sh.tiles.2 as f32 * s + (20.875 - s * 32.0) + sh.offset.1;
                [
                    f64::from(s * w * SHEET_U),
                    f64::from(s * h * SHEET_V),
                    f64::from(sx * SHEET_U),
                    f64::from(sy * SHEET_V),
                ]
            });
            return Hover::Highlight {
                name,
                file,
                tex_pct: (f64::from(tpx), f64::from(tpy)),
                geometry: geometry.unwrap_or_default(),
            };
        }
        let tex_pct_y = f64::from(dim as f32 / pot as f32);
        let shown = row.shown_map();
        let geometry = self
            .catalog
            .continents
            .iter()
            .find(|c| c.map_id == shown)
            .map(|c| {
                let (cl, cr, ct, cb) = c.loc_rect;
                let (zl, _, zt, _) = row.loc_rect;
                let (zt, zl) = if row.display_map_id < 0 {
                    (zt, zl)
                } else {
                    let (p, _) = self.transform(WorldMapPoint::flat(row.map_id, zt, zl));
                    (p.x, p.y)
                };
                let rx = 1.0 / (cl - cr);
                let ry = 1.0 / (ct - cb);
                [
                    f64::from(rx * w),
                    f64::from(ry * h),
                    f64::from(rx * (cl - zl)),
                    f64::from(ry) * f64::from(ct - zt),
                ]
            })
            .unwrap_or_default();
        Hover::Highlight {
            name,
            file,
            tex_pct: (1.0, tex_pct_y),
            geometry,
        }
    }
}

/// `0x545110`'s texture-height round-up: the low byte to a power of two, the high bits kept past
/// 256 with one more page.
fn highlight_pot(dim: u32) -> u32 {
    let low = dim & 0xff;
    if low == 0 {
        return dim;
    }
    let mut pot = low;
    if low & (low - 1) != 0 {
        pot = 1 << (32 - low.leading_zeros());
    }
    if dim > 0x100 {
        pot += 0x100 + (dim & !0xff);
    }
    pot
}

/// `GetMapInfo`'s second and third values (`0x543cd0`, `0x544ca0`): the art's height at 1002
/// wide, and that with its low byte rounded up to a power of two.
fn texture_height(wm: &WorldMapState) -> (u32, u32) {
    let Some(row) = wm.row(wm.current_id()) else {
        return (0, 0);
    };
    let (w, h) = if let Some(d) = wm.dungeon(wm.current_dungeon()) {
        (d.y.1 - d.y.0, d.x.1 - d.x.0)
    } else if wm.selection.zone == -1 {
        match wm
            .catalog
            .continents
            .iter()
            .find(|c| c.map_id == row.map_id)
            .and_then(|c| c.sheet)
        {
            Some(sh) => (
                (sh.tiles.1 as i64 - sh.tiles.0 as i64 + 1) as f32,
                (sh.tiles.3 as i64 - sh.tiles.2 as i64 + 1) as f32,
            ),
            None => return (0, 0),
        }
    } else {
        let (l, r, t, b) = row.loc_rect;
        (l - r, t - b)
    };
    if w == 0.0 || h == 0.0 {
        return (0, 0);
    }
    let height = ((h * 1002.0) / w) as i64 as u32;
    let mut low = height & 0xff;
    if low & low.wrapping_sub(1) != 0 {
        low = 1 << (32 - low.leading_zeros());
    }
    (height, (height & !0xff) + low)
}

/// What `UpdateMapHighlight` answers.
enum Hover {
    Highlight {
        name: Option<String>,
        file: String,
        tex_pct: (f64, f64),
        geometry: [f64; 4],
    },
    Name(Option<String>),
    Miss,
}

impl super::UiScript {
    /// Pushes the catalog before any interface file runs; the selection is re-applied over it.
    pub fn set_world_map_catalog(&mut self, catalog: WorldMapCatalog) {
        let mut model = self.model_mut();
        model.worldmap.catalog = catalog;
        model.worldmap.chunk_cache.take();
        model.worldmap.refresh();
        signal_update(&mut model);
    }

    /// The world-state handler's map refresh (`0x5269c5`, `0x526a0b`): the setter over the current cells rebuilds the landmarks against the live values and signals `WORLD_MAP_UPDATE` before it returns (`0x50f490`, `0x546310`).
    pub fn refresh_world_map(&mut self) {
        self.model_mut().worldmap.refresh();
        self.fire_event("WORLD_MAP_UPDATE", Vec::new());
    }

    /// Sets the world-state values the POI gates and icons read where no live view lends them; a change refreshes the map.
    pub fn set_world_map_world_states(&mut self, states: HashMap<u32, i32>) {
        let mut model = self.model_mut();
        if model.worldmap.world_states != states {
            model.worldmap.world_states = states;
            model.worldmap.refresh();
            signal_update(&mut model);
        }
    }

    /// The explored words' watch (`0x5470d0`): the setter over the current cells rebuilds the landmarks against the live words and signals `WORLD_MAP_UPDATE` before it returns (`0x546310`).
    pub fn world_map_explored_moved(&mut self) {
        self.refresh_world_map();
    }

    /// The gossip point's handler (`0x58a870`, calling `0x7f4870` at `0x58a8e0`): the point stands, then the map is set again over its current cells (`0x7f490f` -> `0x546310`), which signals `WORLD_MAP_UPDATE`.
    pub fn world_map_gossip_poi_set(&mut self) {
        self.refresh_world_map();
    }

    /// The four selection cells.
    pub fn world_map_selection(&self) -> WorldMapSelection {
        self.model_ref().worldmap.selection
    }

    /// A world position on the displayed map, `(0, 0)` off it, as `GetPlayerMapPosition` answers.
    pub fn world_map_project(&self, p: WorldMapPoint) -> (f32, f32) {
        self.model_ref().worldmap.blip(Some(p))
    }

    /// The displayed row's world rect `(map, left, right, top, bottom)`, for a click's way back.
    pub fn world_map_displayed_rect(&self) -> Option<(u32, (f32, f32, f32, f32))> {
        let model = self.model_ref();
        let wm = &model.worldmap;
        if wm.selection.continent == -1 {
            return None;
        }
        wm.row_place(wm.current_id())
    }

    /// The zone feedback's call with no cached zone (`0x5204f9` into `0x547170`): the player's map
    /// set, its `WORLD_MAP_UPDATE` signalled before the setter returns (`0x546310`). The lookup
    /// keys on the zone the feedback wrote just before (`0x5204e4`, read at `0x547850`).
    pub fn sync_world_map_to_player_zone(&mut self) {
        let player = super::read_live(|l| l.world_map_player()).flatten();
        {
            let mut model = self.model_mut();
            let (c, z, d) = model.worldmap.current_zone(player);
            model.worldmap.set_map(c, z, d);
        }
        self.fire_event("WORLD_MAP_UPDATE", Vec::new());
    }

    /// The map UV at UI point `(x, y)`, or `None` off the art, normalized over `WorldMapButton`
    /// as `WorldMapButton_OnClick` does. A pure query for the app's dev map-jump.
    pub fn world_map_uv_at(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let id = self.hit_test(x, y)?;
        let model = self.model_ref();
        let hit = model.id_to_frame.get(&id).copied()?;
        let mut fh = hit;
        while model.arena.frame(fh)?.name.as_deref() != Some("WorldMapButton") {
            fh = model.arena.frame(fh)?.parent?;
        }
        let r = model.resolved.get(&fh)?;
        let (w, h) = (r.right - r.left, r.top - r.bottom);
        (w > 0.0 && h > 0.0).then(|| ((x - r.left) / w, (r.top - y) / h))
    }
}

fn signal_update(model: &mut crate::script::ModelGuard<'_>) {
    model.raise("WORLD_MAP_UPDATE", Vec::new());
}

/// Runs the setter from a Lua verb and fires `WORLD_MAP_UPDATE` before the verb returns, as
/// `0x546310` signals synchronously.
pub(super) fn set_map_now(lua: &Lua, c: i32, z: i32, d: i32) {
    crate::script::model_mut_of(lua).worldmap.set_map(c, z, d);
    super::tick::fire_event_into(lua, "WORLD_MAP_UPDATE", Vec::new());
}

impl WorldMapState {
    /// A world state's value at the call, 0 for one never seen (`0x548d10`); the set values stand in where no live view lends the table.
    pub(crate) fn world_state(&self, id: u32) -> i32 {
        super::read_live(|l| l.world_state(id))
            .flatten()
            .unwrap_or_else(|| self.stored_world_state(id))
    }

    /// The set value, 0 for one never set: what stands in where no live view lends the table.
    fn stored_world_state(&self, id: u32) -> i32 {
        self.world_states.get(&id).copied().unwrap_or(0)
    }

    /// `QuestMapUpdateAllQuests`' gate (`0x5e63d0`): a zone, the direct sheet or a dungeon floor
    /// is displayed, never a continent or the Azeroth sheet.
    pub(crate) fn quest_poi_gate(&self) -> bool {
        let s = self.selection;
        (self.row(self.current_id()).is_some() && (s.zone != -1 || s.continent == -2))
            || self.dungeon(self.current_dungeon()).is_some()
    }

    /// Whether a quest POI region shows on the displayed map, the POI update's inner test
    /// (`0x5e5a50`): on a dungeon floor the dungeon-map visibility test (`0x5e0180`), else the
    /// region's own-area bind (`0x5e5ba1`) and the current-map test (`0x5e0110`). `None` when no
    /// area or floor is displayed, which counts nothing.
    pub(crate) fn quest_poi_shown(&self, poi: &QuestPoiPlace) -> Option<bool> {
        let at = WorldMapPoint::flat(poi.map, poi.x, poi.y);
        let on = |(uv, outland): ((f32, f32), bool)| !outland && (uv.0 * uv.1).abs() >= 0.001;
        if let Some(d) = self.dungeon(self.current_dungeon()) {
            // The dungeon-map test projects onto the displayed floor itself (`0x5e0180`).
            return Some(
                d.map_id == poi.map
                    && d.floor_index == poi.floor
                    && on(self.project_on(at, d.id as i32)),
            );
        }
        let id = self.current_id();
        let row = self.row(id)?;
        if poi.flags & 0x4 != 0 && i64::from(poi.area) != i64::from(id) {
            return Some(false);
        }
        Some(row.map_id == poi.map && on(self.project(at)))
    }

    /// The quest POI distance's per-region term (`0x5e3b90`): the floor delta to the displayed
    /// floor and the squared distance from the player, read at the call, for a region whose own
    /// area is on the player's map.
    pub(crate) fn quest_poi_distance(&self, poi: &QuestPoiPlace) -> Option<(i32, f32)> {
        let player = super::read_live(|l| l.world_map_player()).flatten()?;
        let area = self.row(i32::try_from(poi.area).ok()?)?;
        if area.map_id != player.pos.map {
            return None;
        }
        let floor = self
            .dungeon(self.current_dungeon())
            .map_or(0, |d| d.floor_index);
        let (dx, dy) = (player.pos.x - poi.x, player.pos.y - poi.y);
        Some(((floor - poi.floor).abs(), dx * dx + dy * dy))
    }
}

/// The displayed map as the quest icon update reads it (`0x5e2eb0`): a dungeon floor, else an
/// area row with its loc rect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum QuestIconFrame {
    Dungeon,
    Area { loc_rect: (f32, f32, f32, f32) },
}

impl WorldMapState {
    /// The icon update's frame, `None` with no dungeon floor and no area row displayed.
    pub(crate) fn quest_icon_frame(&self) -> Option<QuestIconFrame> {
        if self.dungeon(self.current_dungeon()).is_some() {
            return Some(QuestIconFrame::Dungeon);
        }
        let row = self.row(self.current_id())?;
        Some(QuestIconFrame::Area {
            loc_rect: row.loc_rect,
        })
    }

    /// The displayed row's `Map.dbc` id, `None` with no row, the blob build's area (`0x58f1a0`).
    pub(crate) fn quest_blob_area(&self) -> Option<u32> {
        self.row(self.current_id()).map(|r| r.map_id)
    }

    /// The displayed row and dungeon floor ids, the blob paint's cache key.
    pub(crate) fn quest_blob_display(&self) -> (i32, i32) {
        (self.current_id(), self.current_dungeon())
    }

    /// A world point on the displayed map as `(u, v)`, and the Outland flag (`0x544140`).
    pub(crate) fn quest_project(&self, map: u32, x: f32, y: f32) -> ((f32, f32), bool) {
        self.project(WorldMapPoint::flat(map, x, y))
    }

    /// [`Self::quest_project`] onto the displayed floor where one is displayed, as
    /// `QuestPOIGetIconInfo` passes it in (`0x5e0590`).
    pub(crate) fn quest_icon_project(&self, map: u32, x: f32, y: f32) -> ((f32, f32), bool) {
        let floor = self
            .dungeon(self.current_dungeon())
            .map_or(0, |d| d.id as i32);
        self.project_on(WorldMapPoint::flat(map, x, y), floor)
    }

    /// The player's map position at the call, the icon update's distance origin.
    pub(crate) fn player_point(&self) -> Option<WorldMapPoint> {
        super::read_live(|l| l.world_map_player())
            .flatten()
            .map(|p| p.pos)
    }

    /// `GetQuestWorldMapAreaID`'s move to the player's zone (`0x5e2b9c`); the caller fires the
    /// setter's `WORLD_MAP_UPDATE`.
    pub(crate) fn set_to_player_zone(&mut self) {
        let player = super::read_live(|l| l.world_map_player()).flatten();
        let (c, z, d) = self.current_zone(player);
        self.set_map(c, z, d);
    }

    /// The displayed row's `(id, map)` and the displayed floor, 0 off a dungeon floor
    /// (`0x5e2b80`-`0x5e2bc6`).
    pub(crate) fn quest_area_here(&self) -> Option<(u32, u32, i32)> {
        let row = self.row(self.current_id())?;
        let floor = self
            .dungeon(self.current_dungeon())
            .map_or(0, |d| d.floor_index);
        Some((row.id, row.map_id, floor))
    }

    /// A `WorldMapArea` row's map by id.
    pub(crate) fn area_map(&self, id: u32) -> Option<u32> {
        self.row(i32::try_from(id).ok()?).map(|r| r.map_id)
    }

    /// The first `WorldMapArea` row whose `AreaTable` id is `area`, the lowest id, as the table
    /// walk meets it.
    pub(crate) fn area_row_for(&self, area: u32) -> Option<u32> {
        self.catalog
            .continents
            .iter()
            .flat_map(|c| std::iter::once(c.row()).chain(c.zones.iter().cloned()))
            .chain(self.catalog.orphans.iter().cloned())
            .filter(|r| r.area_id == area)
            .map(|r| r.id)
            .min()
    }
}

/// Where a quest POI region sits: its map, area row, floor, flags and outline centre.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct QuestPoiPlace {
    pub(crate) map: u32,
    pub(crate) area: u32,
    pub(crate) floor: i32,
    pub(crate) flags: u32,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

pub(super) fn with_map<R>(lua: &Lua, f: impl FnOnce(&WorldMapState) -> R) -> R {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    f(&model.worldmap)
}

fn pair(uv: (f32, f32)) -> (f64, f64) {
    (f64::from(uv.0), f64::from(uv.1))
}

/// The index argument of `GetMapZones`, `ClickLandmark`, `GetMapLandmarkInfo` and
/// `GetMapOverlayInfo`: `is-number` or the usage, then the inline cast under the chop control word
/// (`0x544bdd`, `0x546f40`, `0x545a7d`, `0x545cce`: truncation, the qword's low dword).
fn index_arg(lua: &Lua, v: Value, usage: &'static str) -> mlua::Result<i64> {
    super::binding_abi::chop_arg(lua, v, usage).map(i64::from)
}

fn string(lua: &Lua, s: &str) -> mlua::Result<Value> {
    Ok(Value::String(lua.create_string(s)?))
}

/// Register the world-map globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // GetMapContinents() → each continent's `Map.dbc` name, in catalog order (`0x544b20`).
    g.set(
        "GetMapContinents",
        lua.create_function(|lua, ()| {
            let names = with_map(lua, |wm| {
                wm.catalog
                    .continents
                    .iter()
                    .map(|c| c.name.clone())
                    .collect::<Vec<_>>()
            });
            names
                .iter()
                .map(|n| string(lua, n))
                .collect::<mlua::Result<MultiValue>>()
        })?,
    )?;

    // GetMapZones(continent) → the zone names; the bound is unsigned, so 0 or a negative answers
    // none (`0x544b90`).
    g.set(
        "GetMapZones",
        lua.create_function(|lua, c: Value| {
            let c = index_arg(lua, c, "Usage: GetMapZones(continentIndex)")?;
            let names = with_map(lua, |wm| {
                wm.continent((c - 1) as i32)
                    .map(|cont| cont.zones.iter().map(|z| z.name.clone()).collect())
                    .unwrap_or_else(Vec::new)
            });
            names
                .iter()
                .map(|n| string(lua, n))
                .collect::<mlua::Result<MultiValue>>()
        })?,
    )?;

    // GetCurrentMapContinent() (`0x544d40`): a selected floor's continent, else the cell plus one,
    // so the Azeroth sheet is 0 and a direct row or the cosmic sheet -1.
    g.set(
        "GetCurrentMapContinent",
        lua.create_function(|lua, ()| {
            Ok(with_map(lua, |wm| {
                wm.dungeon(wm.current_dungeon())
                    .and_then(|d| {
                        wm.catalog
                            .continents
                            .iter()
                            .position(|c| c.map_id == d.map_id)
                    })
                    .map_or(i64::from(wm.selection.continent) + 1, |i| i as i64 + 1)
            }))
        })?,
    )?;

    // GetCurrentMapZone() (`0x544e80`): with no zone cell, the displayed row's place among the
    // zones of the continent on its map, else 0; otherwise the cell plus one.
    g.set(
        "GetCurrentMapZone",
        lua.create_function(|lua, ()| {
            Ok(with_map(lua, |wm| {
                let s = wm.selection;
                if s.zone >= 0 {
                    return i64::from(s.zone) + 1;
                }
                let id = match wm.continent(s.continent) {
                    Some(c) => c.id as i32,
                    None => s.direct,
                };
                wm.row(id)
                    .and_then(|row| {
                        wm.catalog
                            .continents
                            .iter()
                            .filter(|c| c.map_id == row.map_id)
                            .find_map(|c| c.zones.iter().position(|z| z.id == row.id))
                    })
                    .map_or(0, |i| i as i64 + 1)
            }))
        })?,
    )?;

    // GetCurrentMapAreaID() (`0x544e10`): the displayed row's id plus one, 0 for none.
    g.set(
        "GetCurrentMapAreaID",
        lua.create_function(|lua, ()| Ok(with_map(lua, |wm| i64::from(wm.current_id()) + 1)))?,
    )?;

    // SetMapZoom(continent [, zone]) (`0x5469e0`): both truncated and less one; a continent past
    // the catalog or below the cosmic sheet raises.
    g.set(
        "SetMapZoom",
        lua.create_function(|lua, (c, z): (Value, Value)| {
            const USAGE: &str = "Usage: SetMapZoom(continentIndex [,zoneIndex])";
            let c = ftol_arg(lua, c, USAGE)?.wrapping_sub(1);
            let n = with_map(lua, |wm| wm.catalog.continents.len());
            if !(c < 1 || (c as u32 as usize) < n) || c < -2 {
                return Err(mlua::Error::RuntimeError(format!(
                    "{USAGE} .. requested continent out of bounds"
                )));
            }
            let z = match lua.coerce_number(z)? {
                Some(z) => (z as i64 as i32).wrapping_sub(1),
                None => -1,
            };
            set_map_now(lua, c, z, -1);
            Ok(())
        })?,
    )?;

    // SetMapByID(id) (`0x546c50`): a raw `WorldMapArea` id, the one `GetCurrentMapAreaID`
    // answers less one. A row on a continent's map selects through it; else its floor.
    g.set(
        "SetMapByID",
        lua.create_function(|lua, id: Value| {
            let id = ftol_arg(lua, id, "Usage: SetMapByID(mapID)")?;
            let target = with_map(lua, |wm| {
                let row = wm.row(id)?;
                for (ci, c) in wm.catalog.continents.iter().enumerate() {
                    if c.map_id != row.shown_map() {
                        continue;
                    }
                    if row.default_dungeon_floor > 0 {
                        return Some((-2, row.id as i32, row.default_dungeon_floor));
                    }
                    if row.area_id == 0 {
                        return Some((ci as i32, -1, -1));
                    }
                    if let Some(zi) = c.zones.iter().position(|z| z.id == row.id) {
                        return Some((ci as i32, zi as i32, -1));
                    }
                }
                if row.default_dungeon_floor == -1 {
                    return Some((-2, id, -1));
                }
                let first_floor = wm
                    .catalog
                    .dungeon_maps
                    .iter()
                    .find(|d| d.map_id == row.map_id && d.floor_index == 1);
                Some((-2, id, first_floor.map_or(-1, |d| d.id as i32)))
            });
            match target {
                Some((c, z, d)) => {
                    set_map_now(lua, c, z, d);
                    Ok(Some(true))
                }
                None => Ok(None),
            }
        })?,
    )?;

    // ZoomOut() (`0x546a90`): from a floor or a direct row to its parent zone.
    g.set(
        "ZoomOut",
        lua.create_function(|lua, ()| {
            let target = with_map(lua, |wm| {
                let s = wm.selection;
                let parent = if s.direct == -1 || s.dungeon_map < 1 {
                    if s.continent != -2 {
                        return None;
                    }
                    let row = wm.row(wm.current_id())?;
                    let mut parent = row.parent_world_map_id;
                    if parent == 0 {
                        for d in &wm.catalog.dungeon_maps {
                            if d.map_id == row.map_id && d.floor_index == 1 {
                                parent = d.parent_world_map_id;
                            }
                        }
                    }
                    parent
                } else {
                    wm.dungeon(s.dungeon_map)?.parent_world_map_id
                };
                let prow = wm.row(parent as i32)?;
                wm.catalog
                    .continents
                    .iter()
                    .enumerate()
                    .find_map(|(ci, c)| {
                        (c.map_id == prow.map_id)
                            .then(|| c.zones.iter().position(|z| z.id == prow.id))
                            .flatten()
                            .map(|zi| (ci as i32, zi as i32))
                    })
            });
            if let Some((c, z)) = target {
                set_map_now(lua, c, z, -1);
            }
            Ok(())
        })?,
    )?;

    // IsZoomOutAvailable() (`0x545050`): false only on a direct row with no floor, no parent and
    // no terrain floor, the cosmic sheet included.
    g.set(
        "IsZoomOutAvailable",
        lua.create_function(|lua, ()| {
            Ok(with_map(lua, |wm| {
                if wm.dungeon(wm.current_dungeon()).is_some() || wm.selection.continent != -2 {
                    return true;
                }
                match wm.row(wm.current_id()) {
                    None => false,
                    Some(r) if r.default_dungeon_floor == -1 => true,
                    Some(r) => wm.row(r.parent_world_map_id as i32).is_some(),
                }
            }))
        })?,
    )?;

    // SetMapToCurrentZone() (`0x547c10`): the resolver into the setter, the player read at the call (`0x547170`).
    g.set(
        "SetMapToCurrentZone",
        lua.create_function(|lua, ()| {
            let player = super::live::read_live(|l| l.world_map_player()).flatten();
            let (c, z, d) = with_map(lua, |wm| wm.current_zone(player));
            set_map_now(lua, c, z, d);
            Ok(())
        })?,
    )?;

    // GetCurrentMapDungeonLevel() (`0x544fc0`): the floor's index, plus one on a row whose floor
    // 0 is the terrain.
    g.set(
        "GetCurrentMapDungeonLevel",
        lua.create_function(|lua, ()| {
            Ok(with_map(lua, |wm| {
                let level = wm
                    .dungeon(wm.current_dungeon())
                    .map_or(0, |d| d.floor_index);
                let terrain = wm
                    .row(wm.selection.direct)
                    .is_some_and(|r| r.default_dungeon_floor == -1);
                i64::from(level) + i64::from(terrain)
            }))
        })?,
    )?;

    // GetNumDungeonMapLevels() (`0x546190`): the distinct floors on the direct row's map, plus
    // its terrain floor.
    g.set(
        "GetNumDungeonMapLevels",
        lua.create_function(|lua, ()| {
            Ok(with_map(lua, |wm| {
                let Some(row) = wm.row(wm.selection.direct) else {
                    return 0;
                };
                if wm.selection.continent >= 0 && wm.current_id() != wm.selection.direct {
                    return 0;
                }
                let mut seen = 0u32;
                let mut n = 0i64;
                for d in wm
                    .catalog
                    .dungeon_maps
                    .iter()
                    .filter(|d| d.map_id == row.map_id)
                {
                    let bit = 1u32.wrapping_shl(d.floor_index as u32);
                    if seen & bit == 0 {
                        seen |= bit;
                        n += 1;
                    }
                }
                n + i64::from(row.default_dungeon_floor == -1)
            }))
        })?,
    )?;

    // SetDungeonMapLevel(level) (`0x547b80`, `0x547a70`): level 0 is the terrain floor where the
    // row has one; else the run of the map's rows holding that floor index.
    g.set(
        "SetDungeonMapLevel",
        lua.create_function(|lua, level: Value| {
            let level = ftol_arg(lua, level, "Usage: SetDungeonMapLevel(level)")?;
            let target = with_map(lua, |wm| {
                let s = wm.selection;
                let row = wm.row(s.direct)?;
                let level = if row.default_dungeon_floor == -1 {
                    level.wrapping_sub(1)
                } else {
                    level
                };
                if level < 0 || (row.default_dungeon_floor != -1 && level < 1) {
                    return None;
                }
                if s.continent >= 0 && wm.current_id() != s.direct {
                    return None;
                }
                if level == 0 {
                    return Some((-2, row.id as i32, -1));
                }
                let mut run = false;
                for d in &wm.catalog.dungeon_maps {
                    if d.map_id == row.map_id {
                        if d.floor_index == level {
                            return (d.id >= 1).then_some((s.continent, s.direct, d.id as i32));
                        }
                        run = true;
                    } else if run {
                        return None;
                    }
                }
                None
            });
            if let Some((c, z, d)) = target {
                set_map_now(lua, c, z, d);
            }
            Ok(())
        })?,
    )?;

    // ClickLandmark(mapLinkID) (`0x546ef0`): a `DungeonMap` row opens on the first orphan of its map.
    g.set(
        "ClickLandmark",
        lua.create_function(|lua, link: Value| {
            let link = index_arg(lua, link, "Usage: ClickLandmark(mapLinkID)")? as i32;
            let target = with_map(lua, |wm| {
                let d = wm.dungeon(link)?;
                wm.catalog
                    .orphans
                    .iter()
                    .find(|o| o.map_id == d.map_id)
                    .map(|o| o.id as i32)
            });
            if let Some(id) = target {
                set_map_now(lua, -2, id, link);
            }
            Ok(())
        })?,
    )?;

    // DungeonUsesTerrainMap() (`0x544c40`): 1 on a direct row whose floor 0 is the terrain.
    g.set(
        "DungeonUsesTerrainMap",
        lua.create_function(|lua, ()| {
            Ok(with_map(lua, |wm| {
                wm.row(wm.selection.direct)
                    .is_some_and(|r| r.default_dungeon_floor == -1)
                    .then_some(1)
            }))
        })?,
    )?;

    // GetMapInfo() → the art folder (nil on the Azeroth and cosmic sheets) and the art height
    // twice, the second rounded (`0x544ca0`).
    g.set(
        "GetMapInfo",
        lua.create_function(|lua, ()| {
            let (file, (h, hpot)) = with_map(lua, |wm| {
                (
                    wm.row(wm.current_id()).map(|r| r.map_file),
                    texture_height(wm),
                )
            });
            let file = match file {
                Some(f) => string(lua, &f)?,
                None => Value::Nil,
            };
            Ok((file, i64::from(h), i64::from(hpot)))
        })?,
    )?;

    // GetPlayerMapPosition(unit) (`0x545880`): the token resolved at the call (`0x5458c1` ->
    // `0x60c1c0`, `0x60abf0`, 0 on failure), kept for the active player, a party member
    // (`0x5458e2`) or a raid member (`0x5458f2`), then that unit's position projected now
    // (`0x54590e` -> `0x5444f0`), the Outland map hidden.
    g.set(
        "GetPlayerMapPosition",
        lua.create_function(|lua, unit: Value| {
            let unit = super::binding_abi::string_arg(
                lua,
                unit,
                "Usage: GetPlayerMapPosition(\"player\")",
            )?;
            let pos = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let guid = model.token_guid(&unit).unwrap_or(0);
                let tokens = model.tokens();
                let kept = guid != 0
                    && (guid == tokens.player() || tokens.in_party(guid) || tokens.in_raid(guid));
                if kept {
                    super::live::read_live(|l| l.world_map_unit_position(guid)).flatten()
                } else {
                    None
                }
            };
            Ok(pair(with_map(lua, |wm| wm.blip(pos))))
        })?,
    )?;

    // GetCorpseMapPosition() (`0x545950`): the corpse read at the call (`0x54596e`), projected
    // at the call (`0x545989`) without the Outland hide.
    g.set(
        "GetCorpseMapPosition",
        lua.create_function(|lua, ()| {
            let corpse = super::live::read_live(|l| l.world_map_corpse()).flatten();
            Ok(pair(with_map(lua, |wm| {
                corpse.map_or((0.0, 0.0), |p| wm.project(p).0)
            })))
        })?,
    )?;

    // GetDeathReleasePosition() (`0x5459c0`): the release graveyard read at the call (`0x5459da`),
    // projected as the corpse is (`0x5459f5`).
    g.set(
        "GetDeathReleasePosition",
        lua.create_function(|lua, ()| {
            let release = super::live::read_live(|l| l.world_map_release()).flatten();
            Ok(pair(with_map(lua, |wm| {
                release.map_or((0.0, 0.0), |p| wm.project(p).0)
            })))
        })?,
    )?;

    // ProcessMapClick(x, y) (`0x5468f0`): a continent on the Azeroth sheet, a zone through the
    // grid, nothing on a direct row.
    g.set(
        "ProcessMapClick",
        lua.create_function(|lua, (x, y): (Value, Value)| {
            const USAGE: &str = "Usage: ProcessMapClick(x, y)";
            let (Some(x), Some(y)) = (lua.coerce_number(x)?, lua.coerce_number(y)?) else {
                return Err(mlua::Error::RuntimeError(USAGE.into()));
            };
            let (x, y) = (x as f32, y as f32);
            let target = with_map(lua, |wm| match wm.selection.continent {
                -2 => None,
                -1 => wm
                    .catalog
                    .continents
                    .iter()
                    .position(|c| {
                        c.sheet.is_some_and(|sh| {
                            let (u0, v0, u1, v1) = sh.rect();
                            sh.clickable && (u0..=u1).contains(&x) && (v0..=v1).contains(&y)
                        })
                    })
                    .map(|i| (i as i32, -1)),
                c => wm.grid_zone(x, y).map(|zi| (c, i32::from(zi) - 1)),
            });
            if let Some((c, z)) = target {
                set_map_now(lua, c, z, -1);
            }
            Ok(())
        })?,
    )?;

    // UpdateMapHighlight(x, y) → name, fileName, texPctX, texPctY, textureX, textureY,
    // scrollChildX, scrollChildY (`0x545110`).
    g.set(
        "UpdateMapHighlight",
        lua.create_function(|lua, (x, y): (Value, Value)| {
            const USAGE: &str = "Usage: UpdateMapHighlight(x, y)";
            let (Some(x), Some(y)) = (lua.coerce_number(x)?, lua.coerce_number(y)?) else {
                return Err(mlua::Error::RuntimeError(USAGE.into()));
            };
            let hit = with_map(lua, |wm| wm.highlight(x as f32, y as f32));
            let opt = |s: Option<String>| match s {
                Some(s) => string(lua, &s),
                None => Ok(Value::Nil),
            };
            let n = |v: f64| Value::Number(v);
            let values = match hit {
                Hover::Highlight {
                    name,
                    file,
                    tex_pct,
                    geometry,
                } => vec![
                    opt(name)?,
                    string(lua, &file)?,
                    n(tex_pct.0),
                    n(tex_pct.1),
                    n(geometry[0]),
                    n(geometry[1]),
                    n(geometry[2]),
                    n(geometry[3]),
                ],
                Hover::Name(name) => {
                    let mut v = vec![opt(name)?, Value::Nil];
                    v.extend(std::iter::repeat_n(n(0.0), 6));
                    v
                }
                Hover::Miss => {
                    let mut v = vec![Value::Nil, Value::Nil];
                    v.extend(std::iter::repeat_n(n(0.0), 6));
                    v
                }
            };
            Ok(MultiValue::from_vec(values))
        })?,
    )?;

    g.set(
        "GetNumMapLandmarks",
        lua.create_function(|lua, ()| Ok(with_map(lua, |wm| wm.landmarks.len() as i64)))?,
    )?;

    // GetMapLandmarkInfo(i) → name, description, textureIndex, x, y, mapLinkID,
    // showInBattleMap (`0x545a30`). The icon is the row's `Icon[worldState - 1]` on a marker, a
    // `Flags & 0x80` row or the continent map, else 0.
    g.set(
        "GetMapLandmarkInfo",
        lua.create_function(|lua, i: Value| {
            let i = index_arg(lua, i, "Usage: GetMapLandmarkInfo(index)")?;
            let info = with_map(lua, |wm| {
                let slot = usize::try_from(i - 1).ok()?;
                let (poi, uv, marker) = match *wm.landmarks.get(slot)? {
                    Landmark::Poi(p, uv) => (wm.catalog.pois.get(p)?.clone(), uv, false),
                    // The gossip point is read at the call (`0x545b3d`).
                    Landmark::Marker(uv) => (
                        super::live::read_live(|l| l.world_map_gossip_poi()).flatten()?,
                        uv,
                        true,
                    ),
                };
                let s = wm.selection;
                let icon = if marker || poi.flags & 0x80 != 0 || (s.zone == -1 && s.continent != -2)
                {
                    let state = match poi.world_state_id {
                        0 => 0,
                        id => {
                            let v = wm.world_state(id) - 1;
                            usize::try_from(v).ok().filter(|&v| v <= 8).unwrap_or(0)
                        }
                    };
                    poi.icons[state]
                } else {
                    0
                };
                Some((poi, uv, icon))
            });
            let Some((poi, uv, icon)) = info else {
                return Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    Value::Nil,
                    Value::Number(0.0),
                    Value::Number(0.0),
                    Value::Number(0.0),
                    Value::Nil,
                    Value::Nil,
                ]));
            };
            let description = match poi.description.is_empty() {
                true => Value::Nil,
                false => string(lua, &poi.description)?,
            };
            Ok(MultiValue::from_vec(vec![
                string(lua, &poi.name)?,
                description,
                Value::Number(f64::from(icon)),
                Value::Number(f64::from(uv.0)),
                Value::Number(f64::from(uv.1)),
                match poi.map_link {
                    0 => Value::Nil,
                    l => Value::Number(f64::from(l)),
                },
                Value::Boolean(poi.flags & 0x200 != 0),
            ]))
        })?,
    )?;

    g.set(
        "GetNumMapOverlays",
        lua.create_function(|lua, ()| Ok(with_map(lua, |wm| wm.overlays.len() as i64)))?,
    )?;

    // GetMapOverlayInfo(i) → textureName, textureWidth, textureHeight, offsetX, offsetY,
    // mapPointX, mapPointY (`0x545c80`): the setter's stored list, slot `i`.
    g.set(
        "GetMapOverlayInfo",
        lua.create_function(|lua, i: Value| {
            let i = index_arg(lua, i, "Usage: GetMapOverlayInfo(index)")?;
            let overlay = with_map(lua, |wm| {
                usize::try_from(i - 1)
                    .ok()
                    .and_then(|i| wm.overlays.get(i).copied())
                    .and_then(|slot| wm.overlay_view(slot))
                    .cloned()
            });
            let n = |v: u32| Value::Number(f64::from(v));
            let Some(o) = overlay else {
                let mut v = vec![Value::Nil];
                v.extend(std::iter::repeat_n(Value::Number(0.0), 6));
                return Ok(MultiValue::from_vec(v));
            };
            Ok(MultiValue::from_vec(vec![
                string(lua, &o.texture)?,
                n(o.width),
                n(o.height),
                n(o.offset_x),
                n(o.offset_y),
                n(o.map_point.0),
                n(o.map_point.1),
            ]))
        })?,
    )?;

    // GetWintergraspWaitTime() (`0x5435a0`): with world state 3801 set, state 4354 less the UI
    // clock, never negative; nothing otherwise. The UI clock is `time()` plus the server offset
    // (`0x548700`), which stays 0 until `SMSG_WORLD_STATE_UI_TIMER_UPDATE` is read.
    g.set(
        "GetWintergraspWaitTime",
        lua.create_function(|lua, ()| {
            let (active, end) = with_map(lua, |wm| {
                let ws = |id| wm.world_state(id);
                (ws(3801) != 0, ws(4354))
            });
            if !active {
                return Ok(MultiValue::new());
            }
            // The UI clock at the call (`0x548700`); with no view lent, the local clock alone.
            let now = super::live::read_live(|l| l.ui_time_now())
                .flatten()
                .unwrap_or_else(|| {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs() as i32)
                });
            Ok(MultiValue::from_vec(vec![Value::Number(f64::from(
                end.wrapping_sub(now).max(0),
            ))]))
        })?,
    )?;

    // CanQueueForWintergrasp() (`0x543600`): world state 4375 set, 1 or nil.
    g.set(
        "CanQueueForWintergrasp",
        lua.create_function(|lua, ()| {
            Ok(super::binding_abi::flag(with_map(lua, |wm| {
                wm.world_state(4375) != 0
            })))
        })?,
    )?;

    // The debug map verbs: `GetNumMapDebugObjects` pushes 0 (`0x608560`); `HasDebugZoneMap`,
    // `GetDebugZoneMap`, `GetMapDebugObjectInfo` and `TeleportToDebugObject` share `0x8e5250`,
    // which returns nothing.
    g.set("GetNumMapDebugObjects", lua.create_function(|_, ()| Ok(0))?)?;
    for name in [
        "HasDebugZoneMap",
        "GetDebugZoneMap",
        "GetMapDebugObjectInfo",
        "TeleportToDebugObject",
    ] {
        g.set(name, lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    }

    Ok(())
}

#[cfg(test)]
mod floor_tests {
    use super::*;

    fn state(rows: &[(u32, u32, i32, f32)]) -> WorldMapState {
        WorldMapState {
            catalog: WorldMapCatalog {
                dungeon_chunks: rows
                    .iter()
                    .map(
                        |&(map_id, wmo_group_id, dungeon_map_id, min_z)| WorldMapChunkView {
                            map_id,
                            wmo_group_id,
                            dungeon_map_id,
                            min_z,
                        },
                    )
                    .collect(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// `0x543a94`: of a group's rows, the last whose `MinZ` is at or below the height.
    #[test]
    fn the_last_row_at_or_below_the_height_wins() {
        let wm = state(&[
            (533, 9, 56, -10000.0),
            (533, 9, 57, 100.0),
            (533, 9, 58, 250.0),
        ]);
        assert_eq!(wm.floor_at(533, 9, 99.9), 56);
        assert_eq!(wm.floor_at(533, 9, 100.0), 57, "the bound is inclusive");
        assert_eq!(wm.floor_at(533, 9, 900.0), 58);
        assert_eq!(wm.floor_at(533, 9, -20000.0), -1, "under every row");
        assert_eq!(wm.floor_at(533, 9, f32::NAN), -1);
    }

    /// The walk stops where the group's run ends, and where the map's does.
    #[test]
    fn the_walk_ends_with_the_groups_run_or_the_maps() {
        let wm = state(&[
            (533, 9, 56, 0.0),
            (533, 10, 57, 0.0),
            (533, 9, 58, 0.0),
            (574, 3, 1, 0.0),
            (533, 11, 59, 0.0),
        ]);
        assert_eq!(
            wm.floor_at(533, 9, 5.0),
            56,
            "the group's second run is not read"
        );
        assert_eq!(wm.floor_at(533, 11, 5.0), -1, "nor the map's");
        assert_eq!(wm.floor_at(574, 3, 5.0), 1);
        assert_eq!(wm.floor_at(533, 12, 5.0), -1, "a group with no row");
    }

    /// `0x5439ed`: a map or a group of 0 answers -1 before any row is read.
    #[test]
    fn an_id_of_zero_answers_no_floor() {
        let wm = state(&[(0, 7, 31, 0.0), (533, 9, 56, 0.0)]);
        assert_eq!(wm.floor_at(0, 7, 5.0), -1, "map 0's rows are never reached");
        assert_eq!(wm.floor_at(533, 0, 5.0), -1);
        assert_eq!(wm.chunk_cache.get(), (0, 0), "and the cache is not touched");
    }

    /// `0x543a7a`: the map's first row is kept, and the next walk for that map starts there.
    #[test]
    fn the_walk_starts_at_the_maps_cached_first_row() {
        let wm = state(&[
            (43, 1, 28, 0.0),
            (533, 9, 56, 0.0),
            (533, 10, 57, 0.0),
            (574, 3, 1, 0.0),
        ]);
        assert_eq!(wm.floor_at(533, 10, 0.0), 57);
        assert_eq!(wm.chunk_cache.get(), (533, 1));
        assert_eq!(wm.floor_at(574, 3, 0.0), 1);
        assert_eq!(
            wm.chunk_cache.get(),
            (574, 3),
            "another map restarts from row 0"
        );
        wm.chunk_cache.set((533, 2));
        assert_eq!(
            wm.floor_at(533, 9, 0.0),
            -1,
            "rows before the cached one are not read"
        );
        assert_eq!(wm.floor_at(533, 10, 0.0), 57);
    }
}
