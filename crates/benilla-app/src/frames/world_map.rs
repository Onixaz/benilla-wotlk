//! The world-map catalog behind the stock `WorldMapFrame.xml` and benilla-ui's map engine:
//!
//! - [`seed_world_map_catalog`], at world entry: the static catalog from `WorldMapArea`,
//!   `WorldMapContinent`, `WorldMapOverlay`, `DungeonMap`, `DungeonMapChunk`,
//!   `WorldMapTransforms`, `AreaPOI`, `AreaTable`, `Map` and the `.zmp` bitmaps, built as 12340's
//!   `0x547eb0` builds it. The world itself, positions, explored words and the gossip point, is
//!   read at each verb's call through the lent live view (#1748).
//! - [`dev_map_jump`]: Alt+click the map to go there.

use bevy::prelude::*;

use benilla_formats::{
    load_dungeon_map_catalog, load_dungeon_map_chunks, load_world_map_area_catalog,
    load_world_map_continent_catalog, load_world_map_overlay_catalog,
    load_world_map_transform_catalog, load_zone_map, AreaPoi, AreaTableCatalog, WorldMapArea,
};
use benilla_ui::script::{
    UiScript, WorldMapCatalog, WorldMapChunkView, WorldMapContinentView, WorldMapDungeonView,
    WorldMapExploreGate, WorldMapOverlayView, WorldMapPoiView, WorldMapPoint, WorldMapSheet,
    WorldMapTransformView, WorldMapZoneView,
};

use benilla_assets::MapCatalogRes;
use benilla_assets::{LockRecover, WorldAssets};
use benilla_session::net::ObjectStore;

/// The map a row is drawn on (`+0x20`, else `+0x4`), which places it on a continent.
fn shown_map(a: &WorldMapArea) -> u32 {
    u32::try_from(a.display_map_id).unwrap_or(a.map_id)
}

fn loc_rect(a: &WorldMapArea) -> (f32, f32, f32, f32) {
    (a.loc_left, a.loc_right, a.loc_top, a.loc_bottom)
}

/// One `WorldMapArea` row's overlays in `WorldMapOverlay.dbc` order, each revealed by its area
/// slots' `AreaTable` exploration gates (`0x546310`).
fn overlay_views(
    id: u32,
    areas: &AreaTableCatalog,
    wma: &benilla_formats::WorldMapAreaCatalog,
    wmo: &benilla_formats::WorldMapOverlayCatalog,
) -> Vec<WorldMapOverlayView> {
    wmo.for_area(id)
        .iter()
        .map(|o| {
            let slots: Vec<_> = o
                .area_id
                .iter()
                .filter(|&&aid| aid != 0)
                .filter_map(|&aid| areas.get(aid))
                .collect();
            // `0x545c80`: the art under its own row's folder, else `World`'s; none when empty.
            let texture = match (o.texture_name.is_empty(), wma.get(o.world_map_area_id)) {
                (true, _) => String::new(),
                (false, Some(row)) => {
                    format!("Interface\\WorldMap\\{}\\{}", row.name, o.texture_name)
                }
                (false, None) => format!("Interface\\WorldMap\\World\\{}", o.texture_name),
            };
            WorldMapOverlayView {
                texture,
                width: o.texture_width,
                height: o.texture_height,
                offset_x: o.offset_x,
                offset_y: o.offset_y,
                map_point: (o.map_point_x, o.map_point_y),
                explore_bits: slots
                    .iter()
                    .filter(|r| r.exploration_level >= 0)
                    .map(|r| r.explore_flag)
                    .collect(),
                always_revealed: slots.iter().any(|r| r.exploration_level < 0),
                hit_rect: (
                    o.hit_rect_top,
                    o.hit_rect_left,
                    o.hit_rect_bottom,
                    o.hit_rect_right,
                ),
                area_name: areas.name(o.area_id[0]).map(str::to_string),
            }
        })
        .collect()
}

/// One `WorldMapArea` row as the engine sees it, its overlays revealed by their areas'
/// `AreaTable` exploration gates (`0x546310`).
fn zone_view(
    id: u32,
    a: &WorldMapArea,
    areas: &AreaTableCatalog,
    wma: &benilla_formats::WorldMapAreaCatalog,
    wmo: &benilla_formats::WorldMapOverlayCatalog,
) -> WorldMapZoneView {
    WorldMapZoneView {
        id,
        name: areas.name(a.area_id).unwrap_or(a.name.as_str()).to_string(),
        area_id: a.area_id,
        map_id: a.map_id,
        display_map_id: a.display_map_id,
        parent_world_map_id: a.parent_world_map_id,
        map_file: a.name.clone(),
        loc_rect: loc_rect(a),
        default_dungeon_floor: a.default_dungeon_floor,
        overlays: overlay_views(id, areas, wma, wmo),
    }
}

/// An `AreaPOI` row as a landmark source, its `AreaID` resolved to the exploration gate.
fn poi_view(poi: &AreaPoi, areas: &AreaTableCatalog) -> WorldMapPoiView {
    let explore = if (poi.area_id as i32) < 1 {
        WorldMapExploreGate::Open
    } else {
        match areas.get(poi.area_id) {
            None => WorldMapExploreGate::Never,
            Some(r) if r.exploration_level < 0 => WorldMapExploreGate::Free,
            Some(r) => WorldMapExploreGate::Bit(r.explore_flag),
        }
    };
    WorldMapPoiView {
        name: poi.name.clone(),
        description: poi.description.clone(),
        icons: poi.icons,
        // Height 0, as the landmark build projects a row (`0x5445f0`).
        pos: WorldMapPoint::flat(poi.continent_id, poi.pos[0], poi.pos[1]),
        flags: poi.flags,
        area_id: poi.area_id,
        explore,
        world_state_id: poi.world_state_id,
        map_link: poi.map_link,
    }
}

/// The catalog off the patch chain, the pure half of [`seed_world_map_catalog`]; `None` when a
/// DBC fails to load, which disables the map window.
pub(crate) fn build_catalog(
    chain: &mut benilla_formats::Chain,
    areas: &AreaTableCatalog,
    maps: &MapCatalogRes,
    pois: Option<&benilla_formats::AreaPoiCatalog>,
) -> Option<WorldMapCatalog> {
    let loaded = load_world_map_area_catalog(&mut *chain).and_then(|wma| {
        let wmc = load_world_map_continent_catalog(&mut *chain)?;
        let wmo = load_world_map_overlay_catalog(&mut *chain)?;
        let dungeons = load_dungeon_map_catalog(&mut *chain)?;
        let chunks = load_dungeon_map_chunks(&mut *chain)?;
        let transforms = load_world_map_transform_catalog(&mut *chain)?;
        Ok((wma, wmc, wmo, dungeons, chunks, transforms))
    });
    let (wma, wmc, wmo, dungeons, chunks, transforms) = match loaded {
        Ok(t) => t,
        Err(e) => {
            error!("world map: DBC load failed, map window disabled: {e:#}");
            return None;
        }
    };

    // Continents: the `AreaID` 0 rows in file order, the Lua continent index.
    let mut continents = Vec::new();
    for (cont_id, cont) in wma.iter().filter(|(_, a)| a.area_id == 0) {
        // Zones: the other rows drawn on this map, sorted by `AreaTable` name, case-insensitive
        // (`0x5437b0`).
        let mut zones: Vec<WorldMapZoneView> = wma
            .iter()
            .filter(|(_, a)| a.area_id != 0 && shown_map(a) == cont.map_id)
            .map(|(id, a)| zone_view(id, a, areas, &wma, &wmo))
            .collect();
        zones.sort_by_key(|z| z.name.to_lowercase());

        let sheet = wmc.get(cont.map_id).map(|c| WorldMapSheet {
            tiles: (
                c.left_boundary,
                c.right_boundary,
                c.top_boundary,
                c.bottom_boundary,
            ),
            offset: (c.offset_x, c.offset_y),
            scale: c.scale,
            clickable: c.world_map_id != 0,
        });

        // The `.zmp` bitmap: each cell's area rolled up one parent, then the row of that area
        // drawn on this map, as a 1-based zone index.
        let zone_grid: Vec<u16> = match load_zone_map(&mut *chain, &cont.name) {
            Ok(grid) => grid
                .iter()
                .map(|&raw| {
                    let mut area_id = raw;
                    if let Some(row) = areas.get(area_id) {
                        if row.zone_id != 0 {
                            area_id = row.zone_id;
                        }
                    }
                    if area_id == 0 {
                        return 0;
                    }
                    wma.iter()
                        .find(|(_, a)| shown_map(a) == cont.map_id && a.area_id == area_id)
                        .and_then(|(id, _)| zones.iter().position(|z| z.id == id))
                        .map_or(0, |i| i as u16 + 1)
                })
                .collect(),
            Err(e) => {
                warn!("world map: no zone bitmap for {}: {e:#}", cont.name);
                Vec::new()
            }
        };

        continents.push(WorldMapContinentView {
            id: cont_id,
            map_id: cont.map_id,
            name: maps
                .0
                .name(cont.map_id)
                .unwrap_or(cont.name.as_str())
                .to_string(),
            map_file: cont.name.clone(),
            loc_rect: loc_rect(cont),
            sheet,
            zone_grid,
            zones,
            overlays: overlay_views(cont_id, areas, &wma, &wmo),
        });
    }

    // The orphans: rows below a continent whose own map is no continent's, or with no rect
    // (`0x547eb0`'s last passes), in file order.
    let continent_maps: Vec<u32> = continents.iter().map(|c| c.map_id).collect();
    let orphans = wma
        .iter()
        .filter(|(_, a)| {
            let has_rect = [a.loc_left, a.loc_right, a.loc_top, a.loc_bottom]
                .iter()
                .any(|v| v.abs() >= 2.384_185_8e-7);
            a.area_id != 0 && (!has_rect || !continent_maps.contains(&a.map_id))
        })
        .map(|(id, a)| zone_view(id, a, areas, &wma, &wmo))
        .collect();

    Some(WorldMapCatalog {
        continents,
        orphans,
        dungeon_maps: dungeons
            .rows()
            .iter()
            .map(|d| WorldMapDungeonView {
                id: d.id,
                map_id: d.map_id,
                floor_index: d.floor_index,
                y: (d.y_min, d.y_max),
                x: (d.x_min, d.x_max),
                parent_world_map_id: d.parent_world_map_id,
            })
            .collect(),
        dungeon_chunks: chunks
            .iter()
            .map(|c| WorldMapChunkView {
                map_id: c.map_id,
                wmo_group_id: c.wmo_group_id,
                dungeon_map_id: c.dungeon_map_id,
                min_z: c.min_z,
            })
            .collect(),
        transforms: transforms
            .rows()
            .iter()
            .map(|t| WorldMapTransformView {
                map_id: t.map_id,
                x: (t.x_min, t.x_max),
                y: (t.y_min, t.y_max),
                new_map_id: t.new_map_id,
                offset: (t.offset_x, t.offset_y),
                new_dungeon_map_id: t.new_dungeon_map_id,
            })
            .collect(),
        entrances: maps
            .0
            .entrances()
            .map(|(id, (map, x, y))| (id, WorldMapPoint::flat(map, x, y)))
            .collect(),
        pois: pois
            .map(|p| p.rows().map(|(_, poi)| poi_view(poi, areas)).collect())
            .unwrap_or_default(),
    })
}

/// The built catalog, kept for the process: a later login re-seeds its VM from here.
#[derive(Resource)]
pub(crate) struct WorldMapCatalogRes(pub(crate) WorldMapCatalog);

/// Push the map catalog into the VM before any interface file runs, from
/// the in-game UI load's start: addons read `GetMapContinents` and
/// `GetMapZones` at file scope, and the reference holds this DBC data from load.
pub(crate) fn seed_world_map_catalog(world: &mut World, script: &mut UiScript) {
    if !world.contains_resource::<WorldMapCatalogRes>() {
        let Some(catalog) = build_catalog_from_world(world) else {
            return;
        };
        info!(
            "world map: catalog — {} continents, {} zones, {} orphans, {} floors, {} landmarks",
            catalog.continents.len(),
            catalog
                .continents
                .iter()
                .map(|c| c.zones.len())
                .sum::<usize>(),
            catalog.orphans.len(),
            catalog.dungeon_maps.len(),
            catalog.pois.len(),
        );
        world.insert_resource(WorldMapCatalogRes(catalog));
    }
    let Some(catalog) = world.get_resource::<WorldMapCatalogRes>() else {
        return;
    };
    let catalog = catalog.0.clone();
    // The setter's landmark rebuild reads the world at the call, through the lent view.
    crate::ui_host::script::live::lend_world(world, script, |script| {
        script.set_world_map_catalog(catalog);
    });
}

/// [`build_catalog`] over the app's `Startup` resources; only a bare test world gets `None`.
fn build_catalog_from_world(world: &World) -> Option<WorldMapCatalog> {
    let assets = world.get_resource::<WorldAssets>()?;
    let maps = world.get_resource::<MapCatalogRes>()?;
    let areas = world.get_resource::<crate::game_world::area::AreaTableRes>()?;
    let pois = world.get_resource::<crate::game_world::area_poi::AreaPoiRes>();
    let mut chain = assets.chain.lock_recover();
    build_catalog(&mut chain, &areas.0, maps, pois.map(|p| &p.0))
}

/// The guard marker as a landmark source: ungated, its own icon in every slot.
pub(crate) fn marker_view(poi: &AreaPoi) -> WorldMapPoiView {
    WorldMapPoiView {
        name: poi.name.clone(),
        description: poi.description.clone(),
        icons: poi.icons,
        // Height 0, as the landmark build projects a row (`0x5445f0`).
        pos: WorldMapPoint::flat(poi.continent_id, poi.pos[0], poi.pos[1]),
        flags: poi.flags,
        ..Default::default()
    }
}

/// Our player's 128 explored words, as the map's gates read them (`0x546150`).
pub(crate) fn explored_words(store: &ObjectStore) -> Vec<u32> {
    (0..benilla_protocol::messages::PLAYER_EXPLORED_ZONES_SLOTS)
        .map(|i| store.0.player_explored_zone_slot(i))
        .collect()
}

/// Alt+click the world map to go there, a dev jump: the click's UV back through the displayed
/// rect to a world `(x, y)`, sent as `.go xy x y <mapid>` so the server finds the ground. It
/// declines on the Azeroth sheet, whose click law does not invert. The click is not consumed:
/// the stock `WorldMapButton_OnClick` still zooms into the clicked zone. It reads the VM's map and
/// raises nothing.
fn dev_map_jump(world: &mut World) {
    let Ok(Some((x, y))) = world.run_system_cached(map_jump_click) else {
        return;
    };
    let Some(script) = world.get_non_send_resource::<UiScript>() else {
        return;
    };
    let Some((u, v)) = script.world_map_uv_at(x, y) else {
        return;
    };
    let Some((map_id, (left, right, top, bottom))) = script.world_map_displayed_rect() else {
        info!("map-jump: no click→world law at the world level — zoom into a continent first");
        return;
    };
    let wy = left - (left - right) * u;
    let wx = top - (top - bottom) * v;
    let text = format!(".go xy {wx:.2} {wy:.2} {map_id}");
    info!("map-jump: {text}");
    if let Some(net) = world.get_resource::<benilla_session::net::NetCommands>() {
        let _ = net.0.send(benilla_session::net::ClientCommand::Chat {
            kind: benilla_session::net::ChatKind::Say,
            target: None,
            text: text.into(),
            language: None,
        });
    }
}

/// An Alt+click's point in the VM's y-up 768-unit root, as the pointer feed converts it.
fn map_jump_click(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
) -> Option<(f32, f32)> {
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    if !alt || !buttons.just_pressed(MouseButton::Left) {
        return None;
    }
    let window = windows.single().ok()?;
    let cursor = window.cursor_position()?;
    let s = crate::ui_host::script::seam_scale(window.height());
    Some((cursor.x / s, (window.height() - cursor.y) / s))
}

/// The world map's catalog and dev jump.
pub(crate) struct WorldMapUiPlugin;

impl Plugin for WorldMapUiPlugin {
    fn build(&self, app: &mut App) {
        // benilla's own dev affordance, with no 12340 counterpart: after the script tick, so the
        // jump hit-tests this tick's frame rects; gated at run time.
        app.add_systems(
            Update,
            dev_map_jump
                .run_if(crate::runtime::run_mode::dev_affordances)
                .in_set(crate::ui_host::script::UiDrain)
                .after(crate::game_loop::LayerDrain::Cursor)
                .before(crate::game_loop::LayerDrain::Present),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real catalog off the player's own chain, or a skip.
    fn real_catalog() -> Option<WorldMapCatalog> {
        let data = benilla_formats::wow_data_or_skip!(None);
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let areas = benilla_formats::load_area_table_catalog(&mut chain).expect("AreaTable");
        let maps = MapCatalogRes(benilla_formats::load_map_catalog(&mut chain).expect("Map"));
        let pois = benilla_formats::load_area_poi_catalog(&mut chain).expect("AreaPOI");
        Some(build_catalog(&mut chain, &areas, &maps, Some(&pois)).expect("the real catalog"))
    }

    /// 12340's four continents in `WorldMapArea` file order, Outland the one the Azeroth sheet
    /// does not click, and each with its bitmap.
    #[test]
    fn the_real_catalog_has_the_four_continents_in_file_order() {
        let Some(cat) = real_catalog() else {
            return;
        };
        assert_eq!(
            cat.continents
                .iter()
                .map(|c| (c.map_id, c.map_file.as_str()))
                .collect::<Vec<_>>(),
            [
                (1, "Kalimdor"),
                (0, "Azeroth"),
                (530, "Expansion01"),
                (571, "Northrend")
            ]
        );
        assert_eq!(
            cat.continents
                .iter()
                .map(|c| c.sheet.map(|s| s.clickable))
                .collect::<Vec<_>>(),
            [Some(true), Some(true), Some(false), Some(true)]
        );
        assert!(cat
            .continents
            .iter()
            .all(|c| c.zone_grid.len() == 128 * 128));
    }

    /// A zone is placed by the map it is drawn on: map 530's Eversong Woods is an Eastern
    /// Kingdoms zone and Azuremyst Isle a Kalimdor one, neither Outland's.
    #[test]
    fn the_blood_elf_and_draenei_zones_sit_on_their_drawn_continents() {
        let Some(cat) = real_catalog() else {
            return;
        };
        let on = |map: u32, file: &str| {
            cat.continents
                .iter()
                .find(|c| c.map_id == map)
                .is_some_and(|c| c.zones.iter().any(|z| z.map_file == file))
        };
        assert!(on(0, "EversongWoods") && !on(530, "EversongWoods"));
        assert!(on(1, "AzuremystIsle") && !on(530, "AzuremystIsle"));
        assert!(cat
            .continents
            .iter()
            .find(|c| c.map_id == 530)
            .is_some_and(|c| !c.zones.is_empty()));
    }

    /// An instance map is an orphan, and so is a rectless continent row such as Dalaran, whose
    /// default floor opens it as its own row.
    #[test]
    fn the_orphans_are_the_instance_maps_and_the_rectless_rows() {
        let Some(cat) = real_catalog() else {
            return;
        };
        let continent_maps: Vec<u32> = cat.continents.iter().map(|c| c.map_id).collect();
        let dalaran = cat
            .orphans
            .iter()
            .find(|o| o.map_file == "Dalaran")
            .expect("Dalaran is an orphan");
        assert!(continent_maps.contains(&dalaran.map_id));
        assert!(dalaran.default_dungeon_floor > 0);
        assert!(cat
            .orphans
            .iter()
            .any(|o| o.map_file == "Ulduar" && !continent_maps.contains(&o.map_id)));
        assert!(!cat.dungeon_maps.is_empty() && !cat.transforms.is_empty());
        // Every chunk row names a floor the catalog holds, so the lookup's answer always opens.
        assert!(!cat.dungeon_chunks.is_empty());
        assert!(cat.dungeon_chunks.iter().all(|c| cat
            .dungeon_maps
            .iter()
            .any(|d| d.id as i32 == c.dungeon_map_id && d.map_id == c.map_id)));
    }
}
