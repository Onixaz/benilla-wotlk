//! The world map, the stock 3.3.5a `WorldMapFrame.xml` on the production load over the real
//! catalog: it loads, opens on the player's zone, and the stock buttons walk zone, continent,
//! the Azeroth sheet and the cosmic one.

use benilla_ui::script::{WorldMapPlayer, WorldMapPoint};

use super::test_live::Lent;

/// Errors from the map's own code; the production load carries unrelated 3.3.5a gaps.
fn map_errors(errors: impl IntoIterator<Item = String>) -> Vec<String> {
    errors
        .into_iter()
        .filter(|e| e.contains("WorldMap") || e.contains("ArrowFrame"))
        .collect()
}

/// The production load with the real catalog and the player at Goldshire, Elwynn Forest.
fn session() -> (Lent, Vec<String>) {
    let (s, failures) = super::layer_tests::production_load_with("worldmap", false, "", |_| {});
    let mut s = Lent::new(s);
    let data = benilla_formats::wow_data().expect("install");
    let mut chain = benilla_formats::open_chain(&data).unwrap();
    let areas = benilla_formats::load_area_table_catalog(&mut chain).unwrap();
    let maps =
        benilla_assets::MapCatalogRes(benilla_formats::load_map_catalog(&mut chain).unwrap());
    let pois = benilla_formats::load_area_poi_catalog(&mut chain).unwrap();
    let catalog =
        crate::frames::world_map::build_catalog(&mut chain, &areas, &maps, Some(&pois)).unwrap();
    s.set_map_world(|w| {
        w.player = Some(WorldMapPlayer {
            pos: WorldMapPoint {
                map: 0,
                x: -9464.0,
                y: 62.0,
                z: 0.0,
            },
            zone: 12,
            wmo_group: 0,
        });
    });
    s.set_world_map_catalog(catalog);
    s.sync_world_map_to_player_zone();
    s.tick(0.01);
    (s, failures)
}

/// The reported symptom: the stock `OnLoad` ran to its end (it stopped at its first statement,
/// `SetClampRectInsets`), and M opens the map on the player's zone with its tiles and arrow.
#[test]
fn the_stock_map_loads_and_opens_on_the_players_zone() {
    benilla_formats::wow_data_or_skip!();
    let _l = crate::runtime::local_state::test_env::ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut s, failures) = session();
    let failures = map_errors(failures);
    assert!(failures.is_empty(), "load failures: {failures:#?}");
    let _ = s.take_errors();

    s.run(
        r#"
        assert(WorldMapFrame.numQuests == 0, "OnLoad ran to its last line")
        assert(math.abs(WorldMapDetailFrame:GetScale() - WORLDMAP_QUESTLIST_SIZE) < 1e-6)
        assert(PlayerArrowFrame and math.abs(PlayerArrowEffectFrame:GetAlpha() - 165 / 255) < 1e-6)
        assert(WorldMapBlobFrame:GetObjectType() == "QuestPOIFrame")
        -- `WorldMapFrame_ResetFrameLevels` lifts the window to 87; its buttons ride along above
        -- its art, as `SetFrameLevel` carries the children (`0x49ea50`).
        local top = WorldMapFrame:GetFrameLevel()
        assert(top == WORLDMAP_POI_FRAMELEVEL - 13, "window level " .. top)
        for _, f in ipairs({ WorldMapZoomOutButton, WorldMapContinentDropDown, WorldMapZoneDropDown }) do
            assert(f:GetFrameLevel() > top, f:GetName() .. " sits above the window's art")
        end
        "#,
    )
    .unwrap();

    // The M binding (`Bindings.xml`: `ToggleFrame(WorldMapFrame)`).
    s.run("ToggleFrame(WorldMapFrame)").unwrap();
    s.run("WorldMapFrame_UpdateMap()").unwrap();
    s.run("this = WorldMapButton WorldMapButton_OnUpdate(WorldMapButton, 0.1) this = nil")
        .unwrap();
    s.run("WorldMapFrame_OnUpdate(WorldMapFrame)").unwrap();
    let errors = map_errors(s.take_errors());
    assert!(errors.is_empty(), "map errors: {errors:#?}");
    assert!(s.eval::<bool>("return WorldMapFrame:IsShown()").unwrap());
    assert_eq!(
        s.eval::<(String, i64)>("return GetMapInfo(), GetCurrentMapContinent()")
            .unwrap(),
        ("Elwynn".into(), 2)
    );
    assert_eq!(
        s.eval::<String>("return WorldMapDetailTile1:GetTexture()")
            .unwrap()
            .to_ascii_lowercase(),
        "interface\\worldmap\\elwynn\\elwynn1"
    );
    let (u, v) = s
        .eval::<(f64, f64)>(r#"return GetPlayerMapPosition("player")"#)
        .unwrap();
    assert!(
        u > 0.0 && u < 1.0 && v > 0.0 && v < 1.0,
        "Goldshire on Elwynn: {u} {v}"
    );
    assert!(
        s.eval::<bool>("return PlayerArrowFrame:IsShown()").unwrap(),
        "the arrow is up"
    );
    assert!(!s
        .eval::<bool>("return WorldMapLevelDropDown:IsShown()")
        .unwrap());

    s.run("ToggleFrame(WorldMapFrame)").unwrap();
    let errors = map_errors(s.take_errors());
    assert!(errors.is_empty(), "close errors: {errors:#?}");
    assert!(!s.eval::<bool>("return WorldMapFrame:IsShown()").unwrap());
}

/// The stock zoom-out button walks Elwynn, the Eastern Kingdoms, the Azeroth sheet and the cosmic
/// one, where the zoom out disables and the Outland and Azeroth buttons show; those and the
/// dropdowns come back down.
#[test]
fn the_stock_buttons_walk_every_level() {
    benilla_formats::wow_data_or_skip!();
    let _l = crate::runtime::local_state::test_env::ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut s, _) = session();
    s.run("ToggleFrame(WorldMapFrame)").unwrap();
    let _ = s.take_errors();
    let at = |s: &mut Lent| -> (Option<String>, i64, i64) {
        s.eval("return GetMapInfo(), GetCurrentMapContinent(), GetCurrentMapZone()")
            .unwrap()
    };
    let zoom_out = |s: &mut Lent| s.run("WorldMapZoomOutButton_OnClick()").unwrap();

    assert_eq!(at(&mut s).0.as_deref(), Some("Elwynn"));
    zoom_out(&mut s);
    assert_eq!(at(&mut s), (Some("Azeroth".into()), 2, 0));
    zoom_out(&mut s);
    assert_eq!(at(&mut s), (None, 0, 0));
    assert_eq!(
        s.eval::<String>("return WorldMapDetailTile1:GetTexture()")
            .unwrap()
            .to_ascii_lowercase(),
        "interface\\worldmap\\world\\world1"
    );
    zoom_out(&mut s);
    assert_eq!(at(&mut s), (None, -1, 0));
    assert!(s
        .eval::<bool>(
            "return OutlandButton:IsShown() and AzerothButton:IsShown() \
             and WorldMapZoomOutButton:IsEnabled() == 0"
        )
        .unwrap());

    s.run("OutlandButton:Click()").unwrap();
    assert_eq!(at(&mut s), (Some("Expansion01".into()), 3, 0));
    s.run("SetMapZoom(-1) AzerothButton:Click()").unwrap();
    assert_eq!(at(&mut s), (None, 0, 0));
    // The continent dropdown's fourth row, then its zone dropdown's first.
    s.run(
        "WorldMapContinentButton_OnClick({ GetID = function() return 4 end }) \
         WorldMapZoneButton_OnClick({ GetID = function() return 1 end })",
    )
    .unwrap();
    let (file, c, z) = at(&mut s);
    assert_eq!((c, z), (4, 1), "{file:?}");
    let errors = map_errors(s.take_errors());
    assert!(errors.is_empty(), "map errors: {errors:#?}");
}

/// Quest 33's POI lines at the call, for the stock map's quest pass.
struct PoiLines(benilla_ui::script::QuestPoiLines);

impl benilla_ui::script::LiveState for PoiLines {
    fn unit_flags(&self, _: u64) -> Option<u32> {
        None
    }

    fn unit_health(&self, _: u64) -> Option<u32> {
        None
    }

    fn active_player(&self) -> Option<u64> {
        None
    }

    fn has_control(&self) -> bool {
        true
    }

    fn far_sight(&self) -> bool {
        false
    }

    fn quest_poi_lines(
        &self,
        quest_id: u32,
        _get: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Option<benilla_ui::script::QuestPoiLines>> {
        Some((quest_id == 33).then(|| self.0.clone()))
    }

    fn active_player_held(&self) -> bool {
        super::test_live::map_active_player_held()
    }

    fn unit_base(&self, base: benilla_ui::script::UnitBase) -> Option<u64> {
        super::test_live::map_unit_base(base)
    }

    fn unit_token(
        &self,
        base: benilla_ui::script::UnitBase,
        hops: benilla_ui::script::Hops<'_>,
        focus: u64,
    ) -> Option<Option<u64>> {
        super::test_live::map_unit_token(base, hops, focus)
    }

    fn unit_tables(&self) -> Option<benilla_ui::script::UnitGuids> {
        super::test_live::map_unit_tables()
    }

    fn world_map_unit_position(&self, guid: u64) -> Option<WorldMapPoint> {
        super::test_live::map_unit_position(guid)
    }

    fn world_map_player(&self) -> Option<WorldMapPlayer> {
        super::test_live::map_player()
    }

    fn world_map_wmo_group(&self) -> u32 {
        super::test_live::map_wmo_group()
    }

    fn world_map_explored_words(&self) -> Option<Vec<u32>> {
        super::test_live::map_explored_words()
    }

    fn world_map_corpse(&self) -> Option<WorldMapPoint> {
        super::test_live::map_corpse()
    }

    fn world_map_release(&self) -> Option<WorldMapPoint> {
        super::test_live::map_release()
    }

    fn world_map_gossip_poi(&self) -> Option<benilla_ui::script::WorldMapPoiView> {
        super::test_live::map_gossip_poi()
    }
}

/// The stock map's quest pass and its Show Map path: `WorldMapFrame_UpdateQuests` places the
/// quest's icon through `QuestPOIUpdateIcons` and reads it back, and `WorldMap_OpenToQuest` asks
/// `GetQuestWorldMapAreaID`; neither raises, and the icon sits on Elwynn.
#[test]
fn the_stock_map_places_and_opens_a_quest_poi() {
    use benilla_ui::script::{
        QuestLogEntryView, QuestLogState, QuestPoiLines, QuestPoiRegion, QuestPoiView,
    };
    benilla_formats::wow_data_or_skip!();
    let _l = crate::runtime::local_state::test_env::ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut s, _) = session();
    let _ = s.take_errors();
    const QUEST: u32 = 33;
    s.seed_quest_log(QuestLogState {
        entries: vec![
            QuestLogEntryView {
                title: "Elwynn Forest".into(),
                is_header: true,
                ..Default::default()
            },
            QuestLogEntryView {
                quest_id: QUEST,
                title: "Wolves Across the Border".into(),
                level: 2,
                complete: 1,
                poi_objectives: u32::MAX,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    s.apply_quest_pois(vec![QuestPoiView {
        quest_id: QUEST,
        regions: vec![QuestPoiRegion {
            objective: -1,
            map: 0,
            area: 30,
            floor: 0,
            flags: 0,
            center: (-9464, 62),
            outline: vec![(-9464, 62)],
            priority: 0,
        }],
    }]);
    let mut lines_v = PoiLines(QuestPoiLines {
        top_area: 12,
        ..Default::default()
    });
    crate::ui_host::script::test_live::lending(&mut lines_v, || {
        s.run("ToggleFrame(WorldMapFrame) WorldMapFrame_UpdateQuests()")
            .unwrap();
        let errors = map_errors(s.take_errors());
        assert!(errors.is_empty(), "quest pass errors: {errors:#?}");
        let (complete, u, v, objective) = s
            .eval::<(bool, f64, f64, i64)>(&format!("return QuestPOIGetIconInfo({QUEST})"))
            .unwrap();
        assert!(complete, "an all-ones mask is the turn-in icon");
        assert!(
            u > 0.0 && u < 1.0 && v > 0.0 && v < 1.0,
            "on Elwynn: {u} {v}"
        );
        assert_eq!(objective, -1);
        assert_eq!(
            s.eval::<(i64, i64)>(&format!("return GetQuestWorldMapAreaID({QUEST})"))
                .unwrap(),
            (30, 0),
            "the turn-in region's own row"
        );
        s.run(&format!("WorldMap_OpenToQuest({QUEST})")).unwrap();
        let errors = map_errors(s.take_errors());
        assert!(errors.is_empty(), "open-to-quest errors: {errors:#?}");
        assert!(
            s.eval::<bool>("return WorldMapFrame.blockWorldMapUpdate == nil")
                .unwrap(),
            "the open finished, so later map updates are not dropped"
        );
    });
}

/// A selected quest's blob draws from its cached mesh, the cursor over it answers its quest and
/// objective count (`0x58e9c0`), and a closed map extracts no blob.
#[test]
fn the_stock_map_draws_and_hovers_a_quest_blob() {
    use benilla_ui::script::{
        QuadContent, QuestLogEntryView, QuestLogState, QuestPoiRegion, QuestPoiView,
    };
    benilla_formats::wow_data_or_skip!();
    let _l = crate::runtime::local_state::test_env::ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut s, _) = session();
    let _ = s.take_errors();
    const QUEST: u32 = 54;
    s.seed_quest_log(QuestLogState {
        entries: vec![
            QuestLogEntryView {
                title: "Elwynn Forest".into(),
                is_header: true,
                ..Default::default()
            },
            QuestLogEntryView {
                quest_id: QUEST,
                title: "Report to Goldshire".into(),
                level: 5,
                poi_objectives: 1,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    s.apply_quest_pois(vec![QuestPoiView {
        quest_id: QUEST,
        regions: vec![QuestPoiRegion {
            objective: 0,
            map: 0,
            area: 30,
            floor: 0,
            flags: 0,
            center: (-9464, 62),
            outline: vec![(-9600, -100), (-9300, -100), (-9300, 250), (-9600, 250)],
            priority: 0,
        }],
    }]);
    s.run(&format!(
        "ToggleFrame(WorldMapFrame) WorldMapBlobFrame:Show() WorldMapFrame_UpdateQuests() \
         WorldMapBlobFrame:DrawQuestBlob({QUEST}, true)"
    ))
    .unwrap();
    let errors = map_errors(s.take_errors());
    assert!(errors.is_empty(), "blob errors: {errors:#?}");
    s.resolve();
    let blobs = |s: &Lent| {
        s.extract().into_iter().find_map(|q| match q.content {
            QuadContent::QuestBlobs(p) => Some(p),
            _ => None,
        })
    };
    let first = blobs(&s).expect("the open map draws the blob");
    assert_eq!(first.0.fill.len(), 20, "one fan triangle per spline point");
    assert_eq!(first.0.border.len(), 20);
    assert_eq!((first.0.fill_alpha, first.0.border_alpha), (128, 192));
    assert_eq!(
        blobs(&s).expect("still drawn"),
        first,
        "an unchanged walk reuses the cached mesh"
    );

    let (u, v) = s
        .eval::<(f64, f64)>(r#"return GetPlayerMapPosition("player")"#)
        .unwrap();
    let (index, count) = s
        .eval::<(i64, i64)>(&format!(
            "return WorldMapBlobFrame:UpdateMouseOverTooltip({u}, {v})"
        ))
        .unwrap();
    assert_eq!(
        (index, count),
        (2, 1),
        "the quest's log row and one objective"
    );
    assert_eq!(
        s.eval::<(i64, i64)>(
            "return WorldMapBlobFrame:GetNumTooltips(), WorldMapBlobFrame:GetTooltipIndex(1)"
        )
        .unwrap(),
        (1, 0)
    );
    assert_eq!(
        s.eval::<i64>("return select('#', WorldMapBlobFrame:UpdateMouseOverTooltip(0.01, 0.01))")
            .unwrap(),
        0,
        "off the blob nothing answers"
    );
    assert_eq!(
        s.eval::<i64>("return WorldMapBlobFrame:GetNumTooltips()")
            .unwrap(),
        0
    );

    s.run(&format!("WorldMapBlobFrame:DrawQuestBlob({QUEST}, false)"))
        .unwrap();
    s.resolve();
    assert!(
        blobs(&s).is_none_or(|p| p.0.fill.is_empty()),
        "the removed quest leaves no fill"
    );
    s.run(&format!(
        "WorldMapBlobFrame:DrawQuestBlob({QUEST}, true) ToggleFrame(WorldMapFrame)"
    ))
    .unwrap();
    s.resolve();
    assert!(blobs(&s).is_none(), "a closed map extracts no blob");
}

/// The Quest Log's Show Map button finishes its open, so a later map update still paints the tiles.
#[test]
fn the_quest_log_show_map_button_leaves_the_map_updating() {
    use benilla_ui::script::{QuestLogEntryView, QuestLogState, QuestPoiRegion, QuestPoiView};
    benilla_formats::wow_data_or_skip!();
    let _l = crate::runtime::local_state::test_env::ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut s, _) = session();
    let _ = s.take_errors();
    const QUEST: u32 = 60;
    s.seed_quest_log(QuestLogState {
        entries: vec![
            QuestLogEntryView {
                title: "Elwynn Forest".into(),
                is_header: true,
                ..Default::default()
            },
            QuestLogEntryView {
                quest_id: QUEST,
                title: "Kobold Candles".into(),
                level: 7,
                poi_objectives: 1,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    s.apply_quest_pois(vec![QuestPoiView {
        quest_id: QUEST,
        regions: vec![QuestPoiRegion {
            objective: 0,
            map: 0,
            area: 30,
            floor: 0,
            flags: 0,
            center: (-9464, 62),
            outline: vec![(-9600, -100), (-9300, -100), (-9300, 250), (-9600, 250)],
            priority: 0,
        }],
    }]);
    s.run("ShowUIPanel(QuestLogFrame) QuestLog_SetSelection(2) QuestLogFrameShowMapButton:Click()")
        .unwrap();
    let errors = map_errors(s.take_errors());
    assert!(errors.is_empty(), "show map errors: {errors:#?}");
    assert!(
        s.eval::<bool>(
            "return WorldMapFrame:IsShown() and WorldMapFrame.blockWorldMapUpdate == nil"
        )
        .unwrap(),
        "the click opened the map and finished its open"
    );
    s.run("WorldMapDetailTile1:SetTexture(nil)").unwrap();
    s.fire_event("WORLD_MAP_UPDATE", vec![]);
    let tile = s
        .eval::<Option<String>>("return WorldMapDetailTile1:GetTexture()")
        .unwrap();
    assert!(
        tile.is_some_and(|t| t.contains("Elwynn")),
        "the later update set the zone's tiles"
    );
}
