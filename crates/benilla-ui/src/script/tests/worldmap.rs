//! The world-map engine over a catalog shaped like 12340's: the four selection cells and their
//! one setter, which fires `WORLD_MAP_UPDATE` inside the verb that moved it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::common::script;
use crate::script::*;

/// Kalimdor, the Eastern Kingdoms, Outland and Northrend in `WorldMapArea` file order, with the
/// real row ids. Elwynn, Stormwind and map 530's Eversong are Eastern Kingdoms zones; Northrend
/// holds Crystalsong Forest and the rectless Dalaran, which opens on its first floor.
fn catalog() -> WorldMapCatalog {
    let zone = |id, name: &str, area_id, map_id, file: &str, rect| WorldMapZoneView {
        id,
        name: name.into(),
        area_id,
        map_id,
        display_map_id: -1,
        map_file: file.into(),
        loc_rect: rect,
        ..Default::default()
    };
    let sheet = |tiles, offset, clickable| {
        Some(WorldMapSheet {
            tiles,
            offset,
            scale: 0.7,
            clickable,
        })
    };
    // Cell 12735 of `Azeroth.zmp` is Goldshire, Elwynn; 8801 is where (0.5, 0.5) of Elwynn's own
    // rect lands, Stormwind.
    let mut ek_grid = vec![0u16; 128 * 128];
    ek_grid[12735] = 1;
    ek_grid[8801] = 3;
    let mut elwynn = zone(
        30,
        "Elwynn Forest",
        12,
        0,
        "Elwynn",
        (-8000.0, -10000.0, -400.0, -1900.0),
    );
    elwynn.overlays = vec![
        WorldMapOverlayView {
            texture: "Interface\\WorldMap\\Elwynn\\NORTHSHIREVALLEY".into(),
            width: 200,
            height: 176,
            offset_x: 490,
            offset_y: 200,
            map_point: (3, 4),
            explore_bits: vec![125],
            hit_rect: (200, 490, 376, 690),
            area_name: Some("Northshire Valley".into()),
            ..Default::default()
        },
        WorldMapOverlayView {
            texture: "Interface\\WorldMap\\Elwynn\\GOLDSHIRE".into(),
            always_revealed: true,
            hit_rect: (400, 300, 520, 460),
            area_name: Some("Goldshire".into()),
            ..Default::default()
        },
    ];
    let mut eversong = zone(
        462,
        "Eversong Woods",
        3430,
        530,
        "EversongWoods",
        (-4487.5, -9412.5, 11041.7, 7758.3),
    );
    eversong.display_map_id = 0;
    let mut dalaran = zone(504, "Dalaran", 4395, 571, "Dalaran", (0.0, 0.0, 0.0, 0.0));
    dalaran.default_dungeon_floor = 27;
    dalaran.parent_world_map_id = 510;
    let mut ulduar = zone(
        529,
        "Ulduar",
        4273,
        603,
        "Ulduar",
        (1583.3, -1704.2, 1168.8, -1022.9),
    );
    ulduar.default_dungeon_floor = -1;
    WorldMapCatalog {
        continents: vec![
            WorldMapContinentView {
                id: 13,
                map_id: 1,
                name: "Kalimdor".into(),
                map_file: "Kalimdor".into(),
                loc_rect: (17066.6, -19733.2, 12799.9, -11733.3),
                sheet: sheet((16, 46, 9, 52), (-20.188, 3.312), true),
                ..Default::default()
            },
            WorldMapContinentView {
                id: 14,
                map_id: 0,
                name: "Eastern Kingdoms".into(),
                map_file: "Azeroth".into(),
                loc_rect: (16000.0, -19199.9, 7466.6, -16000.0),
                sheet: sheet((26, 44, 8, 60), (16.875, -1.5), true),
                zone_grid: ek_grid,
                zones: vec![
                    elwynn,
                    eversong,
                    zone(
                        301,
                        "Stormwind City",
                        1519,
                        0,
                        "StormwindCity",
                        (-8200.0, -8900.0, -400.0, -1100.0),
                    ),
                ],
                ..Default::default()
            },
            WorldMapContinentView {
                id: 466,
                map_id: 530,
                name: "Outland".into(),
                map_file: "Expansion01".into(),
                loc_rect: (12996.0, -4468.0, 5821.4, -5821.4),
                sheet: Some(WorldMapSheet {
                    tiles: (23, 47, 15, 61),
                    offset: (14.5, -7.0),
                    scale: 0.75,
                    clickable: false,
                }),
                ..Default::default()
            },
            WorldMapContinentView {
                id: 485,
                map_id: 571,
                name: "Northrend".into(),
                map_file: "Northrend".into(),
                loc_rect: (9217.2, -8534.2, 10593.4, -1240.9),
                sheet: sheet((16, 45, 12, 33), (1.812, -6.375), true),
                zones: vec![
                    zone(
                        510,
                        "Crystalsong Forest",
                        2817,
                        571,
                        "CrystalsongForest",
                        (1443.75, -1279.17, 6929.17, 5112.5),
                    ),
                    dalaran.clone(),
                ],
                ..Default::default()
            },
        ],
        orphans: vec![dalaran, ulduar],
        dungeon_chunks: Vec::new(),
        dungeon_maps: vec![
            WorldMapDungeonView {
                id: 27,
                map_id: 571,
                floor_index: 1,
                y: (222.5, 1052.5),
                x: (5513.3, 6066.7),
                parent_world_map_id: 510,
            },
            WorldMapDungeonView {
                id: 26,
                map_id: 571,
                floor_index: 2,
                y: (352.6, 915.9),
                x: (5599.9, 5975.3),
                parent_world_map_id: 510,
            },
            WorldMapDungeonView {
                id: 70,
                map_id: 603,
                floor_index: 1,
                y: (-1000.0, 1000.0),
                x: (-1000.0, 1000.0),
                parent_world_map_id: 0,
            },
        ],
        transforms: vec![WorldMapTransformView {
            map_id: 530,
            x: (4800.0, 16000.0),
            y: (-10133.3, -2666.7),
            new_map_id: 0,
            offset: (-2400.0, 2400.0),
            new_dungeon_map_id: 0,
        }],
        entrances: HashMap::from([(
            36,
            WorldMapPoint {
                map: 0,
                x: -11208.0,
                y: 1672.0,
                z: 0.0,
            },
        )]),
        pois: vec![
            // A town: zone and continent levels.
            WorldMapPoiView {
                name: "Goldshire".into(),
                icons: [7; 9],
                pos: WorldMapPoint {
                    map: 0,
                    x: -1500.0,
                    y: -9500.0,
                    z: 0.0,
                },
                flags: 0x0d,
                area_id: 87,
                explore: WorldMapExploreGate::Bit(124),
                ..Default::default()
            },
            // A capital: every level, no gate.
            WorldMapPoiView {
                name: "Stormwind".into(),
                description: "Capital".into(),
                icons: [5; 9],
                pos: WorldMapPoint {
                    map: 0,
                    x: -800.0,
                    y: -8500.0,
                    z: 0.0,
                },
                flags: 0x1d,
                map_link: 31,
                ..Default::default()
            },
            // A world-state row, zone level only, its icon picked by the state.
            WorldMapPoiView {
                name: "Tower".into(),
                icons: [10, 11, 12, 13, 14, 15, 16, 17, 18],
                pos: WorldMapPoint {
                    map: 0,
                    x: -1000.0,
                    y: -9000.0,
                    z: 0.0,
                },
                flags: 0x284,
                world_state_id: 2372,
                ..Default::default()
            },
        ],
    }
}

/// Our guid, `"player"`'s token in the map tests' resolved world.
const ME: u64 = 0x10;

/// The world the map's verbs read at their call, the tests' own answers for the lent view.
#[derive(Clone, Debug, Default)]
struct MapWorld {
    player: Option<WorldMapPlayer>,
    words: Option<Vec<u32>>,
    corpse: Option<WorldMapPoint>,
    release: Option<WorldMapPoint>,
    gossip: Option<WorldMapPoiView>,
    /// The positions `GetPlayerMapPosition` answers, by guid (besides the player's own).
    units: HashMap<u64, WorldMapPoint>,
    /// The `party1..4` and `raid1..` roster guids, 0-based.
    party: Vec<u64>,
    raid: Vec<u64>,
}

/// The live view over a [`MapWorld`], reading it at each call.
struct MapView(Rc<RefCell<MapWorld>>);

impl LiveState for MapView {
    fn unit_flags(&self, _: u64) -> Option<u32> {
        None
    }
    fn unit_health(&self, _: u64) -> Option<u32> {
        None
    }
    fn active_player(&self) -> Option<u64> {
        self.0.borrow().player.map(|_| ME)
    }
    fn active_player_held(&self) -> bool {
        self.0.borrow().player.is_some()
    }
    fn has_control(&self) -> bool {
        true
    }
    fn far_sight(&self) -> bool {
        false
    }
    fn unit_base(&self, base: UnitBase) -> Option<u64> {
        let w = self.0.borrow();
        Some(match base {
            UnitBase::Player => {
                if w.player.is_some() {
                    ME
                } else {
                    0
                }
            }
            UnitBase::Party(row) => w.party.get(row as usize).copied().unwrap_or(0),
            UnitBase::Raid(row) => w.raid.get(row as usize).copied().unwrap_or(0),
            _ => 0,
        })
    }
    fn unit_token(&self, base: UnitBase, hops: Hops<'_>, _focus: u64) -> Option<Option<u64>> {
        if hops.is_empty() {
            Some(Some(self.unit_base(base)?))
        } else {
            Some(None)
        }
    }
    fn unit_tables(&self) -> Option<UnitGuids> {
        let w = self.0.borrow();
        let mut party = [0u64; 4];
        for (slot, &guid) in party.iter_mut().zip(&w.party) {
            *slot = guid;
        }
        Some(UnitGuids {
            player: if w.player.is_some() { ME } else { 0 },
            party,
            raid: w.raid.clone(),
            ..Default::default()
        })
    }
    fn world_map_unit_position(&self, guid: u64) -> Option<WorldMapPoint> {
        let w = self.0.borrow();
        if guid == ME {
            return w.player.map(|p| p.pos);
        }
        w.units.get(&guid).copied()
    }
    fn world_map_player(&self) -> Option<WorldMapPlayer> {
        self.0.borrow().player
    }
    fn world_map_wmo_group(&self) -> u32 {
        self.0.borrow().player.map_or(0, |p| p.wmo_group)
    }
    fn world_map_explored_words(&self) -> Option<Vec<u32>> {
        let w = self.0.borrow();
        w.player?;
        Some(w.words.clone().unwrap_or_default())
    }
    fn world_map_corpse(&self) -> Option<WorldMapPoint> {
        self.0.borrow().corpse
    }
    fn world_map_release(&self) -> Option<WorldMapPoint> {
        self.0.borrow().release
    }
    fn world_map_gossip_poi(&self) -> Option<WorldMapPoiView> {
        self.0.borrow().gossip.clone()
    }
    fn world_map_arrow_facing(&self) -> Option<f32> {
        None
    }
}

/// A VM with its map world: every call into Lua lends the world's live view.
struct MapSession {
    s: RefCell<UiScript>,
    world: Rc<RefCell<MapWorld>>,
}

impl MapSession {
    fn new(s: UiScript, world: MapWorld) -> Self {
        Self {
            s: RefCell::new(s),
            world: Rc::new(RefCell::new(world)),
        }
    }
    fn lend<R>(&self, f: impl FnOnce(&mut UiScript) -> R) -> R {
        let mut s = self.s.borrow_mut();
        let mut view = MapView(self.world.clone());
        s.with_live(&mut view, f)
    }
    fn run(&self, src: &str) -> mlua::Result<()> {
        self.lend(|s| s.run(src))
    }
    fn eval<T: mlua::FromLuaMulti>(&self, src: &str) -> mlua::Result<T> {
        self.lend(|s| s.eval::<T>(src))
    }
    fn arity(&self, expr: &str) -> mlua::Result<usize> {
        self.lend(|s| s.arity(expr))
    }
    fn tick(&self, elapsed: f32) {
        self.lend(|s| s.tick(elapsed));
    }
    fn visual_epoch(&self) -> u64 {
        self.s.borrow().visual_epoch()
    }
    fn world_map_selection(&self) -> WorldMapSelection {
        self.s.borrow().world_map_selection()
    }
    fn set_world_map_catalog(&self, catalog: WorldMapCatalog) {
        self.lend(|s| s.set_world_map_catalog(catalog));
    }
    fn set_world_map_world_states(&self, states: HashMap<u32, i32>) {
        self.lend(|s| s.set_world_map_world_states(states));
    }
    fn set_world_map_explored(&self, words: Vec<u32>) {
        self.world.borrow_mut().words = Some(words);
        self.lend(|s| s.world_map_explored_moved());
    }
    fn set_world_map_gossip_poi(&self, marker: Option<WorldMapPoiView>) {
        self.world.borrow_mut().gossip = marker;
        self.lend(|s| s.world_map_gossip_poi_set());
    }
    fn sync_world_map_to_player_zone(&self) {
        self.lend(|s| s.sync_world_map_to_player_zone());
    }
    fn set_player_world(&self, player: Option<WorldMapPlayer>) {
        self.world.borrow_mut().player = player;
    }
    fn update(&self, f: impl FnOnce(&mut MapWorld)) {
        f(&mut self.world.borrow_mut());
    }
    fn register_cvars<'a>(&self, vars: impl IntoIterator<Item = (&'a str, &'a str)>) {
        self.s.borrow().register_cvars(vars);
    }
    fn seed_quest_log(&self, state: QuestLogState) {
        self.s.borrow_mut().seed_quest_log(state);
    }
    fn apply_quest_pois(&self, pois: Vec<QuestPoiView>) {
        self.s.borrow_mut().apply_quest_pois(pois);
    }
}

fn player_at(map: u32, x: f32, y: f32, zone: u32) -> WorldMapPlayer {
    WorldMapPlayer {
        pos: WorldMapPoint::flat(map, x, y),
        zone,
        wmo_group: 0,
    }
}

fn map(s: &MapSession) -> (Option<String>, i64, i64) {
    s.eval("return GetMapInfo(), GetCurrentMapContinent(), GetCurrentMapZone()")
        .unwrap()
}

fn vm() -> MapSession {
    let world = MapWorld {
        player: Some(player_at(0, -1500.0, -9500.0, 12)),
        ..Default::default()
    };
    let s = MapSession::new(script(), world);
    s.set_world_map_catalog(catalog());
    s
}

/// The continent and zone lists, `SetMapZoom`'s levels and its bounds: 0 is the Azeroth sheet,
/// -1 the cosmic one, and past the catalog it raises.
#[test]
fn set_map_zoom_walks_the_levels_and_raises_past_the_catalog() {
    let s = vm();
    assert_eq!(
        s.eval::<Vec<String>>("return { GetMapContinents() }")
            .unwrap(),
        ["Kalimdor", "Eastern Kingdoms", "Outland", "Northrend"]
    );
    assert_eq!(
        s.eval::<Vec<String>>("return { GetMapZones(2) }").unwrap(),
        ["Elwynn Forest", "Eversong Woods", "Stormwind City"],
        "map 530's Eversong sits on the continent it is drawn on"
    );
    assert!(s
        .eval::<bool>(
            "return select('#', GetMapZones(0)) == 0 and select('#', GetMapZones(-1)) == 0"
        )
        .unwrap());
    // The index is cast inline under the chop control word (`0x544bdd`): 2.7 is 2, 1.5 is 1,
    // 2^32 + 2 keeps its low dword 2; 0.5 chops to 0 and NaN to 0.
    let zones = |s: &MapSession, c: &str| {
        s.eval::<String>(&format!("return table.concat({{ GetMapZones({c}) }}, ',')"))
            .unwrap()
    };
    for (c, same) in [
        ("2.7", "2"),
        ("1.5", "1"),
        ("2 ^ 32 + 2", "2"),
        ("0.5", "0"),
        ("0 / 0", "0"),
    ] {
        assert_eq!(zones(&s, c), zones(&s, same), "GetMapZones({c})");
    }

    s.run("SetMapZoom(2)").unwrap();
    assert_eq!(map(&s), (Some("Azeroth".into()), 2, 0));
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(map(&s), (Some("Elwynn".into()), 2, 1));
    s.run("SetMapZoom(2, 9)").unwrap();
    assert_eq!(
        map(&s),
        (Some("Azeroth".into()), 2, 0),
        "a zone past the list is none"
    );
    s.run("SetMapZoom(0)").unwrap();
    assert_eq!(map(&s), (None, 0, 0), "the Azeroth sheet");
    assert!(s.eval::<bool>("return IsZoomOutAvailable()").unwrap());
    s.run("SetMapZoom(-1)").unwrap();
    assert_eq!(map(&s), (None, -1, 0), "the cosmic sheet");
    assert!(!s.eval::<bool>("return IsZoomOutAvailable()").unwrap());
    assert_eq!(s.eval::<i64>("return GetCurrentMapAreaID()").unwrap(), 0);

    for call in ["SetMapZoom(5)", "SetMapZoom(-2)"] {
        let err = s.run(call).unwrap_err().to_string();
        assert!(
            err.contains("requested continent out of bounds"),
            "{call}: {err}"
        );
    }
    let err = s.run("SetMapZoom()").unwrap_err().to_string();
    assert!(err.contains("Usage: SetMapZoom(continentIndex [,zoneIndex])"));
}

/// `SetMapZoom`'s zone is `_ftol2` less one, as its continent (`0x546a66`): NaN and every number
/// past the i32 range are `0x7fff_ffff`, a zone past the list, where a 64-bit truncation kept
/// 2^32 + 1 as zone 1.
#[test]
fn set_map_zoom_takes_12340s_ftol_for_the_zone() {
    let s = vm();
    for (zone, want) in [
        ("1.9", (Some("Elwynn".into()), 2, 1)),
        ("'0x1'", (Some("Elwynn".into()), 2, 1)),
        ("2 ^ 32 + 1", (Some("Azeroth".into()), 2, 0)),
        ("-2 ^ 32 + 2", (Some("Azeroth".into()), 2, 0)),
        ("2 ^ 31 + 1", (Some("Azeroth".into()), 2, 0)),
        ("0 / 0", (Some("Azeroth".into()), 2, 0)),
    ] {
        s.run(&format!("SetMapZoom(2, {zone})")).unwrap();
        assert_eq!(map(&s), want, "SetMapZoom(2, {zone})");
    }
}

/// `GetCurrentMapAreaID` answers the row id plus one, which `SetMapByID` takes less one, the
/// round trip the stock window-size toggle makes; a continent row selects the continent and an
/// instance row its own map.
#[test]
fn set_map_by_id_takes_the_area_id_less_one() {
    let s = vm();
    s.run("SetMapZoom(2, 3)").unwrap();
    assert_eq!(s.eval::<i64>("return GetCurrentMapAreaID()").unwrap(), 302);
    s.run("SetMapZoom(1) SetMapByID(GetCurrentMapAreaID() - 1)")
        .unwrap();
    assert_eq!(map(&s), (Some("Kalimdor".into()), 1, 0));
    s.run("SetMapByID(301)").unwrap();
    assert_eq!(map(&s), (Some("StormwindCity".into()), 2, 3));
    s.run("SetMapByID(14)").unwrap();
    assert_eq!(map(&s), (Some("Azeroth".into()), 2, 0));

    // Ulduar: no continent draws map 603, and floor 0 is its terrain.
    assert!(s.eval::<bool>("return SetMapByID(529)").unwrap());
    assert_eq!(map(&s), (Some("Ulduar".into()), -1, 0));
    assert_eq!(
        s.eval::<(Option<i64>, i64, i64)>(
            "return DungeonUsesTerrainMap(), GetCurrentMapDungeonLevel(), GetNumDungeonMapLevels()"
        )
        .unwrap(),
        (Some(1), 1, 2),
        "the terrain counts as a floor"
    );
    s.run("SetDungeonMapLevel(2)").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetCurrentMapDungeonLevel()").unwrap(),
        2
    );
    assert!(s
        .eval::<Option<bool>>("return SetMapByID(9999)")
        .unwrap()
        .is_none());
}

/// A zone with a default floor opens as its own row on that floor (`0x546310`): Dalaran reads
/// back on Northrend at its zone index, floor 1 of 2; a level change and a zoom out follow the
/// `DungeonMap` rows.
#[test]
fn a_zone_with_a_default_floor_opens_on_it() {
    let s = vm();
    s.run("SetMapZoom(4, 2)").unwrap();
    assert_eq!(map(&s), (Some("Dalaran".into()), 4, 2));
    assert_eq!(
        s.eval::<(i64, i64, Option<i64>)>(
            "return GetCurrentMapDungeonLevel(), GetNumDungeonMapLevels(), DungeonUsesTerrainMap()"
        )
        .unwrap(),
        (1, 2, None)
    );
    assert_eq!(
        s.world_map_selection(),
        WorldMapSelection {
            continent: -2,
            zone: -1,
            dungeon_map: 27,
            direct: 504
        }
    );
    s.run("SetDungeonMapLevel(2)").unwrap();
    assert_eq!(s.world_map_selection().dungeon_map, 26);
    s.run("SetDungeonMapLevel(0)").unwrap();
    assert_eq!(
        s.world_map_selection().dungeon_map,
        26,
        "floor 0 is no level here"
    );
    assert!(s.eval::<bool>("return IsZoomOutAvailable()").unwrap());
    s.run("ZoomOut()").unwrap();
    assert_eq!(map(&s), (Some("CrystalsongForest".into()), 4, 1));
}

/// #82: each selection verb runs the setter and fires `WORLD_MAP_UPDATE` before it returns, so
/// the handler already reads the new map and its landmarks.
#[test]
fn world_map_update_fires_inside_each_selection_verb() {
    let mut s = vm();
    s.tick(0.01); // the catalog push's queued event
    s.run(
        r#"
        seen = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("WORLD_MAP_UPDATE")
        f:SetScript("OnEvent", function()
            table.insert(seen, (GetMapInfo() or "nil") .. ":" .. GetNumMapLandmarks())
        end)
        "#,
    )
    .unwrap();
    let after = |s: &mut MapSession, call: &str| -> Vec<String> {
        s.run(&format!("seen = {{}} {call} heard = seen")).unwrap();
        s.eval("return heard").unwrap()
    };
    assert_eq!(
        after(&mut s, "SetMapZoom(2)"),
        ["Azeroth:1"],
        "the capital; the town is not explored yet"
    );
    assert_eq!(
        after(&mut s, "ProcessMapClick(0.452843, 0.720880)"),
        ["Elwynn:1"],
        "the grid click drills into Elwynn"
    );
    s.run("SetMapZoom(0)").unwrap();
    assert_eq!(
        after(&mut s, "SetMapToCurrentZone()"),
        ["Elwynn:1"],
        "the player's zone"
    );
    assert_eq!(
        after(&mut s, "ZoomOut()"),
        Vec::<String>::new(),
        "no parent: no setter, no event"
    );
    s.tick(0.01);
    assert_eq!(
        s.eval::<Vec<String>>("return seen").unwrap(),
        Vec::<String>::new()
    );
}

/// `FindCurrentZone`: the player's zone on the continent the transform carries the position to,
/// an instance row, an instance's entrance, else the cosmic sheet; with no player the Azeroth one.
#[test]
fn set_map_to_current_zone_resolves_the_players_map() {
    let s = vm();
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(map(&s), (Some("Elwynn".into()), 2, 1));

    // Silvermoon's neighbourhood on map 530 draws on the Eastern Kingdoms.
    s.set_player_world(Some(player_at(530, 9400.0, -6800.0, 3430)));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(map(&s), (Some("EversongWoods".into()), 2, 2));

    s.set_player_world(Some(player_at(603, 0.0, 0.0, 4273)));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(map(&s), (Some("Ulduar".into()), -1, 0));

    // An instance with no row, its entrance in the Eastern Kingdoms off any zone's cell.
    s.set_player_world(Some(player_at(36, 0.0, 0.0, 1581)));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(map(&s), (Some("Azeroth".into()), 2, 0));

    s.set_player_world(Some(player_at(999, 0.0, 0.0, 1)));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(map(&s), (None, -1, 0), "a true orphan: the cosmic sheet");

    s.set_player_world(None);
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(map(&s), (None, 0, 0));
}

/// A position verb projects at call time, through the displayed map: the zone's own rect, the
/// continent's after the transform, the sheet's constants with Outland hidden.
#[test]
fn positions_project_onto_the_map_of_the_moment() {
    let mut s = vm();
    let pos = |s: &mut MapSession| -> (f64, f64) {
        s.eval(r#"return GetPlayerMapPosition("player")"#).unwrap()
    };
    s.run("SetMapZoom(2, 1)").unwrap();
    let (u, v) = pos(&mut s);
    assert!(
        (u - 0.75).abs() < 1e-5 && (v - (1.0 - 400.0 / 1500.0)).abs() < 1e-5,
        "{u} {v}"
    );
    s.run("SetMapZoom(1)").unwrap();
    assert_eq!(pos(&mut s), (0.0, 0.0), "Kalimdor does not hold map 0");
    s.run("SetMapZoom(0)").unwrap();
    let (u, v) = pos(&mut s);
    assert!(u > 0.5 && v > 0.0, "on the sheet's eastern half: {u} {v}");

    s.set_player_world(Some(player_at(530, 0.0, 0.0, 3483)));
    assert_eq!(
        pos(&mut s),
        (0.0, 0.0),
        "Outland is hidden on the Azeroth sheet"
    );
    s.set_player_world(Some(player_at(530, 9400.0, -6800.0, 3430)));
    s.run("SetMapZoom(2)").unwrap();
    let (u, v) = pos(&mut s);
    assert!(
        u > 0.0 && v > 0.0,
        "Eversong lands on the Eastern Kingdoms: {u} {v}"
    );
    s.run("SetMapZoom(2, 2)").unwrap();
    let (u, v) = pos(&mut s);
    assert!(
        u > 0.0 && v > 0.0,
        "and on its own zone map, untransformed: {u} {v}"
    );
}

/// `GetDeathReleasePosition` (`0x5459c0`) projects the release graveyard as the corpse is
/// projected, and reads `(0, 0)` without one.
#[test]
fn the_release_graveyard_projects_like_the_corpse() {
    let mut s = vm();
    s.run("SetMapZoom(2, 1)").unwrap();
    let release =
        |s: &mut MapSession| -> (f64, f64) { s.eval("return GetDeathReleasePosition()").unwrap() };
    assert_eq!(release(&mut s), (0.0, 0.0));
    let at = WorldMapPoint {
        map: 0,
        x: -1500.0,
        y: -9500.0,
        z: 0.0,
    };
    s.update(|w| {
        w.player = Some(player_at(0, -1500.0, -9500.0, 12));
        w.release = Some(at);
        w.corpse = Some(at);
    });
    let (u, v) = release(&mut s);
    assert!(
        (u - 0.75).abs() < 1e-5 && (v - (1.0 - 400.0 / 1500.0)).abs() < 1e-5,
        "{u} {v}"
    );
    let corpse: (f64, f64) = s.eval("return GetCorpseMapPosition()").unwrap();
    assert_eq!((u, v), corpse);
}

/// The landmark gates and `GetMapLandmarkInfo`'s seven values: a town at zone and continent
/// level once explored, the capital everywhere, the tower at zone level while its state is set,
/// its icon picked by the state; the zone level shows icon 0 unless `Flags & 0x80`.
#[test]
fn landmarks_pass_their_gates_and_answer_seven_values() {
    let mut s = vm();
    let names = |s: &mut MapSession| -> Vec<String> {
        s.eval("local t = {} for i = 1, GetNumMapLandmarks() do t[i] = GetMapLandmarkInfo(i) end return t")
            .unwrap()
    };
    s.run("SetMapZoom(0)").unwrap();
    assert_eq!(names(&mut s), ["Stormwind"]);
    s.run("SetMapZoom(2)").unwrap();
    assert_eq!(names(&mut s), ["Stormwind"], "the town is not explored");
    let mut explored = vec![0u32; 64];
    explored[3] = 1 << 28;
    s.set_world_map_explored(explored);
    assert_eq!(names(&mut s), ["Goldshire", "Stormwind"]);
    assert_eq!(
        s.eval::<(String, String, i64, f64, f64, i64, bool)>("return GetMapLandmarkInfo(2)")
            .unwrap()
            .2,
        5,
        "the continent map shows the row's icon"
    );

    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(
        names(&mut s),
        ["Goldshire", "Stormwind"],
        "no state, no tower"
    );
    s.set_world_map_world_states(HashMap::from([(2372, 3)]));
    assert_eq!(names(&mut s), ["Goldshire", "Stormwind", "Tower"]);
    // The index is chopped (`0x545a7d`): 2.6 is 2, 1.5 is 1, 2^32 + 3 keeps its low dword 3.
    for (i, want) in [
        ("2.6", "Stormwind"),
        ("1.5", "Goldshire"),
        ("2 ^ 32 + 3", "Tower"),
    ] {
        assert_eq!(
            s.eval::<String>(&format!("return (GetMapLandmarkInfo({i}))"))
                .unwrap(),
            want,
            "GetMapLandmarkInfo({i})"
        );
    }
    let (name, desc, icon, _, _, link, battle) = s
        .eval::<(String, Option<String>, i64, f64, f64, Option<i64>, bool)>(
            "return GetMapLandmarkInfo(3)",
        )
        .unwrap();
    assert_eq!(
        (name.as_str(), desc, icon, link, battle),
        ("Tower", None, 12, None, true)
    );
    let (icon, link) = s
        .eval::<(i64, Option<i64>)>("local _, _, i, _, _, l = GetMapLandmarkInfo(2) return i, l")
        .unwrap();
    assert_eq!(
        (icon, link),
        (0, Some(31)),
        "zone level, no 0x80: icon 0; the map link"
    );
    assert_eq!(
        s.arity("GetMapLandmarkInfo(9)").unwrap(),
        7,
        "out of range: still seven values"
    );

    // The guard's marker comes last, ungated.
    s.set_world_map_gossip_poi(Some(WorldMapPoiView {
        name: "Trainer".into(),
        icons: [6; 9],
        pos: WorldMapPoint {
            map: 0,
            x: -1200.0,
            y: -9200.0,
            z: 0.0,
        },
        ..Default::default()
    }));
    assert_eq!(names(&mut s).last().map(String::as_str), Some("Trainer"));
}

/// Overlays exist at zone level only, revealed by an explored bit or a free area; each answers
/// its map point.
#[test]
fn overlays_reveal_at_zone_level_only() {
    let s = vm();
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetNumMapOverlays()").unwrap(),
        1,
        "the free one"
    );
    let mut explored = vec![0u32; 64];
    explored[3] = 1 << 29;
    s.set_world_map_explored(explored);
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 2);
    assert_eq!(
        s.eval::<(String, i64, i64, i64, i64, i64, i64)>("return GetMapOverlayInfo(1)")
            .unwrap(),
        (
            "Interface\\WorldMap\\Elwynn\\NORTHSHIREVALLEY".into(),
            200,
            176,
            490,
            200,
            3,
            4
        )
    );
    assert_eq!(s.arity("GetMapOverlayInfo(3)").unwrap(), 7);
    // The index is chopped (`0x545cce`): 1.9 and 2^32 + 1 are overlay 1.
    for i in ["1.9", "2 ^ 32 + 1"] {
        assert_eq!(
            s.eval::<String>(&format!("return (GetMapOverlayInfo({i}))"))
                .unwrap(),
            "Interface\\WorldMap\\Elwynn\\NORTHSHIREVALLEY",
            "GetMapOverlayInfo({i})"
        );
    }
    s.run("SetMapZoom(2)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 0);
}

/// The setter builds the overlay list once (`0x546836`-`0x5468a8`, count `[0xbe8ee4]`); the
/// overlay verbs answer from that list, and the next set rebuilds it over the live words.
#[test]
fn the_overlay_list_is_built_at_the_set() {
    let s = vm();
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetNumMapOverlays()").unwrap(),
        1,
        "the free one"
    );
    let mut explored = vec![0u32; 64];
    explored[3] = 1 << 29;
    s.update(|w| w.words = Some(explored.clone()));
    assert_eq!(
        s.eval::<i64>("return GetNumMapOverlays()").unwrap(),
        1,
        "a word moved without a set leaves the stored list standing"
    );
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 2);
    s.update(|w| w.words = Some(vec![0u32; 64]));
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 1);
}

/// Clicks: a continent box on the Azeroth sheet (Outland's never), a zone through the grid, and
/// nothing on a direct row or the cosmic sheet.
#[test]
fn process_map_click_drills_down() {
    let s = vm();
    s.run("SetMapZoom(0) ProcessMapClick(0.80, 0.50)").unwrap();
    assert_eq!(map(&s), (Some("Azeroth".into()), 2, 0));
    s.run("ProcessMapClick(0.5, 0.5)").unwrap();
    assert_eq!(map(&s), (Some("Azeroth".into()), 2, 0), "open sea");
    s.run("ProcessMapClick(0.452843, 0.720880)").unwrap();
    assert_eq!(map(&s), (Some("Elwynn".into()), 2, 1));
    s.run("ProcessMapClick(0.5, 0.5)").unwrap();
    assert_eq!(
        map(&s),
        (Some("StormwindCity".into()), 2, 3),
        "a city inside the zone"
    );
    s.run("SetMapZoom(-1) ProcessMapClick(0.80, 0.50)").unwrap();
    assert_eq!(map(&s), (None, -1, 0));
    let err = s.run("ProcessMapClick(1)").unwrap_err().to_string();
    assert!(err.contains("Usage: ProcessMapClick(x, y)"));
}

/// `UpdateMapHighlight`: a zone lights up on its continent, a continent on the Azeroth sheet; on
/// a zone map a neighbour is named without a highlight, and a revealed overlay names its area.
#[test]
fn the_highlight_follows_the_level() {
    let mut s = vm();
    type Answer = (Option<String>, Option<String>, f64, f64, f64, f64, f64, f64);
    let hover = |s: &mut MapSession, x: f32, y: f32| -> Answer {
        s.eval(&format!("return UpdateMapHighlight({x}, {y})"))
            .unwrap()
    };
    s.run("SetMapZoom(2)").unwrap();
    let (name, file, tpx, tpy, tx, ty, _, _) = hover(&mut s, 0.452843, 0.720880);
    assert_eq!(
        (name.as_deref(), file.as_deref(), tpx),
        (Some("Elwynn Forest"), Some("Elwynn"), 1.0)
    );
    assert!((tpy - 0.75).abs() < 1e-6, "96 of 128: {tpy}");
    assert!((tx - 2000.0 / 35199.9).abs() < 1e-4 && (ty - 1500.0 / 23466.6).abs() < 1e-4);

    s.run("SetMapZoom(0)").unwrap();
    let (name, file, ..) = hover(&mut s, 0.80, 0.50);
    assert_eq!(
        (name.as_deref(), file.as_deref()),
        (Some("Eastern Kingdoms"), Some("Azeroth"))
    );

    s.run("SetMapZoom(2, 1)").unwrap();
    let miss: Answer = (None, None, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    let name = |n: &str| -> Answer { (Some(n.into()), None, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0) };
    assert_eq!(hover(&mut s, 0.5, 0.5), name("Stormwind City"));
    assert_eq!(
        hover(&mut s, 0.42, 0.7),
        name("Goldshire"),
        "the free overlay"
    );
    assert_eq!(hover(&mut s, 0.1, 0.1), miss);
}

/// `GetMapInfo`'s heights: a zone's art at 1002 wide, the continent's from its tiles, the low
/// byte of the second rounded to a power of two; none on the sheets.
#[test]
fn get_map_info_answers_the_art_height() {
    let s = vm();
    s.run("SetMapZoom(2, 1)").unwrap();
    let (_, h, pot) = s.eval::<(String, i64, i64)>("return GetMapInfo()").unwrap();
    assert_eq!(h, (1500.0f32 * 1002.0 / 2000.0) as i64);
    assert_eq!(
        (h, pot),
        (751, 768),
        "0x2ef: the low byte 0xef rounds up to 0x100"
    );
    s.run("SetMapZoom(2)").unwrap();
    let (_, h, _) = s.eval::<(String, i64, i64)>("return GetMapInfo()").unwrap();
    assert_eq!(h, (53.0f32 * 1002.0 / 19.0) as i64);
    s.run("SetMapZoom(0)").unwrap();
    assert_eq!(
        s.eval::<(Option<String>, i64, i64)>("return GetMapInfo()")
            .unwrap(),
        (None, 0, 0)
    );
}

/// The refreshes the data edges run keep the selection, a direct row included, and queue the
/// event for the next tick.
#[test]
fn a_data_push_refreshes_in_place_and_signals_the_event() {
    let s = vm();
    s.run("SetMapByID(529)").unwrap();
    s.tick(0.01);
    s.run(
        r#"heard = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("WORLD_MAP_UPDATE")
        f:SetScript("OnEvent", function() heard = heard + 1 end)"#,
    )
    .unwrap();
    s.set_world_map_explored(vec![1; 64]);
    assert_eq!(s.eval::<i64>("return heard").unwrap(), 1, "at the push");
    s.tick(0.01);
    assert_eq!(s.eval::<i64>("return heard").unwrap(), 1);
    assert_eq!(map(&s), (Some("Ulduar".into()), -1, 0));
}

/// The engine's first-entry selection, with no Lua in the loop.
#[test]
fn the_engine_selects_the_players_zone_on_first_entry() {
    let s = vm();
    assert_eq!(map(&s), (None, 0, 0));
    // The player's zone is zero until the feedback writes it (`0x5204e4`, read at `0x547850`).
    s.set_player_world(Some(player_at(0, -1500.0, -9500.0, 0)));
    s.update(|w| {
        if let Some(player) = w.player.as_mut() {
            player.zone = 12;
        }
    });
    s.sync_world_map_to_player_zone();
    assert_eq!(map(&s), (Some("Elwynn".into()), 2, 1));
}

/// The debug verbs are the reference's: no objects, nothing returned.
#[test]
fn the_debug_map_verbs_answer_nothing() {
    let s = vm();
    assert_eq!(s.eval::<i64>("return GetNumMapDebugObjects()").unwrap(), 0);
    for call in [
        "HasDebugZoneMap()",
        "GetDebugZoneMap(1, 1)",
        "GetMapDebugObjectInfo(1)",
    ] {
        assert_eq!(s.arity(call).unwrap(), 0, "{call}");
    }
    assert_eq!(
        s.arity("GetWintergraspWaitTime()").unwrap(),
        0,
        "no battle scheduled"
    );
    s.set_world_map_world_states(HashMap::from([(3801, 1), (4354, 0)]));
    assert_eq!(
        s.eval::<i64>("return GetWintergraspWaitTime()").unwrap(),
        0,
        "a past start reads 0, never negative"
    );
    assert!(s
        .eval::<Option<i64>>("return CanQueueForWintergrasp()")
        .unwrap()
        .is_none());
    s.set_world_map_world_states(HashMap::from([(4375, 1)]));
    assert_eq!(
        s.eval::<i64>("return CanQueueForWintergrasp()").unwrap(),
        1,
        "world state 4375 opens the queue"
    );
}

/// A moving player is no extract input: the map's Lua reads the position through its verbs, so a
/// new position leaves the mutation count standing, while the verbs still answer the new place.
#[test]
fn a_moving_player_leaves_the_mutation_count_standing() {
    let mut s = vm();
    s.run("SetMapZoom(2, 1)").unwrap();
    let pos = |s: &mut MapSession| -> (f64, f64) {
        s.eval(r#"return GetPlayerMapPosition("player")"#).unwrap()
    };
    let at = pos(&mut s);
    let before = s.visual_epoch();
    s.set_player_world(Some(player_at(0, -1510.0, -9490.0, 12)));
    assert_eq!(s.visual_epoch(), before, "a position write moved the count");
    assert_ne!(pos(&mut s), at, "the verb answers the new place");
}

/// The catalog with Ulduar's second floor and a chunk table: Dalaran's two groups on its two
/// floors, and one Ulduar group that is floor 70 below height 400 and floor 71 from it.
fn floors() -> WorldMapCatalog {
    let mut cat = catalog();
    cat.dungeon_maps.push(WorldMapDungeonView {
        id: 71,
        map_id: 603,
        floor_index: 2,
        y: (-500.0, 500.0),
        x: (-500.0, 500.0),
        parent_world_map_id: 0,
    });
    let chunk = |map_id, wmo_group_id, dungeon_map_id, min_z| WorldMapChunkView {
        map_id,
        wmo_group_id,
        dungeon_map_id,
        min_z,
    };
    cat.dungeon_chunks = vec![
        chunk(571, 9001, 27, 0.0),
        chunk(571, 9002, 26, 0.0),
        chunk(603, 9101, 70, -10000.0),
        chunk(603, 9101, 71, 400.0),
    ];
    cat
}

/// The player at a height, standing in a WMO group.
fn standing(map: u32, [x, y, z]: [f32; 3], zone: u32, wmo_group: u32) -> WorldMapPlayer {
    WorldMapPlayer {
        pos: WorldMapPoint { map, x, y, z },
        zone,
        wmo_group,
    }
}

/// #1118: inside an instance the current-zone lookup opens the floor under the player
/// (`0x5474cf`), the terrain floor where the group has no row, and a transform's floor only
/// when the lookup finds none.
#[test]
fn an_instance_opens_on_the_floor_under_the_player() {
    let mut s = MapSession::new(script(), MapWorld::default());
    s.set_world_map_catalog(floors());
    let open = |s: &mut MapSession, player| {
        s.set_player_world(Some(player));
        s.run("SetMapToCurrentZone()").unwrap();
        (
            s.world_map_selection(),
            s.eval::<i64>("return GetCurrentMapDungeonLevel()").unwrap(),
        )
    };
    let on = |dungeon_map| WorldMapSelection {
        continent: -2,
        zone: -1,
        dungeon_map,
        direct: 529,
    };
    // Ulduar's floor 0 is its terrain, so the levels read one up.
    assert_eq!(
        open(&mut s, standing(603, [0.0, 0.0, 500.0], 4273, 9101)),
        (on(71), 3)
    );
    assert_eq!(
        open(&mut s, standing(603, [0.0, 0.0, 399.0], 4273, 9101)),
        (on(70), 2)
    );
    assert_eq!(
        open(&mut s, standing(603, [0.0, 0.0, 500.0], 4273, 9100)),
        (on(-1), 1),
        "a group with no row is on the terrain"
    );
    assert_eq!(
        open(&mut s, standing(603, [0.0, 0.0, 500.0], 4273, 0)),
        (on(-1), 1),
        "and so is open ground"
    );

    let mut cat = floors();
    cat.transforms.push(WorldMapTransformView {
        map_id: 603,
        x: (-100.0, 100.0),
        y: (-100.0, 100.0),
        new_map_id: 603,
        offset: (0.0, 0.0),
        new_dungeon_map_id: 70,
    });
    s.set_world_map_catalog(cat);
    assert_eq!(
        open(&mut s, standing(603, [0.0, 0.0, 500.0], 4273, 0)).0,
        on(70),
        "the transform's floor stands in"
    );
    assert_eq!(
        open(&mut s, standing(603, [0.0, 0.0, 500.0], 4273, 9101)).0,
        on(71),
        "but the floor under the player comes first"
    );
}

/// #1118: a continent zone with no rect opens on the floor under the player (`0x5478ce`), and
/// only without one on its parent.
#[test]
fn a_rectless_zone_opens_on_the_floor_under_the_player() {
    let s = MapSession::new(script(), MapWorld::default());
    s.set_world_map_catalog(floors());
    let dalaran = |dungeon_map| WorldMapSelection {
        continent: -2,
        zone: -1,
        dungeon_map,
        direct: 504,
    };
    s.set_player_world(Some(standing(571, [5800.0, 600.0, 640.0], 4395, 9002)));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(s.world_map_selection(), dalaran(26));
    assert_eq!(
        s.eval::<i64>("return GetCurrentMapDungeonLevel()").unwrap(),
        2
    );
    s.set_player_world(Some(standing(571, [5800.0, 600.0, 650.0], 4395, 9001)));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(s.world_map_selection(), dalaran(27));
    s.set_player_world(Some(standing(571, [5800.0, 600.0, 650.0], 4395, 0)));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(map(&s), (Some("CrystalsongForest".into()), 4, 1));
    // The first-entry sync takes the same walk.
    s.set_player_world(Some(standing(571, [5800.0, 600.0, 640.0], 4395, 9002)));
    s.sync_world_map_to_player_zone();
    assert_eq!(s.world_map_selection(), dalaran(26));
}

/// #1118: on a floor map a position draws when the floor under it is the displayed one
/// (`0x5442b1`), through that floor's rect; the lookup keys every position on the player's own
/// WMO group and the position's own height.
#[test]
fn a_position_draws_on_the_floor_it_stands_on() {
    let mut s = MapSession::new(script(), MapWorld::default());
    s.set_world_map_catalog(floors());
    s.set_player_world(Some(standing(603, [100.0, -200.0, 500.0], 4273, 9101)));
    // A streamed party member below height 400, and one known by its stats alone, at height 0.
    s.update(|w| {
        w.party = vec![0x21, 0x22];
        w.units.insert(
            0x21,
            WorldMapPoint {
                map: 603,
                x: 100.0,
                y: -200.0,
                z: 390.0,
            },
        );
        w.units.insert(0x22, WorldMapPoint::flat(603, 250.0, 250.0));
    });
    s.run("SetMapToCurrentZone()").unwrap();
    let pos = |s: &mut MapSession, unit: &str| -> (f64, f64) {
        s.eval(&format!("return GetPlayerMapPosition('{unit}')"))
            .unwrap()
    };
    let (u, v) = pos(&mut s, "player");
    assert!(
        (u - 0.7).abs() < 1e-5 && (v - 0.4).abs() < 1e-5,
        "floor 71's own rect: {u} {v}"
    );
    assert_eq!(pos(&mut s, "party1"), (0.0, 0.0), "a floor below");
    assert_eq!(pos(&mut s, "party2"), (0.0, 0.0));

    s.run("SetDungeonMapLevel(2)").unwrap();
    assert_eq!(s.world_map_selection().dungeon_map, 70);
    assert_eq!(pos(&mut s, "player"), (0.0, 0.0), "we are a floor above");
    let (u, v) = pos(&mut s, "party1");
    assert!(
        (u - 0.6).abs() < 1e-5 && (v - 0.45).abs() < 1e-5,
        "floor 70's rect: {u} {v}"
    );
    let (u, v) = pos(&mut s, "party2");
    assert!(u > 0.0 && v > 0.0, "{u} {v}");

    // The terrain floor hides no floor (`0x54430f`): every position draws through the row's rect.
    s.run("SetDungeonMapLevel(1)").unwrap();
    assert_eq!(s.world_map_selection().dungeon_map, -1);
    for unit in ["player", "party1", "party2"] {
        let (u, v) = pos(&mut s, unit);
        assert!(u > 0.0 && v > 0.0, "{unit}: {u} {v}");
    }
}

/// A quest icon projects onto the displayed floor itself (`0x5e0180`, `0x5e0590`), whatever
/// floor is under the player.
#[test]
fn a_quest_icon_projects_onto_the_displayed_floor() {
    let s = MapSession::new(script(), MapWorld::default());
    s.register_cvars([("questPOI", "1")]);
    s.set_world_map_catalog(floors());
    s.seed_quest_log(QuestLogState {
        entries: vec![QuestLogEntryView {
            quest_id: 33,
            poi_objectives: u32::MAX,
            ..Default::default()
        }],
        ..Default::default()
    });
    s.apply_quest_pois(vec![QuestPoiView {
        quest_id: 33,
        regions: vec![QuestPoiRegion {
            objective: -1,
            map: 603,
            area: 529,
            floor: 2,
            flags: 0,
            center: (100, -200),
            outline: vec![(100, -200)],
            priority: 0,
        }],
    }]);
    s.set_player_world(Some(standing(603, [0.0, 0.0, 0.0], 4273, 0)));
    s.run("SetMapByID(529) SetDungeonMapLevel(3) QuestPOIUpdateIcons()")
        .unwrap();
    assert_eq!(s.world_map_selection().dungeon_map, 71);
    let (_, u, v, _) = s
        .eval::<(bool, f64, f64, i64)>("return QuestPOIGetIconInfo(33)")
        .unwrap();
    assert!(
        (u - 0.7).abs() < 1e-5 && (v - 0.4).abs() < 1e-5,
        "floor 71's rect: {u} {v}"
    );
    s.run("SetDungeonMapLevel(2) QuestPOIUpdateIcons()")
        .unwrap();
    assert_eq!(
        s.eval::<i64>("return select('#', QuestPOIGetIconInfo(33))")
            .unwrap(),
        0,
        "the region is on floor 2 alone"
    );
}

/// The landmark build skips a gossip point whose world position is `(0, 0)` before projecting it
/// (`0x5465fb`), so a zone rect holding the origin does not show it.
#[test]
fn a_zero_world_gossip_point_is_not_a_landmark() {
    let s = MapSession::new(script(), MapWorld::default());
    s.set_world_map_catalog(WorldMapCatalog {
        continents: vec![WorldMapContinentView {
            id: 14,
            map_id: 0,
            name: "Eastern Kingdoms".into(),
            map_file: "Azeroth".into(),
            zones: vec![WorldMapZoneView {
                id: 30,
                name: "Elwynn Forest".into(),
                area_id: 12,
                map_id: 0,
                display_map_id: -1,
                map_file: "Elwynn".into(),
                loc_rect: (1000.0, -1000.0, 1000.0, -1000.0),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    });
    s.set_player_world(Some(player_at(0, 0.0, 0.0, 12)));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumMapLandmarks()").unwrap(), 0);
    s.set_world_map_gossip_poi(Some(WorldMapPoiView {
        name: "Origin".into(),
        pos: WorldMapPoint::flat(0, 0.0, 0.0),
        ..Default::default()
    }));
    assert_eq!(
        s.eval::<i64>("return GetNumMapLandmarks()").unwrap(),
        0,
        "a zero world point is skipped before the projection"
    );
    s.set_world_map_gossip_poi(Some(WorldMapPoiView {
        name: "Here".into(),
        pos: WorldMapPoint::flat(0, 100.0, 100.0),
        ..Default::default()
    }));
    assert_eq!(s.eval::<i64>("return GetNumMapLandmarks()").unwrap(), 1);
}

/// Without the active player object the setter builds no player-gated landmark and no overlay
/// (`0x5463f8`, `0x5464d5`, `0x546707`), a free row's included; the ungated capital stays, and the player's return
/// rebuilds them at the next set.
#[test]
fn the_rows_need_the_active_player_object() {
    let mut rows = catalog();
    // A camp whose area has a negative exploration level: shown whenever there is a player.
    rows.pois.insert(
        0,
        WorldMapPoiView {
            name: "Camp".into(),
            icons: [7; 9],
            pos: WorldMapPoint::flat(0, -1400.0, -9400.0),
            flags: 0x0d,
            area_id: 88,
            explore: WorldMapExploreGate::Free,
            ..Default::default()
        },
    );
    let s = MapSession::new(
        script(),
        MapWorld {
            player: Some(player_at(0, -1500.0, -9500.0, 12)),
            ..Default::default()
        },
    );
    s.set_world_map_catalog(rows);
    let mut explored = vec![0u32; 64];
    explored[3] = (1 << 28) | (1 << 29);
    s.update(|w| w.words = Some(explored));
    s.run("SetMapZoom(2, 1)").unwrap();
    let rows = |s: &MapSession| -> (Vec<String>, i64) {
        s.eval("local t = {} for i = 1, GetNumMapLandmarks() do t[i] = GetMapLandmarkInfo(i) end return t, GetNumMapOverlays()")
            .unwrap()
    };
    assert_eq!(
        rows(&s),
        (
            vec![
                "Camp".to_string(),
                "Goldshire".to_string(),
                "Stormwind".to_string()
            ],
            2
        )
    );
    s.set_player_world(None);
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(rows(&s), (vec!["Stormwind".to_string()], 0));
    s.set_player_world(Some(player_at(0, -1500.0, -9500.0, 12)));
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(
        rows(&s),
        (
            vec![
                "Camp".to_string(),
                "Goldshire".to_string(),
                "Stormwind".to_string()
            ],
            2
        )
    );
}
