//! The battle map, the `Blizzard_BattlefieldMinimap` addon, loaded as SHIFT-M loads it
//! (`ToggleBattlefieldMinimap`, `UIParent.lua:216-220`). The harness is the whole manifest: the
//! addon reads globals from many of its files.

use benilla_ui::script::{
    UiScript, WorldMapCatalog, WorldMapContinentView, WorldMapOverlayView, WorldMapPlayer,
    WorldMapPoiView, WorldMapPoint, WorldMapZoneView, WorldStateUiView,
};

use super::test_live::Lent;

fn quiet(s: &mut Lent) {
    assert!(s.errors().is_empty(), "script errors: {:#?}", s.errors());
    assert!(
        s.warnings().is_empty(),
        "host warnings: {:#?}",
        s.warnings()
    );
}

/// The full interface with the addon registered but not loaded. A player exists because stock
/// OnLoads format `UnitName("player")` into their labels.
fn session() -> Lent {
    let mut s = UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    super::test_ui::seat_login(&mut s);
    let failures: Vec<String> = super::load_default_ui(&s)
        .into_iter()
        .filter(|f| {
            !super::stock_load_tests::UNPORTED
                .iter()
                .any(|(at, _)| f.contains(at))
        })
        .collect();
    assert!(failures.is_empty(), "manifest load errors: {failures:#?}");
    super::test_ui::seat_chain_addon(&mut s, "Blizzard_BattlefieldMinimap");
    s.resolve();
    let mut s = Lent::new(s);
    quiet(&mut s);
    s
}

fn overlay(texture: &str, w: u32, h: u32, ox: u32, oy: u32, bit: u32) -> WorldMapOverlayView {
    WorldMapOverlayView {
        texture: format!("Interface\\WorldMap\\WarsongGulch\\{texture}"),
        width: w,
        height: h,
        offset_x: ox,
        offset_y: oy,
        explore_bits: vec![bit],
        ..Default::default()
    }
}

/// A point at map UV `(u, v)` on the fixture's Warsong Gulch, whose rect is 1000 yd square from
/// the origin.
fn at((u, v): (f32, f32)) -> WorldMapPoint {
    WorldMapPoint {
        map: 1,
        x: 1000.0 * (1.0 - v),
        y: 1000.0 * (1.0 - u),
        z: 0.0,
    }
}

/// The player in Warsong Gulch at `uv`, off the map at `None`, with party members at theirs.
fn feed(s: &mut Lent, uv: Option<(f32, f32)>, facing: f32, party: Vec<Option<(f32, f32)>>) {
    s.set_map_world(|w| {
        w.player = Some(WorldMapPlayer {
            pos: at(uv.unwrap_or((2.0, 2.0))),
            zone: 3277,
            wmo_group: 0,
        });
        w.arrow_facing = Some(facing);
        let mut party_guids = Vec::new();
        let mut units = std::collections::HashMap::new();
        for (i, p) in party.into_iter().enumerate() {
            let guid = 0x20 + i as u64 + 1;
            party_guids.push(guid);
            if let Some(uv) = p {
                units.insert(guid, at(uv));
            }
        }
        w.party = party_guids;
        w.units = units;
    });
}

/// The flags as `AreaPOI` rows: a zone-level row with its own icon, shown while its world state
/// is set.
fn flag_poi(name: &str, icon: u32, uv: (f32, f32), state: u32) -> WorldMapPoiView {
    WorldMapPoiView {
        name: name.into(),
        icons: [icon; 9],
        pos: at(uv),
        flags: 0x84,
        world_state_id: state,
        ..Default::default()
    }
}

/// Overlays that run both arms of the stock tile walk (`Blizzard_BattlefieldMinimap.lua:139-168`):
/// `SilverwingHold` (300×200) takes a full and a remainder column and a remainder row, and
/// `WarsongLumberMill` (256×256) zeroes both `mod`s, leaving it to the `== 0 then 256` guard.
fn catalog() -> WorldMapCatalog {
    WorldMapCatalog {
        continents: vec![WorldMapContinentView {
            id: 13,
            map_id: 1,
            name: "Kalimdor".into(),
            map_file: "Kalimdor".into(),
            loc_rect: (10000.0, -10000.0, 10000.0, -10000.0),
            zones: vec![WorldMapZoneView {
                id: 443,
                name: "Warsong Gulch".into(),
                area_id: 3277,
                map_id: 1,
                display_map_id: -1,
                map_file: "WarsongGulch".into(),
                loc_rect: (1000.0, 0.0, 1000.0, 0.0),
                overlays: vec![
                    overlay("SilverwingHold", 300, 200, 100, 50, 1),
                    overlay("WarsongLumberMill", 256, 256, 400, 300, 2),
                ],
                ..Default::default()
            }],
            ..Default::default()
        }],
        pois: vec![
            flag_poi("Silverwing Flag", 6, (0.25, 0.5), 1),
            flag_poi("Warsong Flag", 9, (0.75, 0.25), 2),
        ],
        ..Default::default()
    }
}

/// Put the session in a battleground and press SHIFT-M.
fn open(s: &mut Lent) {
    s.set_world_map_catalog(catalog());
    s.set_world_map_explored(vec![0b110; 64]);
    feed(s, Some((0.5, 0.5)), 0.0, Vec::new());
    s.set_world_state_ui(vec![WorldStateUiView {
        ui_state: 1,
        text: "Flags captured: 2".into(),
        ..Default::default()
    }]);
    s.tick(0.0);
    s.fire_event("UPDATE_WORLD_STATES", vec![]);
    s.run("ToggleBattlefieldMinimap()").expect("SHIFT-M");
    assert!(
        s.eval::<bool>("return BattlefieldMinimap:IsShown()")
            .unwrap(),
        "the battle map is up"
    );
}

fn shown(s: &mut Lent, frame: &str) -> bool {
    s.eval::<bool>(&format!("return {frame}:IsShown()"))
        .unwrap_or_else(|e| panic!("{frame}:IsShown() — {e}"))
}

fn num(s: &mut Lent, expr: &str) -> f64 {
    s.eval::<f64>(&format!("return {expr}"))
        .unwrap_or_else(|e| panic!("{expr} — {e}"))
}

/// Overlays are cut into 256-px tiles scaled by `BattlefieldMinimap1:GetWidth()/256` (56/256);
/// every number below is that arithmetic done by hand from [`catalog`], and the revealed list
/// is the one the setter built (`0x546836`-`0x5468a8`).
#[test]
fn the_overlay_textures_are_cut_from_the_revealed_overlays() {
    let _data = benilla_formats::wow_data_or_skip!();
    let mut s = session();
    open(&mut s);

    // The `<OnShow>` already ran `SetMapToCurrentZone()` and `BattlefieldMinimap_Update()`.
    assert_eq!(
        s.eval::<String>("return GetMapInfo()").unwrap(),
        "WarsongGulch"
    );
    for i in [1, 7, 12] {
        assert_eq!(
            s.eval::<String>(&format!("return BattlefieldMinimap{i}:GetTexture()"))
                .unwrap(),
            format!("Interface\\WorldMap\\WarsongGulch\\WarsongGulch{i}"),
            "detail tile {i}"
        );
    }

    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 2);
    assert_eq!(
        s.eval::<i64>("return NUM_BATTLEFIELDMAP_OVERLAYS").unwrap(),
        3,
        "2 + 1 tiles: the 300×200 overlay needs two, the 256×256 one needs one"
    );

    // The reference's `GetTexCoord` returns `(ULx, ULy, LLx, LLy, URx, URy, LRx, LRy)`; the
    // `(left, right, top, bottom)` rect is positions 1, 5, 2, 4.
    let tex_rect = |s: &mut Lent, n: u32| -> (f64, f64, f64, f64) {
        let (l, t, _, b, r, ..): (f64, f64, f64, f64, f64, f64, f64, f64) = s
            .eval(&format!(
                "return BattlefieldMinimapOverlay{n}:GetTexCoord()"
            ))
            .unwrap();
        (l, r, t, b)
    };
    let seat = |s: &mut Lent, n: u32| -> (String, String, f64, f64) {
        s.eval(&format!(
            "local p, r, rp, x, y = BattlefieldMinimapOverlay{n}:GetPoint(1) return p, rp, x, y"
        ))
        .unwrap()
    };
    const SCALE: f64 = 56.0 / 256.0;

    // Tile 1: a full 256-px column, 200 px of a 256-px file tall, at the (100, 50) offset, y down.
    assert_eq!(
        s.eval::<String>("return BattlefieldMinimapOverlay1:GetTexture()")
            .unwrap(),
        "Interface\\WorldMap\\WarsongGulch\\SilverwingHold1"
    );
    assert_eq!(
        (
            num(&mut s, "BattlefieldMinimapOverlay1:GetWidth()"),
            num(&mut s, "BattlefieldMinimapOverlay1:GetHeight()")
        ),
        (256.0 * SCALE, 200.0 * SCALE)
    );
    assert_eq!(tex_rect(&mut s, 1), (0.0, 1.0, 0.0, 200.0 / 256.0));
    assert_eq!(
        seat(&mut s, 1),
        (
            "TOPLEFT".into(),
            "TOPLEFT".into(),
            100.0 * SCALE,
            -(50.0 * SCALE)
        )
    );

    // Tile 2, the remainder column: 44 px in a 64-px power-of-two file, one tile right of tile 1.
    assert_eq!(
        s.eval::<String>("return BattlefieldMinimapOverlay2:GetTexture()")
            .unwrap(),
        "Interface\\WorldMap\\WarsongGulch\\SilverwingHold2"
    );
    assert_eq!(
        num(&mut s, "BattlefieldMinimapOverlay2:GetWidth()"),
        44.0 * SCALE
    );
    assert_eq!(tex_rect(&mut s, 2), (0.0, 44.0 / 64.0, 0.0, 200.0 / 256.0));
    assert_eq!(
        seat(&mut s, 2),
        (
            "TOPLEFT".into(),
            "TOPLEFT".into(),
            (100.0 + 256.0) * SCALE,
            -(50.0 * SCALE)
        )
    );

    // Tile 3: 256×256 zeroes both `mod`s, so only the `== 0 then 256` guards keep it whole.
    assert_eq!(
        s.eval::<String>("return BattlefieldMinimapOverlay3:GetTexture()")
            .unwrap(),
        "Interface\\WorldMap\\WarsongGulch\\WarsongLumberMill1"
    );
    assert_eq!(
        (
            num(&mut s, "BattlefieldMinimapOverlay3:GetWidth()"),
            num(&mut s, "BattlefieldMinimapOverlay3:GetHeight()")
        ),
        (56.0, 56.0)
    );
    assert_eq!(tex_rect(&mut s, 3), (0.0, 1.0, 0.0, 1.0));
    for n in 1..=3 {
        assert!(
            shown(&mut s, &format!("BattlefieldMinimapOverlay{n}")),
            "overlay tile {n} is lit"
        );
    }

    // Un-explore the lumber mill: two tiles stay lit and the third parks; the pool never shrinks.
    s.set_world_map_explored(vec![0b010; 64]);
    s.tick(0.0); // the push queues WORLD_MAP_UPDATE, the addon's own repaint event
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 1);
    assert!(
        shown(&mut s, "BattlefieldMinimapOverlay1") && shown(&mut s, "BattlefieldMinimapOverlay2")
    );
    assert!(
        !shown(&mut s, "BattlefieldMinimapOverlay3"),
        "the tail parks hidden rather than being destroyed"
    );
    assert_eq!(
        s.eval::<i64>("return NUM_BATTLEFIELDMAP_OVERLAYS").unwrap(),
        3,
        "…and the pool keeps its high-water mark"
    );
    quiet(&mut s);
}

/// The battle map's own update reads `GetPlayerMapPosition` with the world map hidden: a mover
/// position and a party record written in the turn seat the mini arrow and the party blip at
/// the new place on the call (`0x54590e` -> `0x5444f0`, `0x544525` -> `0x54453c`).
#[test]
fn the_battle_map_reads_the_live_positions_with_the_world_map_hidden() {
    use super::characterization_tests::{Rig, OBJECT_TYPE_PLAYER};
    use benilla_protocol::SessionEvent;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.app
        .world_mut()
        .insert_resource(benilla_world::terrain_stream::CurrentArea(Some(12)));
    rig.run(3);
    rig.packets(
        vec![
            SessionEvent::GroupList {
                group_type: 0,
                own_flags: 0,
                own_roles: 0,
                members: vec![benilla_protocol::messages::GroupMemberEntry {
                    name: "Mate".into(),
                    guid: 0x20,
                    status: 1,
                    flags: 0,
                    roles: 0,
                }],
                leader: super::characterization_tests::ME,
                loot: Some(benilla_protocol::messages::GroupLootInfo {
                    method: 3,
                    master: 0,
                    threshold: 2,
                }),
                difficulties: None,
                lfg_restricted: false,
                lfg_status: 0,
                lfg_slot: 0,
                battleground: false,
                group_guid: 0,
                counter: 0,
            },
            SessionEvent::PartyMemberStats {
                guid: 0x20,
                full: true,
                info: Box::new(benilla_protocol::messages::PartyMemberStatsInfo {
                    status: Some(1),
                    zone: Some(12),
                    position: Some((-8949, -132)),
                    ..Default::default()
                }),
            },
        ],
        3,
    );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        assert!(
            !s.eval::<bool>("return WorldMapFrame:IsShown()").unwrap(),
            "the world map is hidden"
        );
        s.run("ToggleBattlefieldMinimap()").unwrap();
        assert!(
            s.eval::<bool>("return BattlefieldMinimap:IsShown()")
                .unwrap(),
            "the battle map opened with the world map hidden"
        );
        assert_eq!(
            s.eval::<String>("return GetMapInfo()").unwrap(),
            "Elwynn",
            "the battle map selected the player's zone"
        );
    })
    .expect("a VM");
    // One turn: our mover moves to Goldshire and the party record to Goldshire too, then the
    // battle map's update runs before any frame can copy anything.
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .pos = benilla_assets::coords::wow_to_bevy([-9464.0, 62.0, 56.0]);
    {
        let mut group = rig
            .app
            .world_mut()
            .resource_mut::<crate::ui_party::GroupState>();
        if let Some(state) = group.stats.get_mut(&0x20) {
            state.position = Some((-9464, 62));
        }
    }
    let (pos, arrow, blip) = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run("BattlefieldMinimap_OnUpdate(BattlefieldMinimap, 0.1)")
            .unwrap();
        s.eval::<(String, bool, bool)>(
            r#"local w, h = BattlefieldMinimap:GetWidth(), BattlefieldMinimap:GetHeight()
               local px, py = GetPlayerMapPosition("player")
               local bx, by = GetPlayerMapPosition("party1")
               local _, _, _, ax, ay = PlayerMiniArrowFrame:GetPoint(1)
               local _, _, _, fx, fy = BattlefieldMinimapParty1:GetPoint(1)
               return string.format("%.4f,%.4f|%.4f,%.4f", px, py, bx, by),
                      PlayerMiniArrowFrame:IsShown()
                          and math.abs(ax - px * w) < 0.01 and math.abs(ay + py * h) < 0.01,
                      BattlefieldMinimapParty1:IsShown()
                          and math.abs(fx - bx * w) < 0.01 and math.abs(fy + by * h) < 0.01"#,
        )
        .unwrap()
    })
    .expect("a VM");
    assert_eq!(pos, "0.4245,0.6586|0.4245,0.6586");
    assert!(arrow, "the mini arrow sits at the written position");
    assert!(blip, "the party blip sits at the written record");
    // The world map stayed hidden the whole time.
    super::live::with_live_world(rig.app.world_mut(), |s| {
        assert!(!s.eval::<bool>("return WorldMapFrame:IsShown()").unwrap());
    })
    .expect("a VM");
}
