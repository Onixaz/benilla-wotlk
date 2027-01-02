//! The engine unit tooltip builder: the level line, the flag lines, the world-mouseover drive and
//! the health-bar watcher.

use super::common::script;
use crate::script::*;

/// Stand-in level-line strings, deliberately not the shipped wording: the enUS templates repeat
/// other globals word for word, so only a marked stand-in shows which key was reached.
fn seed_level_strings(s: &mut UiScript) {
    s.run(
        r#"
        TOOLTIP_UNIT_LEVEL            = "[LEVEL %s]"
        TOOLTIP_UNIT_LEVEL_CLASS      = "[LEVEL_CLASS %s %s]"
        TOOLTIP_UNIT_LEVEL_TYPE       = "[LEVEL_TYPE %s %s]"
        TOOLTIP_UNIT_LEVEL_CLASS_TYPE = "[LEVEL_CLASS_TYPE %s %s %s]"
        TOOLTIP_UNIT_LEVEL_RACE_CLASS = "[LEVEL_RACE_CLASS %s %s %s]"
        TOOLTIP_UNIT_LEVEL_RACE_CLASS_TYPE = "[LEVEL_RACE_CLASS_TYPE %s %s %s %s]"
        CORPSE = "[CORPSE]"
        PLAYER = "[PLAYER]"
        ELITE  = "[ELITE]"
        BOSS   = "[BOSS]"
        UNIT_SKINNABLE_LEATHER = "[SKINNABLE_LEATHER]"
        UNIT_SKINNABLE_ROCK    = "[SKINNABLE_ROCK]"
    "#,
    )
    .unwrap();
}

fn wolf() -> UnitState {
    UnitState {
        exists: true,
        guid: 0xF130_0000_4500_0001,
        name: Some("Timber Wolf".into()),
        health: 30,
        max_health: 50,
        level: 10,
        reaction: 2, // hostile
        creature_type_name: Some("Beast".into()),
        rank: 2, // rare-elite prints ELITE (the byte table)
        skinnable: Some("UNIT_SKINNABLE_LEATHER"),
        ..Default::default()
    }
}

/// The builder's bar is at the health field, not at the copy predicted off the combat log
/// (`0x621341`).
#[test]
fn the_plates_bar_is_built_at_the_health_field() {
    let mut s = script();
    seed_level_strings(&mut s);
    s.set_screen_size(800.0, 600.0);
    let predicted = UnitState {
        field_health: Some(42),
        ..wolf()
    };
    s.set_unit("target", Some(predicted));
    s.run(
        r#"
        local a = CreateFrame("Button", "UF1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        local bar = CreateFrame("StatusBar", "TTStatusBar", tt)
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetUnit("target") assert(tt:IsShown())
        assert(bar:GetValue() == 42, "got " .. bar:GetValue())
    "#,
    )
    .unwrap();
}

/// A creature: gold name, subtitle, the CLASS_TYPE level line, red Skinnable.
#[test]
fn creature_line_law() {
    let mut s = script();
    seed_level_strings(&mut s);
    s.set_screen_size(800.0, 600.0);
    let mut u = wolf();
    u.subtitle = Some("Alpha".into());
    s.set_unit("target", Some(u));
    s.set_player_req_state(PlayerReqState {
        level: 12,
        ..Default::default()
    });
    s.run(
        r#"
        local a = CreateFrame("Button", "UF1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetUnit("target") assert(tt:IsShown())
        assert(TTTextLeft1:GetText() == "Timber Wolf")
        assert(TTTextLeft2:GetText() == "Alpha")
        assert(TTTextLeft3:GetText() == "[LEVEL_CLASS_TYPE 10 Beast [ELITE]]", "got " .. TTTextLeft3:GetText())
        assert(TTTextLeft4:GetText() == "[SKINNABLE_LEATHER]")
        -- A RECOGNISED token naming nothing answers nil...
        assert(tt:SetUnit("party4") == nil, "a recognised but absent unit answers nil")
        -- ...and so does an unrecognised one: the token resolver raises for none.
        assert(tt:SetUnit("nosuch") == nil, "an unrecognised token answers nil")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// The skinnable line is the GlobalString the app names (`0x620ee0`), and a unit without one, a
/// player's body among them, has no line.
#[test]
fn the_skinnable_line_reads_its_kind_and_a_player_has_none() {
    let mut s = script();
    seed_level_strings(&mut s);
    s.set_screen_size(800.0, 600.0);
    let mut elemental = wolf();
    elemental.skinnable = Some("UNIT_SKINNABLE_ROCK");
    s.set_unit("target", Some(elemental));
    s.set_player_req_state(PlayerReqState {
        level: 12,
        ..Default::default()
    });
    s.run(
        r#"
        local a = CreateFrame("Button", "UF1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        TT = CreateFrame("GameTooltip", "TT")
        TT:SetOwner(a, "ANCHOR_RIGHT")
        TT:SetUnit("target") assert(TT:IsShown())
        assert(TTTextLeft3:GetText() == "[SKINNABLE_ROCK]", "got " .. tostring(TTTextLeft3:GetText()))
    "#,
    )
    .unwrap();
    s.set_unit(
        "target",
        Some(UnitState {
            skinnable: None,
            ..wolf()
        }),
    );
    s.run(
        r#"
        TT:SetUnit("target") assert(TT:IsShown())
        assert(TT:NumLines() == 2, "no skinnable line, got " .. TT:NumLines())
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// A creature just seen: its descriptor fields are in, but the record fields (name, subtitle, type,
/// rank, civilian) wait for the `SMSG_CREATURE_QUERY_RESPONSE` that fills unit `+0x964`.
fn unqueried_wolf() -> UnitState {
    UnitState {
        exists: true,
        has_object: true,
        name: None,
        health: 30,
        max_health: 50,
        level: 10,
        reaction: 2, // hostile
        skinnable: Some("UNIT_SKINNABLE_LEATHER"),
        guid: 0xF130_0000_0000_0001,
        ..Default::default()
    }
}

/// The unit's name getter reads the name, as for `UnitName`, and every miss, a null unit `+0x964`
/// among them, ends at the GlobalString `UNKNOWNOBJECT`. The `"player"` fast path is the binding's.
#[test]
fn a_pending_name_titles_unknownobject_and_the_answer_replaces_it() {
    let mut s = script();
    seed_level_strings(&mut s);
    s.set_screen_size(800.0, 600.0);
    s.set_unit("target", Some(unqueried_wolf()));
    s.set_player_req_state(PlayerReqState {
        level: 12,
        ..Default::default()
    });
    s.run(
        r#"
        UNKNOWNOBJECT = "Unknown"   -- GlobalStrings.lua:4444, enUS
        local a = CreateFrame("Button", "UF1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetUnit("target") assert(tt:IsShown())
        assert(TTTextLeft1:GetText() == UNKNOWNOBJECT,
               "the title is the GlobalString, got '" .. tostring(TTTextLeft1:GetText()) .. "'")
        -- The record's other lines are absent with it: no subtitle, and the level line takes the
        -- bare TOOLTIP_UNIT_LEVEL template because both the CLASS and TYPE slots are the record's.
        assert(TTTextLeft2:GetText() == "[LEVEL 10]", "got " .. TTTextLeft2:GetText())
        -- The descriptor's own lines are NOT the record's and show anyway.
        assert(TTTextLeft3:GetText() == "[SKINNABLE_LEATHER]")
    "#,
    )
    .unwrap();

    // The query answers: the next render replaces the placeholder and fills the record's lines.
    let mut answered = unqueried_wolf();
    answered.name = Some("Timber Wolf".into());
    answered.subtitle = Some("Alpha".into());
    answered.creature_type_name = Some("Beast".into());
    answered.rank = 2;
    s.set_unit("target", Some(answered));
    s.run(
        r#"
        TT:SetUnit("target") assert(TT:IsShown())
        assert(TTTextLeft1:GetText() == "Timber Wolf", "the answer replaced UNKNOWNOBJECT")
        assert(TTTextLeft2:GetText() == "Alpha")
        assert(TTTextLeft3:GetText() == "[LEVEL_CLASS_TYPE 10 Beast [ELITE]]", "got " .. TTTextLeft3:GetText())
        assert(TTTextLeft4:GetText() == "[SKINNABLE_LEATHER]")
    "#,
    )
    .unwrap();

    // An empty or absent global falls to the binary's own literal.
    s.set_unit("target", Some(unqueried_wolf()));
    s.run(
        r#"
        UNKNOWNOBJECT = ""
        TT:SetUnit("target") assert(TT:IsShown())
        assert(TTTextLeft1:GetText() == "Unknown Being", "got " .. TTTextLeft1:GetText())
    "#,
    )
    .unwrap();

    // A player whose name has not arrived titles the placeholder; `UnitName("player")` pushes nil.
    s.set_unit(
        "player",
        Some(UnitState {
            exists: true,
            has_object: true,
            name: None,
            level: 12,
            is_player: true,
            player_controlled: true,
            guid: 0x0000_0000_0000_0007,
            ..Default::default()
        }),
    );
    s.run(
        r#"
        UNKNOWNOBJECT = "Unknown"
        assert(UnitName("player") == nil, "the binding's own fast path still pushes nil")
        TT:SetUnit("player") assert(TT:IsShown())
        assert(TTTextLeft1:GetText() == UNKNOWNOBJECT,
               "the builder has no player fast path, got " .. tostring(TTTextLeft1:GetText()))
    "#,
    )
    .unwrap();

    // A recognised token naming nothing resolves to no object, so no builder runs.
    s.run(r#"assert(TT:SetUnit("party4") == nil, "an absent unit draws no plate at all")"#)
        .unwrap();
    assert!(s.take_errors().is_empty());
}

/// The title line is the chosen-title read with titles on (`0x72a290`), the builder `UnitPVPName`
/// runs: a player's chosen title gendered by the unit's sex, a medal on a second line under it;
/// anyone else the plain name, and the rank byte decorates nothing.
#[test]
fn the_tooltip_title_is_the_chosen_title_name() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    let mut view = crate::script::live::TestView {
        char_titles: vec![TitleRow {
            mask_id: 46,
            name: "%s the Explorer".into(),
            name1: "%s the Exploress".into(),
        }],
        ..Default::default()
    };
    crate::script::live::lending(&mut view, || tooltip_titles(&mut s));
}

fn tooltip_titles(s: &mut UiScript) {
    let player = |sex: u8, chosen_title: i32| UnitState {
        exists: true,
        is_player: true,
        guid: 0x0000_0000_0000_002A,
        name: Some("Pfedh".into()),
        level: 1,
        race: Some("Human".into()),
        class: Some("Warrior".into()),
        sex,
        chosen_title,
        ..Default::default()
    };
    s.run(
        r#"
        PVP_MEDAL1 = "Guardian of Stormwind"
        local a = CreateFrame("Button", "UF1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
    "#,
    )
    .unwrap();
    let title = |s: &UiScript| -> String { s.eval("return TTTextLeft1:GetText()").unwrap() };

    s.set_unit("target", Some(player(2, 46)));
    s.run(r#"TT:SetUnit("target") assert(TT:IsShown())"#)
        .unwrap();
    assert_eq!(title(s), "Pfedh the Explorer");

    s.set_unit("target", Some(player(3, 46)));
    s.run(r#"TT:SetUnit("target") assert(TT:IsShown())"#)
        .unwrap();
    assert_eq!(
        title(s),
        "Pfedh the Exploress",
        "the unit's sex picks the form"
    );

    s.set_unit("target", Some(player(2, 0)));
    s.run(r#"TT:SetUnit("target") assert(TT:IsShown())"#)
        .unwrap();
    assert_eq!(
        title(s),
        "Pfedh",
        "no chosen title, and the rank byte decorates nothing"
    );

    let mut protector = player(2, 46);
    protector.pvp_medal = 1;
    s.set_unit("target", Some(protector));
    s.run(r#"TT:SetUnit("target") assert(TT:IsShown())"#)
        .unwrap();
    assert_eq!(
        title(s),
        "Pfedh the Explorer
Guardian of Stormwind",
        "the medal rides a second line"
    );

    // A player from another realm: the whole title, medal line and all, then " - realm"
    // (`0x6213b2`); untitled, the plain name.
    crate::script::live::lending(
        &mut crate::script::live::TestView {
            char_titles: vec![TitleRow {
                mask_id: 46,
                name: "%s the Explorer".into(),
                name1: "%s the Exploress".into(),
            }],
            player_realms: [(0x2A, "Icecrown".to_string())].into(),
            ..Default::default()
        },
        || {
            let mut protector = player(2, 46);
            protector.pvp_medal = 1;
            s.set_unit("target", Some(protector));
            s.run(r#"TT:SetUnit("target") assert(TT:IsShown())"#)
                .unwrap();
            assert_eq!(
                title(s),
                "Pfedh the Explorer
Guardian of Stormwind - Icecrown"
            );

            s.set_unit("target", Some(player(2, 0)));
            s.run(r#"TT:SetUnit("target") assert(TT:IsShown())"#)
                .unwrap();
            assert_eq!(title(s), "Pfedh - Icecrown");
        },
    );

    let mut beast = wolf();
    beast.chosen_title = 46;
    s.set_unit("target", Some(beast));
    s.run(r#"TT:SetUnit("target") assert(TT:IsShown())"#)
        .unwrap();
    assert_eq!(title(s), "Timber Wolf", "a creature takes no title");
    assert!(s.take_errors().is_empty());
}

/// The faction line sits between the level line and "PvP". Leader needs only the PvP bit and the
/// flag, and no unit reads "Civilian": `0x621070` builds no such line.
#[test]
fn faction_and_leader_lines() {
    let mut s = script();
    seed_level_strings(&mut s);
    s.set_screen_size(800.0, 600.0);
    s.set_player_req_state(PlayerReqState {
        level: 30,
        ..Default::default()
    });
    // A friendly civilian guard: faction line and PvP, no Civilian.
    s.set_unit(
        "target",
        Some(UnitState {
            exists: true,
            name: Some("Marshal McBride".into()),
            level: 20,
            reaction: 6, // friendly
            creature_type_name: Some("Humanoid".into()),
            faction_name: Some("Stormwind".into()),
            pvp: true,
            civilian: true,
            ..Default::default()
        }),
    );
    s.run(
        r#"
        local a = CreateFrame("Button", "UF9"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL 20]", "friendly creature: no type word; got " .. TTTextLeft2:GetText())
        assert(TTTextLeft3:GetText() == "Stormwind", "faction line before PvP; got " .. TTTextLeft3:GetText())
        assert(TTTextLeft4:GetText() == "PvP")
        assert(TTTextLeft5 == nil or TTTextLeft5:GetText() == nil, "no line after PvP")
    "#,
    )
    .unwrap();
    // Hostile, PvP-flagged, grey and marked civilian: PvP, then Leader.
    s.set_unit(
        "target",
        Some(UnitState {
            exists: true,
            name: Some("Defias Civilian".into()),
            level: 20,
            reaction: 2, // hostile
            creature_type_name: Some("Humanoid".into()),
            pvp: true,
            civilian: true,
            racial_leader: true,
            ..Default::default()
        }),
    );
    s.run(
        r#"
        TT:SetOwner(UF9, "ANCHOR_RIGHT")
        TT:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL_CLASS 20 Humanoid]", "got " .. TTTextLeft2:GetText())
        assert(TTTextLeft3:GetText() == "PvP")
        assert(TTTextLeft4:GetText() == "Leader", "got " .. TTTextLeft4:GetText())
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// Players read "Race Class (Player)"; the dead read "Corpse"; a world boss reads "??".
#[test]
fn level_line_variants() {
    let mut s = script();
    seed_level_strings(&mut s);
    s.set_screen_size(800.0, 600.0);
    s.set_player_req_state(PlayerReqState {
        level: 60,
        ..Default::default()
    });
    s.set_unit(
        "target",
        Some(UnitState {
            exists: true,
            name: Some("Bandit".into()),
            level: 32,
            is_player: true,
            race: Some("Human".into()),
            class: Some("Rogue".into()),
            pvp: true,
            ..Default::default()
        }),
    );
    s.run(
        r#"
        local a = CreateFrame("Button", "UF2"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL_RACE_CLASS_TYPE 32 Human Rogue [PLAYER]]", "got " .. TTTextLeft2:GetText())
        assert(TTTextLeft3:GetText() == "PvP")
    "#,
    )
    .unwrap();
    // Dead: the class slot becomes Corpse.
    s.set_unit(
        "target",
        Some(UnitState {
            exists: true,
            name: Some("Slain Wolf".into()),
            level: 3,
            dead: true,
            reaction: 2,
            creature_type_name: Some("Beast".into()),
            ..Default::default()
        }),
    );
    s.run(
        r#"
        TT:SetOwner(UF2, "ANCHOR_RIGHT")
        TT:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL_CLASS 3 [CORPSE]]", "got " .. TTTextLeft2:GetText())
    "#,
    )
    .unwrap();
    // A world boss (rank 3) reads "??" + (Boss).
    s.set_unit(
        "target",
        Some(UnitState {
            exists: true,
            name: Some("Kazzak".into()),
            level: 63,
            reaction: 2,
            creature_type_name: Some("Demon".into()),
            is_boss: true,
            ..Default::default()
        }),
    );
    s.run(
        r#"
        TT:SetOwner(UF2, "ANCHOR_RIGHT")
        TT:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL_CLASS_TYPE ?? Demon [BOSS]]", "got " .. TTTextLeft2:GetText())
    "#,
    )
    .unwrap();
    // Rank 3 without the boss type flag (`0x715d70`) shows its level and no BOSS word (`0xad2e6c`).
    s.set_unit(
        "target",
        Some(UnitState {
            exists: true,
            name: Some("RankThree".into()),
            level: 63,
            reaction: 4,
            creature_type_name: Some("Demon".into()),
            rank: 3,
            is_boss: false,
            ..Default::default()
        }),
    );
    s.run(
        r#"
        TT:SetOwner(UF2, "ANCHOR_RIGHT")
        TT:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL_CLASS 63 Demon]", "got " .. TTTextLeft2:GetText())
    "#,
    )
    .unwrap();
    // A hostile unit (reaction 2 or less) 10 levels up reads "??".
    let ten_up = |reaction: u8, is_player: bool| UnitState {
        exists: true,
        name: Some("Elder".into()),
        level: 70,
        reaction,
        is_player,
        creature_type_name: (!is_player).then(|| "Beast".into()),
        race: is_player.then(|| "Orc".into()),
        class: is_player.then(|| "Shaman".into()),
        ..Default::default()
    };
    s.set_unit("target", Some(ten_up(2, false)));
    s.run(
        r#"
        TT:SetOwner(UF2, "ANCHOR_RIGHT"); TT:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL_CLASS ?? Beast]", "hostile 10-up, got " .. TTTextLeft2:GetText())
    "#,
    )
    .unwrap();
    // An unfriendly one (reaction 3) does not.
    s.set_unit("target", Some(ten_up(3, false)));
    s.run(
        r#"
        TT:SetOwner(UF2, "ANCHOR_RIGHT"); TT:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL_CLASS 70 Beast]", "unfriendly 10-up, got " .. TTTextLeft2:GetText())
    "#,
    )
    .unwrap();
    // A hostile player 10+ levels above also reads "??" (`0x62173a`-`0x621766`, no player skip).
    s.set_unit("target", Some(ten_up(2, true)));
    s.run(
        r#"
        TT:SetOwner(UF2, "ANCHOR_RIGHT"); TT:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL_RACE_CLASS_TYPE ?? Orc Shaman [PLAYER]]", "hostile player, got " .. TTTextLeft2:GetText())
    "#,
    )
    .unwrap();
    // A friendly player 10+ levels above keeps their level.
    s.set_unit("target", Some(ten_up(5, true)));
    s.run(
        r#"
        TT:SetOwner(UF2, "ANCHOR_RIGHT"); TT:SetUnit("target")
        assert(TTTextLeft2:GetText() == "[LEVEL_RACE_CLASS_TYPE 70 Orc Shaman [PLAYER]]", "friendly player, got " .. TTTextLeft2:GetText())
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// A player's level line reads "Race Class (Player)" whatever creature type the snapshot carries:
/// the builder tests the player type bit and takes the race and class names for a player, the type
/// row only otherwise, so a shapeshifted player's Beast never reaches the line.
#[test]
fn a_players_level_line_ignores_the_snapshots_creature_type() {
    let mut s = script();
    seed_level_strings(&mut s);
    s.set_screen_size(800.0, 600.0);
    s.set_player_req_state(PlayerReqState {
        level: 60,
        ..Default::default()
    });
    s.run(
        r#"
        local a = CreateFrame("Button", "UF3"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
    "#,
    )
    .unwrap();
    let druid = |reaction: u8, creature_type: Option<&str>| UnitState {
        exists: true,
        name: Some("Fenwick".into()),
        level: 40,
        reaction,
        is_player: true,
        race: Some("Night Elf".into()),
        class: Some("Druid".into()),
        creature_type_name: creature_type.map(str::to_string),
        ..Default::default()
    };
    // Hostile, neutral and friendly: the three sides of the reaction gate the creature arm reads.
    for reaction in [2, 4, 6] {
        for creature_type in [None, Some("Humanoid"), Some("Beast")] {
            s.set_unit("target", Some(druid(reaction, creature_type)));
            s.run(
                r#"
                TT:SetOwner(UF3, "ANCHOR_RIGHT"); TT:SetUnit("target")
                assert(TTTextLeft2:GetText() == "[LEVEL_RACE_CLASS_TYPE 40 Night Elf Druid [PLAYER]]",
                    "got " .. TTTextLeft2:GetText())
            "#,
            )
            .unwrap_or_else(|e| panic!("reaction {reaction}, type {creature_type:?}: {e}"));
        }
    }
    assert!(s.take_errors().is_empty());
}

/// The track's unit pick fires `UPDATE_MOUSEOVER_UNIT` whether the plate built or not
/// (`0x51f8c0`-`0x51f8c6`): a pick the builder cannot render still signals the event.
#[test]
fn the_mouseover_event_does_not_wait_on_the_plate() {
    let mut s = script();
    s.run(
        r#"
        seen = 0
        local tt = CreateFrame("GameTooltip", "GameTooltip")
        tt:Hide()
        tt:RegisterEvent("UPDATE_MOUSEOVER_UNIT")
        tt:SetScript("OnEvent", function() seen = seen + 1 end)
    "#,
    )
    .unwrap();
    assert!(!s.world_tooltip_unit("mouseover"), "no plate");
    assert_eq!(s.eval::<i64>("return seen").unwrap(), 1);
}

/// `world_tooltip_unit` fires the default anchor, renders, then fires `UPDATE_MOUSEOVER_UNIT`.
#[test]
fn world_hover_drive_and_health_watcher() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_unit("mouseover", Some(wolf()));
    s.run(
        r#"
        anchored, recolored = 0, 0
        -- A real full-screen UIParent, like the shipped UIParent.xml provides: the default-anchor
        -- handler must do the REAL seating (a counter-only stub is exactly the hole that let the
        -- unwired live handler park the plate at screen center).
        UIParent = CreateFrame("Frame", "UIParent"); UIParent:SetAllPoints()
        local tt = CreateFrame("GameTooltip", "GameTooltip")
        tt:Hide()
        -- The XML wiring, test-side: default anchor + the reaction recolor + a status bar child.
        tt:SetScript("OnTooltipSetDefaultAnchor", function()
            anchored = anchored + 1
            GameTooltip:SetOwner(UIParent, "ANCHOR_NONE")
            GameTooltip:SetPoint("BOTTOMRIGHT", "UIParent", "BOTTOMRIGHT", -13, 70)
        end)
        tt:RegisterEvent("UPDATE_MOUSEOVER_UNIT")
        tt:SetScript("OnEvent", function()
            recolored = recolored + 1
            getglobal("GameTooltipTextLeft1"):SetTextColor(1, 0, 0)
        end)
        local bar = CreateFrame("StatusBar", "GameTooltipStatusBar", tt)
        bar:SetPoint("TOPLEFT", tt, "BOTTOMLEFT", 2, -1); bar:SetWidth(100); bar:SetHeight(8)
    "#,
    )
    .unwrap();
    assert!(s.world_tooltip_unit("mouseover"), "the hover shows");
    s.run(
        r#"
        assert(anchored == 1, "default anchor fired")
        assert(recolored == 1, "UPDATE_MOUSEOVER_UNIT fired")
        assert(GameTooltip:IsShown())
        assert(GameTooltipTextLeft1:GetText() == "Timber Wolf")
        local _, mx = GameTooltipStatusBar:GetMinMaxValues()
        assert(mx == 50 and GameTooltipStatusBar:GetValue() == 30, "bar seeded from the snapshot")
    "#,
    )
    .unwrap();
    // The auto-size needs the line measures before the plate has a rect.
    let answers: Vec<(u32, f32, f32, u64)> = s
        .fontstrings_needing_measure()
        .iter()
        .map(|r| (r.id, 80.0, 10.0, r.key))
        .collect();
    s.set_measured_text_unwrapped(&answers);
    s.resolve();
    s.run(
        r#"assert(GameTooltip:GetRight() == 787 and GameTooltip:GetBottom() == 70,
                  "plate at the default corner, got " .. tostring(GameTooltip:GetRight()) .. "," .. tostring(GameTooltip:GetBottom()))"#,
    )
    .unwrap();
    // The unit's HEALTH watcher re-drives the bar without a rebuild (`0x61bf10`).
    let guid = wolf().guid;
    s.unit_health(guid, 12, 50);
    s.run(
        r#"assert(GameTooltipStatusBar:GetValue() == 12, "the health watcher tracked the field")"#,
    )
    .unwrap();
    // A token push is no watcher: the bar keeps the field's value.
    let mut pushed = wolf();
    pushed.health = 20;
    s.set_unit("mouseover", Some(pushed));
    s.run(r#"assert(GameTooltipStatusBar:GetValue() == 12, "a push drives no bar")"#)
        .unwrap();
    // Hover lost: the fade arms and `"mouseover"` names nobody, yet the fading plate keeps its bar,
    // whose watcher follows the unit's guid, not the token.
    s.world_tooltip_fade();
    s.set_unit("mouseover", None);
    s.tick(0.1);
    s.run(
        r#"
        assert(UnitExists("mouseover") == nil, "the token is cleared")
        assert(GameTooltip:IsShown(), "still fading")
        assert(GameTooltipStatusBar:IsShown(), "the fading plate keeps its bar")
        assert(GameTooltipStatusBar:GetValue() == 12, "and its value")
        assert(recolored == 1, "the clear fires no UPDATE_MOUSEOVER_UNIT")
    "#,
    )
    .unwrap();
    // The watcher is keyed on the guid, so the fading plate's bar still follows the field; another
    // unit's moves nothing.
    s.unit_health(guid, 8, 50);
    s.unit_health(guid + 1, 3, 50);
    s.run(r#"assert(GameTooltipStatusBar:GetValue() == 8, "the watcher follows the guid")"#)
        .unwrap();
    s.tick(2.0);
    s.run(r#"assert(not GameTooltip:IsShown(), "faded out after the 2 s countdown")"#)
        .unwrap();
    assert!(s.take_errors().is_empty());
}

/// The values handler moves a hovered unit's HEALTH: the bar takes the value and its
/// `OnValueChanged` runs inside the set, before the handler goes on (`0x961890`).
#[test]
fn a_health_watch_fires_the_bars_handler_inside_the_set() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_unit("mouseover", Some(wolf()));
    s.run(
        r#"
        changed = {}
        UIParent = CreateFrame("Frame", "UIParent"); UIParent:SetAllPoints()
        local tt = CreateFrame("GameTooltip", "GameTooltip"); tt:Hide()
        tt:SetScript("OnTooltipSetDefaultAnchor", function()
            GameTooltip:SetOwner(UIParent, "ANCHOR_NONE")
            GameTooltip:SetPoint("BOTTOMRIGHT", "UIParent", "BOTTOMRIGHT", -13, 70)
        end)
        local bar = CreateFrame("StatusBar", "GameTooltipStatusBar", tt)
        bar:SetScript("OnValueChanged", function(self, v) changed[#changed + 1] = v end)
    "#,
    )
    .unwrap();
    assert!(s.world_tooltip_unit("mouseover"), "the hover shows");
    s.run("changed = {}").unwrap();
    s.unit_health(wolf().guid, 12, 50);
    s.run(
        r#"assert(#changed == 1 and changed[1] == 12 and GameTooltipStatusBar:GetValue() == 12,
                  "the value lands and the handler ran inside the set")"#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// The minimap blip tooltip (`minimap_tooltip`): refused without `UIParent`, otherwise one line
/// in `ANCHOR_CURSOR` (`0x57d181`) that follows the pointer, hidden at once on hover loss.
#[test]
fn minimap_blip_tooltip_follows_the_cursor_and_hides_on_loss() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(r#"CreateFrame("GameTooltip", "GameTooltip")"#)
        .unwrap();
    assert!(
        !s.minimap_tooltip("Stormwind"),
        "no UIParent yet: the show refuses"
    );
    s.run(
        r#"
        local up = CreateFrame("Frame", "UIParent")
        up:SetPoint("BOTTOMLEFT", 0, 0); up:SetWidth(800); up:SetHeight(600)
    "#,
    )
    .unwrap();
    s.mouse_move(795.0, 500.0);
    assert!(s.minimap_tooltip("Stormwind"));
    s.run(
        r#"
        assert(GameTooltipTextLeft1:GetText() == "Stormwind")
        assert(GameTooltip:IsShown(), "the blip tooltip shows")
        assert(GameTooltip:GetAnchorType() == "ANCHOR_CURSOR", "cursor mode")
    "#,
    )
    .unwrap();
    // Seated 5 px from the right edge, the clamp (the client's G bit4) slides the plate inside.
    let answers: Vec<(u32, f32, f32, u64)> = s
        .fontstrings_needing_measure()
        .iter()
        .map(|r| (r.id, 80.0, 10.0, r.key))
        .collect();
    s.set_measured_text_unwrapped(&answers);
    s.resolve();
    s.run(
        r#"assert(GameTooltip:GetRight() <= 800, "clamped inside the screen, got " .. tostring(GameTooltip:GetRight()))"#,
    )
    .unwrap();
    s.mouse_move(400.0, 300.0);
    s.resolve();
    s.run(
        r#"assert(GameTooltip:GetBottom() == 300, "the plate follows the pointer")
           assert(GameTooltipTextLeft1:GetText() == "Stormwind", "content survives a move")"#,
    )
    .unwrap();
    // Hover loss is a plain Hide, not a fade.
    s.minimap_tooltip_hide();
    s.run(r#"assert(not GameTooltip:IsShown(), "hidden at once")"#)
        .unwrap();
    assert!(s.take_errors().is_empty());
}

/// `OnTooltipSetUnit` runs once the unit's lines are built, before the show (`0x621b85`), so the
/// stock handler can re-tint the name line; `IsUnit` answers 1 for a token naming the shown unit
/// by guid and nil otherwise (`0x61da20`), and raises on a non-string token.
#[test]
fn set_unit_fires_on_tooltip_set_unit_and_is_unit_matches_by_guid() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_unit("target", Some(wolf()));
    let mut other = wolf();
    other.guid = 0xF130_0000_4500_0002;
    s.set_unit("focus", Some(other));
    s.run(
        r#"
        local a = CreateFrame("Button", "UFSet"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TTSet")
        tt:Hide()
        seen = nil
        tt:SetScript("OnTooltipSetUnit", function(self)
            seen = { lines = self:NumLines(), shown = self:IsShown() and 1 or 0,
                     target = self:IsUnit("target"), focus = self:IsUnit("focus"),
                     nobody = self:IsUnit("party4") }
            TTSetTextLeft1:SetTextColor(0, 1, 0)
        end)
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetUnit("target")
    "#,
    )
    .unwrap();
    assert!(s.eval::<bool>("return seen ~= nil").unwrap(), "it fired");
    assert!(
        s.eval::<bool>("return seen.lines >= 1").unwrap(),
        "after the lines"
    );
    assert!(
        s.eval::<bool>("return seen.shown == 0").unwrap(),
        "before the show"
    );
    assert!(s.eval::<bool>("return seen.target == 1").unwrap());
    assert!(s.eval::<bool>("return seen.focus == nil").unwrap());
    assert!(s.eval::<bool>("return seen.nobody == nil").unwrap());
    assert!(s.eval::<bool>("return TTSet:IsShown()").unwrap());
    let (_, g, _): (f32, f32, f32) = s.eval("return TTSetTextLeft1:GetTextColor()").unwrap();
    assert_eq!(g, 1.0, "the handler's tint stands");
    let e = s.run("TTSet:IsUnit({})").unwrap_err().to_string();
    assert!(e.contains("Usage: TTSet:IsUnit(\"unit\")"), "{e}");
}

/// A destructible building's plate carries its health on the bar (`0x626720`), on `0..1`, and the
/// field watcher (`0x61bf80`) keeps it live; other content hides it, and a plate for any other
/// object has none.
#[test]
fn a_building_plate_shows_its_health_and_follows_it() {
    let mut s = script();
    s.run(
        r#"
        UIParent = CreateFrame("Frame", "UIParent"); UIParent:SetAllPoints()
        local tt = CreateFrame("GameTooltip", "GameTooltip"); tt:Hide()
        tt:SetScript("OnTooltipSetDefaultAnchor", function()
            GameTooltip:SetOwner(UIParent, "ANCHOR_NONE")
        end)
        local bar = CreateFrame("StatusBar", "GameTooltipStatusBar", tt)
        bar:SetPoint("TOPLEFT", tt, "BOTTOMLEFT", 2, -1); bar:SetWidth(100); bar:SetHeight(8)
        changed = 0
        bar:SetScript("OnValueChanged", function() changed = changed + 1 end)
    "#,
    )
    .unwrap();
    let wall = 0xF110_0000_0002_E72B;
    assert!(s.world_tooltip_gameobject("Wintergrasp Fortress Wall", &[], false));
    assert!(s.world_tooltip_object_health(wall, 0.5));
    s.run(
        r#"
        assert(GameTooltipStatusBar:IsShown(), "the building's plate shows the bar")
        local lo, hi = GameTooltipStatusBar:GetMinMaxValues()
        assert(lo == 0 and hi == 1, "on 0..1")
        assert(GameTooltipStatusBar:GetValue() == 0.5, "at its health")
        assert(changed == 1, "OnValueChanged colours the fill")
    "#,
    )
    .unwrap();
    // The watcher follows the building, not the hover; another object's push changes nothing.
    s.object_health(wall, 0.25);
    s.object_health(wall + 1, 0.0);
    s.run(r#"assert(GameTooltipStatusBar:GetValue() == 0.25, "the bar follows the building")"#)
        .unwrap();
    // A plain object's plate clears the subject and hides the bar.
    assert!(s.world_tooltip_gameobject("Bench", &[], false));
    s.object_health(wall, 0.75);
    s.run(
        r#"
        assert(not GameTooltipStatusBar:IsShown(), "no bar on a plain object")
        assert(GameTooltipStatusBar:GetValue() == 0.25, "the old subject no longer drives it")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// Stand-ins for the strings of `0x620950`'s lines, marked so each key shows.
const LORE_STRINGS: &str = r#"
    SINGLE_DAMAGE_TEMPLATE = "[ONE %d]"
    DAMAGE_TEMPLATE        = "[DMG %d %d]"
    ARMOR_TEMPLATE         = "[ARMOR %d]"
    HP_TEMPLATE            = "[HP %d]"
    RESISTANCE_TEMPLATE    = "[RES %d %s]"
    RESISTANCE2_NAME       = "[FIRE]"
    RESISTANCE6_NAME       = "[ARCANE]"
    PET_DIET_TEMPLATE      = "[DIET %s]"
    TAMEABLE               = "[TAMEABLE]"
    TAMEABLE_EXOTIC        = "[EXOTIC]"
    NOT_TAMEABLE           = "[NOT]"
    PET_SPELLS_TEMPLATE    = "[SPELLS %s]"
"#;

/// The tooltip's white and red lines under the level line for a wolf with `flags`, over `lore`.
fn lore_lines(flags: u32, lore: BeastLore) -> Vec<String> {
    let mut s = script();
    seed_level_strings(&mut s);
    s.run(LORE_STRINGS).unwrap();
    s.set_screen_size(800.0, 600.0);
    let u = UnitState {
        dynamic_flags: flags,
        pvp: true,
        ..wolf()
    };
    let mut view = crate::script::live::TestView::default();
    view.beast_lore.insert(u.guid, lore);
    s.set_unit("target", Some(u));
    s.with_live(&mut view, |s| {
        s.run(
            r#"
            local a = CreateFrame("Button", "UF1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
            TT = CreateFrame("GameTooltip", "TT")
            TT:SetOwner(a, "ANCHOR_RIGHT")
            TT:SetUnit("target") assert(TT:IsShown())
            LINES = {}
            for i = 2, TT:NumLines() do
                local line = _G["TTTextLeft" .. i]
                local r, g, b = line:GetTextColor()
                local colour = g > 0.9 and b > 0.9 and "" or "red:"
                LINES[#LINES + 1] = colour .. line:GetText()
            end
            JOINED = table.concat(LINES, "\n")
        "#,
        )
        .unwrap();
    });
    assert!(s.take_errors().is_empty());
    let joined: String = s.lua().globals().get("JOINED").unwrap();
    joined.lines().map(str::to_string).collect()
}

fn lore() -> BeastLore {
    BeastLore {
        min_damage: 11.9,
        max_damage: 15.2,
        armor: 20,
        health: 30,
        resistances: [0, 5, 0, 0, -3, 7],
        diet: vec!["Meat".into(), "Fish".into()],
        tameable: Some(false),
        abilities: vec!["Bite".into(), "Growl".into()],
    }
}

/// The seven parts, white, after "PvP" and before the skinnable line, only while the bit `0x10` is
/// set (`0x621d84`): the minimum truncated, the maximum rounded up, a resistance only above 0.
#[test]
fn beast_lore_lines_in_order_while_the_bit_is_set() {
    assert_eq!(
        lore_lines(0x10, lore())[1..],
        [
            "PvP",
            "[DMG 11 16]",
            "[ARMOR 20]",
            "[HP 30]",
            "[RES 5 [FIRE]]",
            "[RES 7 [ARCANE]]",
            "[DIET Meat, Fish]",
            "[TAMEABLE]",
            "[SPELLS Bite, Growl]",
            "red:[SKINNABLE_LEATHER]",
        ]
    );
    assert_eq!(
        lore_lines(0, lore())[1..],
        ["PvP", "red:[SKINNABLE_LEATHER]"]
    );
}

/// Equal figures take the single template, a negative armor reads 0, and an unsent field prints as 0.
#[test]
fn beast_lore_prints_one_damage_figure_when_the_two_round_alike() {
    let lines = lore_lines(
        0x10,
        BeastLore {
            min_damage: 7.0,
            max_damage: 6.5,
            armor: -4,
            ..Default::default()
        },
    );
    assert_eq!(
        lines[1..],
        [
            "PvP",
            "[ONE 7]",
            "[ARMOR 0]",
            "[HP 0]",
            "[NOT]",
            "red:[SKINNABLE_LEATHER]"
        ]
    );
}

/// An exotic creature's line, a tameable one with no ability left, and a not tameable one, which
/// nothing follows (`0x620ea1`).
#[test]
fn beast_lore_tameable_line_by_kind() {
    let tail = |tameable, abilities: &[&str]| {
        let lines = lore_lines(
            0x10,
            BeastLore {
                tameable,
                abilities: abilities.iter().map(|a| a.to_string()).collect(),
                ..Default::default()
            },
        );
        lines[5..lines.len() - 1].to_vec()
    };
    assert_eq!(tail(Some(true), &["Bite"]), ["[EXOTIC]", "[SPELLS Bite]"]);
    assert_eq!(tail(Some(false), &[]), ["[TAMEABLE]"]);
    assert_eq!(tail(None, &["Bite"]), ["[NOT]"]);
}

/// A level 41 party or raid member off their group record, online or not, in `zone`.
fn unheld_member(online: bool, zone: Option<&str>) -> UnitState {
    UnitState {
        exists: true,
        guid: 7,
        name: Some("Brisca".into()),
        level: 41,
        is_player: true,
        is_connected: online,
        unheld_member: Some(UnheldMember {
            name_record: true,
            zone: zone.map(str::to_string),
        }),
        ..Default::default()
    }
}

/// The lines `SetUnit` builds for `unit`, joined by `|`, and what `OnTooltipSetUnit` saw.
fn unit_lines(s: &mut UiScript, unit: UnitState, args: &str) -> String {
    s.set_unit("target", Some(unit));
    s.run(&format!(
        r#"
        if not TT then
            local a = CreateFrame("Button", "Own"); a:SetPoint("CENTER", 0, 0)
            a:SetWidth(10); a:SetHeight(10)
            CreateFrame("GameTooltip", "TT")
            TT:SetScript("OnTooltipSetUnit", function(self) Seen = self:NumLines() end)
        end
        Seen = nil
        TT:SetOwner(Own, "ANCHOR_RIGHT")
        TT:SetUnit("target"{args})
        assert(Seen == TT:NumLines(), "OnTooltipSetUnit ran on the built lines")
        assert(TT:IsShown())
    "#
    ))
    .unwrap();
    assert!(s.take_errors().is_empty());
    s.eval(
        r#"local t = {}
        for i = 1, TT:NumLines() do t[i] = _G["TTTextLeft" .. i]:GetText() end
        return table.concat(t, "|")"#,
    )
    .unwrap()
}

fn member_strings() -> UiScript {
    let mut s = script();
    seed_level_strings(&mut s);
    s.set_screen_size(800.0, 600.0);
    s.run(r#"PLAYER_OFFLINE = "[OFFLINE]"; RESURRECTABLE = "[RESURRECTABLE]""#)
        .unwrap();
    s
}

/// An unheld member ends with their zone (`0x621ddd`), or with "Offline" right under the level
/// line (`0x621b4b`) unless `SetUnit`'s `hideStatus` is set; no "PvP" either way (`0x621bbb`).
#[test]
fn an_unheld_member_reads_their_zone_or_offline() {
    let mut s = member_strings();
    let level = "Brisca|[LEVEL_TYPE 41 [PLAYER]]";
    let flagged = |online, zone| UnitState {
        pvp: true,
        ..unheld_member(online, zone)
    };
    assert_eq!(
        unit_lines(&mut s, flagged(true, Some("Darnassus")), ""),
        format!("{level}|Darnassus")
    );
    assert_eq!(unit_lines(&mut s, unheld_member(true, None), ""), level);
    // Nothing the later lines would print follows "Offline".
    let offline = flagged(false, Some("Darnassus"));
    assert_eq!(
        unit_lines(&mut s, offline.clone(), ""),
        format!("{level}|[OFFLINE]")
    );
    assert_eq!(
        unit_lines(&mut s, offline, ", true"),
        format!("{level}|Darnassus")
    );
    // A held unit reads no record: no zone, and a held "not connected" no "Offline".
    let held = UnitState {
        has_object: true,
        unheld_member: None,
        health: 10,
        ..unheld_member(false, None)
    };
    assert_eq!(unit_lines(&mut s, held, ""), level);
}

/// A held player at 0 health whom we may assist reads "Resurrectable" under "PvP"
/// (`0x621d30`-`0x621d7f`).
#[test]
fn a_dead_friendly_player_is_resurrectable() {
    let mut s = member_strings();
    let dead = UnitState {
        exists: true,
        has_object: true,
        guid: 7,
        name: Some("Brisca".into()),
        level: 41,
        is_player: true,
        can_assist: true,
        dead: true,
        pvp: true,
        racial_leader: true,
        field_health: Some(0),
        ..Default::default()
    };
    let lines = |s: &mut UiScript, u| unit_lines(s, u, "");
    let top = "Brisca|[LEVEL_CLASS_TYPE 41 [CORPSE] [PLAYER]]|PvP";
    assert_eq!(
        lines(&mut s, dead.clone()),
        format!("{top}|[RESURRECTABLE]|Leader")
    );
    let (r, g, b): (f32, f32, f32) = s.eval("return TTTextLeft4:GetTextColor()").unwrap();
    assert_eq!((r, g, b), (0.0, 1.0, 0.0));
    let hostile = UnitState {
        can_assist: false,
        ..dead.clone()
    };
    assert_eq!(lines(&mut s, hostile), format!("{top}|Leader"));
    let creature = UnitState {
        is_player: false,
        ..dead.clone()
    };
    assert!(!lines(&mut s, creature).contains("[RESURRECTABLE]"));
    // Alive, and a ghost, whose health is 1.
    let living = UnitState {
        dead: false,
        field_health: Some(1),
        ..dead
    };
    assert!(!lines(&mut s, living).contains("[RESURRECTABLE]"));
}

/// An unheld member's level line takes race and class off the name record (`0x6218d4`), both or
/// neither (`0x6218ed`); with no record it has no "Player" either (`0x621959`).
#[test]
fn an_unheld_members_level_line_reads_the_name_record() {
    let mut s = member_strings();
    let mut member = UnitState {
        race: Some("Human".into()),
        class: Some("Paladin".into()),
        ..unheld_member(true, None)
    };
    assert_eq!(
        unit_lines(&mut s, member.clone(), ""),
        "Brisca|[LEVEL_RACE_CLASS_TYPE 41 Human Paladin [PLAYER]]"
    );
    member.level = 0;
    assert_eq!(
        unit_lines(&mut s, member.clone(), ""),
        "Brisca|[LEVEL_RACE_CLASS_TYPE ?? Human Paladin [PLAYER]]"
    );
    member.level = 41;
    member.class = None;
    assert_eq!(
        unit_lines(&mut s, member, ""),
        "Brisca|[LEVEL_TYPE 41 [PLAYER]]"
    );
    let mut unnamed = unheld_member(true, None);
    unnamed.unheld_member = Some(UnheldMember::default());
    assert_eq!(unit_lines(&mut s, unnamed, ""), "Brisca|[LEVEL 41]");
}

/// `SetUnit` answers 1 only once the builder added the threat line (`0x6223da`, `0x625eca`).
#[test]
fn set_unit_answers_only_with_the_threat_line() {
    const ME: u64 = 0x10;
    let mut s = member_strings();
    s.run(r#"THREAT_TOOLTIP = "[THREAT %d]""#).unwrap();
    s.set_unit_guids(&crate::script::UnitGuids {
        player: ME,
        ..Default::default()
    });
    s.set_unit("target", Some(wolf()));
    s.run(
        r#"local a = CreateFrame("Button", "UF1"); a:SetPoint("CENTER", 0, 0)
        a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "TT"); TT:SetOwner(a, "ANCHOR_RIGHT")"#,
    )
    .unwrap();
    let ask = r#"local answer = TT:SetUnit("target") assert(TT:IsShown()) return answer"#;
    let mut view = crate::script::live::TestView::default();
    s.with_live(&mut view, |s| {
        assert_eq!(s.eval::<Option<i64>>(ask).unwrap(), None, "no threat");
    });
    view.threat.lists.insert(
        wolf().guid,
        ThreatList {
            highest: ME,
            entries: vec![ThreatEntry {
                guid: ME,
                status: 3,
                percent: 255,
                threat: 100,
                in_melee: true,
            }],
        },
    );
    s.with_live(&mut view, |s| {
        assert_eq!(s.eval::<Option<i64>>(ask).unwrap(), Some(1));
        s.set_unit("target", Some(unheld_member(false, None)));
        assert_eq!(s.eval::<Option<i64>>(ask).unwrap(), None, "offline");
    });
    assert!(s.take_errors().is_empty());
}
