//! The `Set*` entry points: the vendor compare, `SetInventoryItem` outside it, `SetHyperlink`'s
//! item filter, and the tradeskill and merchant-compare row indexing.

use std::collections::HashMap;

use super::{lines_of, script};
use crate::script::*;

/// The compare as 1.12.1 drives it, from the vendor row's `SetMerchantCompareItem`
/// (`MerchantFrame.xml:63-80`): the worn item's ordinary tooltip under a gray `CURRENTLY_EQUIPPED`
/// header (p5). Both callers pass p4 zero, so the name keeps its quality colour and nothing is cut.
/// A bag hover seats no plate, shift or not: `SHOW_COMPARE_TOOLTIP` has no fire site in the
/// reference.
#[test]
fn merchant_compare_renders_the_compare_shape_and_no_hover_seats_a_plate() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    let mut inv: InventorySlots = Default::default();
    inv[11] = Some(InvSlotView {
        durability: None,
        item_id: 7000,
        name: Some("Old Loop".into()),
        // Epic: at quality 1 a white name and a quality name are the same pixel.
        quality: 4,
        ..Default::default()
    });
    inv[12] = Some(InvSlotView {
        durability: None,
        item_id: 7001,
        name: Some("Older Loop".into()),
        quality: 1,
        ..Default::default()
    });
    s.set_inventory_slots(inv);
    s.set_item_template(
        7000,
        ItemTemplateView {
            name: "Old Loop".into(),
            quality: 4,
            inventory_type: 11,
            description: "Round.".into(),
            ..Default::default()
        },
    );
    s.set_item_template(
        7001,
        ItemTemplateView {
            name: "Older Loop".into(),
            quality: 1,
            inventory_type: 11,
            ..Default::default()
        },
    );
    s.set_item_template(
        7002,
        ItemTemplateView {
            name: "New Loop".into(),
            quality: 2,
            inventory_type: 11,
            ..Default::default()
        },
    );
    let mut slots = HashMap::new();
    slots.insert(
        1,
        ContainerSlot {
            guid: 0,
            gems: [0; 3],
            quest_item: false,
            start_quest: 0,
            used_charges: false,
            duration_ms: None,
            petition: None,
            already_bound: false,
            bar_placeable: true,
            durability: None,
            texture: None,
            count: 1,
            quality: Some(2),
            item_id: 7002,
            link: Some("|cff1eff00|Hitem:7002:0:0:0|h[New Loop]|h|r".into()),
            locked: false,
            equip: crate::script::EquipFacts::inventory(11),
            cooldown: None,
            readable: false,
            creator: None,
            flags: 0,
            enchants: Vec::new(),
        },
    );
    s.set_container(
        0,
        Some(ContainerState {
            bag_family: 0,
            name: Some("Backpack".into()),
            num_slots: 4,
            slots,
        }),
    );
    // The plates are ordinary GameTooltips the FrameXML owns; the reference never names them.
    s.run(
        r#"
        local a = CreateFrame("Button", "Slot"); a:SetPoint("LEFT", 0, 0); a:SetWidth(10); a:SetHeight(10)
        -- CreateFrame'd frames start SHOWN; the shipped XML instances are hidden="true".
        CreateFrame("GameTooltip", "GameTooltip"):Hide()
        CreateFrame("GameTooltip", "ShoppingTooltip1"):Hide()
        CreateFrame("GameTooltip", "ShoppingTooltip2"):Hide()
        -- A ref-shaped SHOW_COMPARE_TOOLTIP listener, kept as the NEGATIVE control: 5875 never
        -- signals event 377 (zero fire sites in the whole image), so nothing
        -- benilla does may reach this handler.
        compare_calls = {}
        local watcher = CreateFrame("Frame", "CompareWatcher")
        watcher:RegisterEvent("SHOW_COMPARE_TOOLTIP")
        watcher:SetScript("OnEvent", function(self, event, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9)
            table.insert(compare_calls, arg1 .. ":" .. arg2)
        end)
    "#,
    )
    .unwrap();

    // ── A hover is not a compare, with shift or without ────────────────────────────────────
    s.run(
        r#"
        GameTooltip:SetOwner(Slot, "ANCHOR_RIGHT")
        GameTooltip:SetBagItem(0, 1)
        assert(not ShoppingTooltip1:IsShown(), "a bag hover seats no plate")
    "#,
    )
    .unwrap();
    s.set_modifiers(true, false, false);
    s.run(
        r#"
        assert(table.getn(compare_calls) == 0, "the dead event never fires")
        assert(not ShoppingTooltip1:IsShown() and not ShoppingTooltip2:IsShown(),
               "shift over a hover seats no plate either — 1.12 has no hover compare")
        assert(GameTooltip:IsShown(), "and the hover itself is untouched")
    "#,
    )
    .unwrap();
    s.set_modifiers(false, false, false);

    // ── The vendor row, which is where the compare actually lives ──────────────────────────
    s.set_merchant(Some(MerchantState {
        items: vec![MerchantItem {
            name: Some("New Loop".into()),
            item_id: 7002,
            ..Default::default()
        }],
        ..Default::default()
    }));
    s.run(
        r#"
        -- MerchantFrame.xml:67-78, in miniature: fill as the predicate, seat, fill again, show.
        assert(ShoppingTooltip1:SetMerchantCompareItem(1, 1), "the worn ring is a candidate")
        ShoppingTooltip1:SetOwner(GameTooltip, "ANCHOR_NONE")
        ShoppingTooltip1:ClearAllPoints()
        ShoppingTooltip1:SetPoint("TOPLEFT", "GameTooltip", "TOPRIGHT", 0, -10)
        ShoppingTooltip1:SetMerchantCompareItem(1, 1)
        ShoppingTooltip1:Show()
        assert(ShoppingTooltip1:IsShown())
        assert(ShoppingTooltip1TextLeft1:GetText() == "[CURRENTLY_EQUIPPED]")
        assert(ShoppingTooltip1TextLeft2:GetText() == "Old Loop")
        -- p4 = 0: there is NO compact cut here. The description prints, exactly as it does on a
        -- plain SetInventoryItem of the same ring.
        local described = nil
        for i = 1, ShoppingTooltip1:NumLines() do
            if getglobal("ShoppingTooltip1TextLeft" .. i):GetText() == "\"Round.\"" then
                described = i
            end
        end
        assert(described, "the compare tooltip is the FULL tooltip — the description prints")
        assert(table.getn(compare_calls) == 0, "and still no dead event")
    "#,
    )
    .unwrap();
    s.resolve();
    let quads = s.extract();
    let color_of = |txt: &str| {
        quads
            .iter()
            .find_map(|q| match &q.content {
                QuadContent::Text {
                    text: Some(t),
                    color,
                    ..
                } if t == txt => *color,
                _ => None,
            })
            .unwrap_or([0.0; 4])
    };
    let gray = color_of("[CURRENTLY_EQUIPPED]");
    assert!(
        (gray[0] - 128.0 / 255.0).abs() < 0.01 && (gray[1] - 128.0 / 255.0).abs() < 0.01,
        "CURRENTLY_EQUIPPED is gray, got {gray:?}"
    );
    let name = color_of("Old Loop");
    assert!(
        (name[0] - 0.639).abs() < 0.01
            && (name[1] - 0.208).abs() < 0.01
            && (name[2] - 0.933).abs() < 0.01,
        "the compare name wears the item's own quality color (epic purple), got {name:?}"
    );
    assert!(s.take_errors().is_empty());
}

/// `SetInventoryItem`'s third argument, `nameOnly`, is the builder's p4 and the one way to the
/// compact render: of the builder's 31 call sites, 27 pass zero, one forwards and three are this
/// binding's, and no stock caller passes it. The render is trimmed, not bare: the bind and lock
/// lines, the stat body and everything past the cooldown line go; the white name, the slot and type
/// cell, durability, the requirements and the spell triggers stay.
#[test]
fn set_inventory_item_name_only_is_the_trimmed_build() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    let mut inv: InventorySlots = Default::default();
    inv[16] = Some(InvSlotView {
        durability: Some((50, 90)),
        item_id: 8100,
        name: Some("Sealed Blade".into()),
        quality: 4,
        ..Default::default()
    });
    s.set_inventory_slots(inv);
    s.set_item_template(
        8100,
        ItemTemplateView {
            name: "Sealed Blade".into(),
            quality: 4,
            class: 2,
            subclass: 7,
            inventory_type: 13,
            // A line from each region p4 treats differently.
            flags: 0x2,
            bonding: 1,
            max_count: 1,
            lock_id: 7,
            armor: 100,
            max_durability: 90,
            required_level: 40,
            spell_lines: vec![ItemSpellLine {
                trigger: 1,
                spell: 100,
                text: "Zap".into(),
                ..Default::default()
            }],
            description: "Sealed.".into(),
            ..Default::default()
        },
    );
    s.run(
        r#"
        local a = CreateFrame("Button", "Slot13"); a:SetPoint("CENTER", 0, 0)
        a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")

        function has(needle)
            for i = 1, TT:NumLines() do
                local t = getglobal("TTTextLeft" .. i):GetText()
                if t and string.find(t, needle, 1, true) then return true end
            end
            return false
        end

        -- ── no third argument: the full build ──────────────────────────────────────────────
        assert(tt:SetInventoryItem("player", 16) == 1)
        assert(has("[ITEM_CONJURED]") and has("[ITEM_BIND_ON_PICKUP]")
               and has("[ITEM_UNIQUE]") and has("[LOCKED]"), "full: the bind/lock region")
        assert(has("[ARMOR 100]"), "full: the stat body")
        assert(has("[INVTYPE_WEAPON]") and has("[DURABILITY 50/90]")
               and has("[MIN_LEVEL 40]") and has("Zap"), "full: the kept lines")
        assert(has("\"Sealed.\""), "full: the description")
        local r, g, b = TTTextLeft1:GetTextColor()
        assert(math.abs(r - 0.639) < 0.01 and math.abs(g - 0.208) < 0.01
               and math.abs(b - 0.933) < 0.01, "full: the name is epic purple")

        -- ── nameOnly = 1: trimmed, not bare ───────────────────────────────────────────────
        assert(tt:SetInventoryItem("player", 16, 1) == 1, "nameOnly still answers 1")
        assert(TTTextLeft1:GetText() == "Sealed Blade")
        local r2, g2, b2 = TTTextLeft1:GetTextColor()
        assert(r2 == 1 and g2 == 1 and b2 == 1, "nameOnly: the NAME goes white")
        assert(not has("[ITEM_CONJURED]") and not has("[ITEM_BIND_ON_PICKUP]")
               and not has("[ITEM_UNIQUE]") and not has("[LOCKED]"),
               "nameOnly: the bind/lock region is cut")
        assert(not has("[ARMOR 100]"), "nameOnly: the stat body is cut")
        assert(not has("\"Sealed.\""), "nameOnly: the early return drops the tail")
        assert(has("[INVTYPE_WEAPON]"), "nameOnly KEEPS the slot/type cell — between the two cuts")
        assert(has("[DURABILITY 50/90]") and has("[MIN_LEVEL 40]") and has("Zap"),
               "nameOnly KEEPS durability, the requirements and the triggers")

        -- ── the gate's polarity: is-number AND strictly > 0 ────────────────────
        -- Absent, nil, 0, a negative and a non-numeric string all leave the flag at its zero
        -- seed, and none of them RAISES — this argument is not `number_arg`'s shape.
        local full = { nil, 0, -1, "nope", {}, false }
        for i = 1, 6 do
            tt:SetInventoryItem("player", 16, full[i])
            assert(has("[ARMOR 100]"), "a non-positive third argument builds the FULL tooltip")
        end
        -- A numeric STRING passes lua_isnumber, and a fraction is still > 0.
        tt:SetInventoryItem("player", 16, "1")
        assert(not has("[ARMOR 100]"), "a numeric string is a number to lua_isnumber")
        tt:SetInventoryItem("player", 16, 0.5)
        assert(not has("[ARMOR 100]"), "strictly greater than zero, not >= 1")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// Outside a compare: the full render, 1 for an occupied slot, nil for an empty or foreign one.
#[test]
fn set_inventory_item_renders_full_outside_compare() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    let mut inv: InventorySlots = Default::default();
    inv[16] = Some(InvSlotView {
        durability: None,
        item_id: 8000,
        name: Some("Worn Axe".into()),
        quality: 2,
        ..Default::default()
    });
    s.set_inventory_slots(inv);
    s.set_item_template(
        8000,
        ItemTemplateView {
            name: "Worn Axe".into(),
            quality: 2,
            inventory_type: 21,
            description: "Chipped.".into(),
            ..Default::default()
        },
    );
    s.run(
        r#"
        local a = CreateFrame("Button", "Slot9"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        assert(tt:SetInventoryItem("player", 16) == 1, "occupied slot answers 1")
        assert(TTTextLeft1:GetText() == "Worn Axe")
        local quoted = false
        for i = 1, tt:NumLines() do
            if getglobal("TTTextLeft" .. i):GetText() == "\"Chipped.\"" then quoted = true end
        end
        assert(quoted, "full render keeps the description")
        assert(tt:SetInventoryItem("player", 5) == nil, "empty slot answers nil")
        assert(tt:SetInventoryItem("target", 16) == nil, "self-only feed")

        -- THREE returns, on every leg. The reference's own PaperDollFrame.lua:741 destructures
        -- `hasItem, hasCooldown, repairCost` unconditionally and only then tests hasItem, so an
        -- empty slot answering ONE value hands its caller a nil where a number belongs. pfUI's
        -- durability scan (panel.lua:499) does `totalRep + repCost` with no guard at all and died
        -- exactly there.
        -- Counted through the implicit vararg table's `n` — 5.0's own answer, and the only one
        -- this VM has (`select` is 5.1's base library, not a 1.12 global). NOT `table.getn` on a
        -- captured table: 5.0's `luaL_getn` counts rawgeti to the first nil, so
        -- `{ f() }` where f answers `1, nil, 0` measures ONE — a hole, not a short return.
        local function count(...) return arg.n end
        assert(count(tt:SetInventoryItem("player", 16)) == 3,
            "occupied: three returns, got " .. count(tt:SetInventoryItem("player", 16)))
        local _, _, repairCost = tt:SetInventoryItem("player", 16)
        assert(repairCost == 0,
            "repairCost is a NUMBER — the reference always pushes one; 0 as the cost is not fed")
        assert(count(tt:SetInventoryItem("player", 5)) == 3,
            "empty: three returns too, got " .. count(tt:SetInventoryItem("player", 5)))
        local hasItem, _, emptyCost = tt:SetInventoryItem("player", 5)
        assert(hasItem == nil and emptyCost == 0,
            "empty slot: no item, but still a numeric repairCost")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

#[test]
fn set_hyperlink_renders_items_and_ignores_other_links() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_item_template(
        7002,
        ItemTemplateView {
            name: "New Loop".into(),
            quality: 2,
            inventory_type: 11,
            ..Default::default()
        },
    );
    s.run(
        r#"
        local a = CreateFrame("Button", "Slot10"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetHyperlink("|cff1eff00|Hitem:7002:0:0:0|h[New Loop]|h|r")
        assert(TTTextLeft1:GetText() == "New Loop", "escaped link renders")
        local ok, err = pcall(tt.SetHyperlink, tt, "player:Bob")
        assert(not ok and tostring(err):find("Unknown link type"), "an unknown kind raises")
        assert(TTTextLeft1:GetText() == "New Loop", "and leaves the content alone")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetHyperlink("item:7002")
        assert(TTTextLeft1:GetText() == "New Loop", "bare item: form renders")
        tt:SetHyperlink("trade:7411:150:225:ABC:BC")
        assert(TTTextLeft1:GetText() == "New Loop", "trade: builds no tooltip")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
    assert!(
        s.take_script_calls().iter().any(|c| matches!(
            c,
            crate::script::ScriptCall::SetTradeSkillLink(raw) if raw == "7411:150:225:ABC:BC"
        )),
        "trade: hands everything after the prefix to the tradeskill link setter"
    );
}

#[test]
fn tooltip_item_hooks_run_after_the_item_lines_are_built() {
    let mut s = script();
    s.set_item_template(
        7002,
        ItemTemplateView {
            name: "New Loop".into(),
            quality: 2,
            inventory_type: 11,
            ..Default::default()
        },
    );
    s.run(
        r#"
        local owner = CreateFrame("Frame")
        for _, name in ipairs({"GameTooltip", "ItemRefTooltip"}) do
            local tip = CreateFrame("GameTooltip", name)
            local order = ""
            tip:SetScript("OnTooltipSetItem", function(self)
                assert(self == tip)
                order = order .. "a"
            end)
            tip:HookScript("OnTooltipSetItem", function(self, ...)
                assert(select('#', ...) == 0)
                assert(_G[self:GetName() .. "TextLeft1"]:GetText() == "New Loop")
                order = order .. "b"
            end)
            tip:HookScript("OnTooltipSetItem", function(self)
                self:AddLine("Addon annotation")
                order = order .. "c"
            end)
            tip:SetOwner(owner, "ANCHOR_RIGHT")
            tip:SetHyperlink("item:7002")
            assert(order == "abc", order)
            assert(_G[name .. "TextLeft" .. tip:NumLines()]:GetText() == "Addon annotation")
        end
        "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// A recipe whose product id is `spell_id + 10_000`, so the tooltip's name shows which row it hit.
fn ts_recipe(spell_id: u32, name: &str, group: (u32, u32, &str)) -> TradeSkillRecipe {
    TradeSkillRecipe {
        spell_id,
        name: name.into(),
        difficulty: TradeSkillDifficulty::Optimal,
        num_available: 1,
        trivial_high: 0,
        group: Some(TradeSkillGroup::SubClass {
            class: group.0,
            subclass: group.1,
            name: Some(group.2.to_string()),
        }),
        item_level: 0,
        inv_slots: 1,
        creates_item: true,
        product_item: spell_id + 10_000,
        required_level: None,
        icon: None,
        min_made: 1,
        max_made: 1,
        cooldown_end: None,
        cooldown_on_hold: false,
        description: None,
        search_text: Vec::new(),
        reagents: vec![TradeSkillReagent {
            item: spell_id + 20_000,
            name: Some(format!("{name} Reagent")),
            icon: None,
            need: 1,
            have: 1,
        }],
        tools: vec![],
    }
}

/// `SetTradeSkillItem` takes a display index, headers included, not a position in `recipes`;
/// the product and reagent hovers both pass one, and a header raises (`0x62eae0`).
#[test]
fn set_trade_skill_item_indexes_display_entries_not_raw_recipes() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    // An owner, as a tooltip without one hides at its `Show` (`0x61cff0`).
    s.run(r#"local tt = CreateFrame("GameTooltip", "TT") tt:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")"#)
        .unwrap();

    // Two groups, two recipes each. Display order: [1] "Bolts" header, [2] Alpha Bolt,
    // [3] Beta Bolt, [4] "Cloak" header, [5] Alpha Cloak, [6] Beta Cloak.
    s.set_trade_skill(Some(TradeSkillState {
        line: 197,
        line_name: "Tailoring".into(),
        alt_verb: "Embroider".into(),
        rank: 57,
        max_rank: 75,
        list_link: None,
        recipes: vec![
            ts_recipe(1, "Beta Bolt", (1, 2, "Bolts")),
            ts_recipe(2, "Alpha Bolt", (1, 2, "Bolts")),
            ts_recipe(3, "Beta Cloak", (2, 1, "Cloak")),
            ts_recipe(4, "Alpha Cloak", (2, 1, "Cloak")),
        ],
    }));
    assert_eq!(s.eval::<i64>("return GetNumTradeSkills()").unwrap(), 6);
    for (spell, name) in [
        (1, "Beta Bolt"),
        (2, "Alpha Bolt"),
        (3, "Beta Cloak"),
        (4, "Alpha Cloak"),
    ] {
        for (item, name) in [
            (spell + 10_000, name.to_string()),
            (spell + 20_000, format!("{name} Reagent")),
        ] {
            s.set_item_template(
                item,
                ItemTemplateView {
                    name,
                    ..Default::default()
                },
            );
        }
    }

    // `TTTextLeft1` may not exist when nothing renders, so it is read defensively.
    let name_at = |s: &mut UiScript, row: i64, reagent: &str| -> String {
        s.run(&format!("TT:SetTradeSkillItem({row}{reagent})"))
            .unwrap();
        s.eval::<String>("return TTTextLeft1 and TTTextLeft1:GetText() or '<nothing rendered>'")
            .unwrap()
    };
    assert_eq!(name_at(&mut s, 5, ""), "Alpha Cloak");
    assert_eq!(name_at(&mut s, 6, ""), "Beta Cloak");
    assert_eq!(name_at(&mut s, 2, ""), "Alpha Bolt");

    assert_eq!(name_at(&mut s, 5, ", 1"), "Alpha Cloak Reagent");

    // A header raises the reference's error.
    let err =
        s.eval::<String>("local ok, e = pcall(TT.SetTradeSkillItem, TT, 4) return tostring(e)");
    assert!(
        err.unwrap().contains("Invalid trade skill item"),
        "a header raises"
    );
}

/// `SetTradeSkillItem`'s reagent is `_ftol2` (`0x62ecaf`), walked 1-based (`0x62ecc0`): a
/// fraction is the reagent below it, and NaN and every number past the i32 range, -2^63 and below
/// among them, are no reagent and raise the reference's error, where a 64-bit truncation less one
/// overflowed.
#[test]
fn the_trade_skill_reagent_takes_12340s_ftol() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(r#"local tt = CreateFrame("GameTooltip", "TT") tt:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")"#)
        .unwrap();
    // Display order: [1] "Bolts" header, [2] Alpha Bolt.
    s.set_trade_skill(Some(TradeSkillState {
        line: 197,
        line_name: "Tailoring".into(),
        alt_verb: "Embroider".into(),
        rank: 57,
        max_rank: 75,
        list_link: None,
        recipes: vec![ts_recipe(2, "Alpha Bolt", (1, 2, "Bolts"))],
    }));
    for (item, name) in [(10_002, "Alpha Bolt"), (20_002, "Alpha Bolt Reagent")] {
        s.set_item_template(
            item,
            ItemTemplateView {
                name: name.into(),
                ..Default::default()
            },
        );
    }
    s.run("TT:SetTradeSkillItem(2, 1.9)").unwrap();
    assert_eq!(
        s.eval::<String>("return TTTextLeft1:GetText()").unwrap(),
        "Alpha Bolt Reagent"
    );
    for arg in [
        "-1 / 0",
        "-2 ^ 63",
        "-1e19",
        "1 / 0",
        "0 / 0",
        "2 ^ 32 + 1",
        "-2 ^ 32 + 1",
    ] {
        let err = s.eval::<String>(&format!(
            "local ok, e = pcall(TT.SetTradeSkillItem, TT, 2, {arg}) return tostring(e)"
        ));
        assert!(
            err.unwrap().contains("Invalid trade skill item"),
            "reagent {arg} raises"
        );
    }
}

/// `SetMerchantCompareItem(index [, offset])` returns the number 1 or nil, one value, and the stock
/// vendor row shows each plate on it (`MerchantFrame.xml:67`).
#[test]
fn set_merchant_compare_item_answers_one_or_nil_per_candidate_slot() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);

    // Both finger slots worn, class 4 (armor) like the ring on the shelf.
    let mut inv: InventorySlots = Default::default();
    for (slot, id, name) in [(11usize, 7000u32, "Old Loop"), (12, 7001, "Older Loop")] {
        inv[slot] = Some(InvSlotView {
            item_id: id,
            name: Some(name.into()),
            quality: 1,
            ..Default::default()
        });
        s.set_item_template(
            id,
            ItemTemplateView {
                name: name.into(),
                quality: 1,
                class: 4,
                inventory_type: 11,
                ..Default::default()
            },
        );
    }
    // A shield, class 4, in the off hand makes offset 2 nil for a weapon.
    inv[17] = Some(InvSlotView {
        item_id: 7100,
        name: Some("Battered Buckler".into()),
        quality: 1,
        ..Default::default()
    });
    s.set_item_template(
        7100,
        ItemTemplateView {
            name: "Battered Buckler".into(),
            quality: 1,
            class: 4, // ARMOR
            inventory_type: 14,
            ..Default::default()
        },
    );
    inv[16] = Some(InvSlotView {
        item_id: 7101,
        name: Some("Bent Sword".into()),
        quality: 1,
        ..Default::default()
    });
    s.set_item_template(
        7101,
        ItemTemplateView {
            name: "Bent Sword".into(),
            quality: 1,
            class: 2, // WEAPON
            inventory_type: 13,
            ..Default::default()
        },
    );
    s.set_inventory_slots(inv);

    s.set_merchant(Some(MerchantState {
        items: vec![
            MerchantItem {
                name: Some("Shiny Loop".into()),
                item_id: 8000,
                ..Default::default()
            },
            MerchantItem {
                name: Some("Sharp Sword".into()),
                item_id: 8001,
                ..Default::default()
            },
            MerchantItem {
                name: Some("Unseen Thing".into()),
                item_id: 8999, // no template: the uncached leg
                ..Default::default()
            },
        ],
        ..Default::default()
    }));
    s.set_item_template(
        8000,
        ItemTemplateView {
            name: "Shiny Loop".into(),
            quality: 3,
            class: 4,
            inventory_type: 11, // finger: two candidate slots
            ..Default::default()
        },
    );
    s.set_item_template(
        8001,
        ItemTemplateView {
            name: "Sharp Sword".into(),
            quality: 3,
            class: 2,
            inventory_type: 13, // one-hand: main hand, then off hand
            ..Default::default()
        },
    );

    s.run(
        r#"
        local owner = CreateFrame("Frame", "CompareOwner")
        CreateFrame("GameTooltip", "ShoppingTooltip1"):SetOwner(owner, "ANCHOR_NONE")
        CreateFrame("GameTooltip", "ShoppingTooltip2"):SetOwner(owner, "ANCHOR_NONE")
    "#,
    )
    .unwrap();

    let call =
        |s: &mut UiScript, expr: &str| s.eval::<String>(&format!("return type({expr})")).unwrap();

    assert_eq!(
        s.eval::<String>(r#"return tostring(ShoppingTooltip1:SetMerchantCompareItem(1, 1))"#)
            .unwrap(),
        "1",
        "the truthy leg is lua_pushnumber(1.0), not a boolean"
    );
    assert_eq!(
        call(&mut s, "ShoppingTooltip2:SetMerchantCompareItem(1, 2)"),
        "number"
    );
    assert!(
        s.eval::<bool>(
            r#"local n = ShoppingTooltip1:NumLines()
               for i = 1, n do
                 if getglobal("ShoppingTooltip1TextLeft"..i):GetText() == "[CURRENTLY_EQUIPPED]" then
                   return true
                 end
               end
               return false"#
        )
        .unwrap(),
        "the fill is the equipped item's own tooltip with the CURRENTLY_EQUIPPED header"
    );

    // A one-hand weapon: the main hand (class 2) matches, the off-hand shield (class 4) does not.
    assert_eq!(
        call(&mut s, "ShoppingTooltip1:SetMerchantCompareItem(2, 1)"),
        "number"
    );
    assert_eq!(
        call(&mut s, "ShoppingTooltip1:SetMerchantCompareItem(2, 2)"),
        "nil",
        "a shield is not a candidate for a weapon — class, not slot"
    );

    // An absent offset is 1, not a raise.
    assert_eq!(
        call(&mut s, "ShoppingTooltip1:SetMerchantCompareItem(1)"),
        "number"
    );
    // An offset of 0 or less is nil: the counter starts below zero and only decrements.
    for bad in ["0", "-1"] {
        assert_eq!(
            call(
                &mut s,
                &format!("ShoppingTooltip1:SetMerchantCompareItem(1, {bad})")
            ),
            "nil",
            "offset {bad}"
        );
    }
    for expr in [
        "ShoppingTooltip1:SetMerchantCompareItem(0, 1)",
        "ShoppingTooltip1:SetMerchantCompareItem(99, 1)",
        "ShoppingTooltip1:SetMerchantCompareItem(3, 1)",
    ] {
        assert_eq!(call(&mut s, expr), "nil", "{expr}");
    }
    // 2.7 re-bases in f64, then truncates: 1.7 is row 1, the sword.
    assert_eq!(
        call(&mut s, "ShoppingTooltip1:SetMerchantCompareItem(2.7, 1)"),
        "number"
    );

    let e = s
        .run(r#"ShoppingTooltip1:SetMerchantCompareItem({}, 1)"#)
        .unwrap_err()
        .to_string();
    assert!(e.contains("Usage: SetMerchantCompareItem"), "{e}");
    // A numeric string passes `lua_isnumber`.
    assert_eq!(
        call(&mut s, r#"ShoppingTooltip1:SetMerchantCompareItem("1", 1)"#),
        "number"
    );
}

/// Both bindings return the pushed cost, a vault item's through either; no cost, an empty slot
/// and an inspected unit's item answer 0.
#[test]
fn item_bindings_return_the_pushed_repair_cost() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    let mut inv: InventorySlots = Default::default();
    inv[16] = Some(InvSlotView {
        item_id: 8200,
        name: Some("Worn Blade".into()),
        quality: 2,
        ..Default::default()
    });
    s.set_inventory_slots(inv.clone());
    s.set_inspect(Some(InspectView {
        unit: "target".into(),
        guid: 0x42,
        slots: inv,
        gem_counts: [0; 4],
    }));
    let mut slots = HashMap::new();
    for (slot, id, name) in [(1, 8201, "Worn Helm"), (2, 8202, "Whole Helm")] {
        slots.insert(
            slot,
            ContainerSlot {
                item_id: id,
                count: 1,
                quality: Some(2),
                link: Some(format!("|cff1eff00|Hitem:{id}:0:0:0|h[{name}]|h|r")),
                ..Default::default()
            },
        );
    }
    let vault = HashMap::from([(
        3,
        ContainerSlot {
            item_id: 8201,
            count: 1,
            quality: Some(2),
            link: Some("|cff1eff00|Hitem:8201:0:0:0|h[Worn Helm]|h|r".into()),
            ..Default::default()
        },
    )]);
    for (bag, name, slots) in [(0, "Backpack", slots), (-1, "Bank", vault)] {
        s.set_container(
            bag,
            Some(ContainerState {
                bag_family: 0,
                name: Some(name.into()),
                num_slots: 24,
                slots,
            }),
        );
    }
    for (id, name) in [
        (8200, "Worn Blade"),
        (8201, "Worn Helm"),
        (8202, "Whole Helm"),
    ] {
        s.set_item_template(
            id,
            ItemTemplateView {
                name: name.into(),
                quality: 2,
                ..Default::default()
            },
        );
    }
    let mut costs = RepairCosts::default();
    costs.equipped.insert(16, 1234);
    costs.bags.insert((0, 1), 567);
    costs.bags.insert((-1, 3), 89);
    s.set_repair_costs(costs);
    s.run(
        r#"
        local a = CreateFrame("Button", "Slot"); a:SetPoint("CENTER", 0, 0)
        a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        local has, _, cost = tt:SetInventoryItem("player", 16)
        assert(has == 1 and cost == 1234, "equipped: " .. tostring(cost))
        local _, _, upper = tt:SetInventoryItem("PLAYER", 16)
        assert(upper == 1234, "the token matches case-blind: " .. tostring(upper))
        local _, _, empty = tt:SetInventoryItem("player", 15)
        assert(empty == 0, "an empty slot still pushes 0")
        local seen, _, theirs = tt:SetInventoryItem("target", 16)
        assert(seen == 1 and theirs == 0, "an inspected item: " .. tostring(theirs))
        local _, _, vault = tt:SetInventoryItem("player", 42)
        assert(vault == 89, "vault slot 3 by live id 42: " .. tostring(vault))
        local _, vault_bag = tt:SetBagItem(-1, 3)
        assert(vault_bag == 89, "vault slot 3 as a bag: " .. tostring(vault_bag))
        local _, bag = tt:SetBagItem(0, 1)
        assert(bag == 567, "bag: " .. tostring(bag))
        local _, whole = tt:SetBagItem(0, 2)
        assert(whole == 0, "no cost: " .. tostring(whole))
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// `GetItem` (`0x61ef10`) answers the item a setter showed and nothing on a bare tooltip;
/// `SetHyperlinkCompareItem` (`0x631b60`) shows the worn item its offset names under
/// "Currently Equipped", and nil past the worn candidates or at offset 3.
#[test]
fn get_item_reads_the_shown_item_and_the_hyperlink_compare_walks_the_worn_slots() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_unit(
        "player",
        Some(UnitState {
            exists: true,
            ..Default::default()
        }),
    );
    let mut inv: InventorySlots = Default::default();
    for (slot, id, name) in [(11, 7000, "Old Loop"), (12, 7001, "Older Loop")] {
        inv[slot] = Some(InvSlotView {
            item_id: id,
            name: Some(name.into()),
            quality: 1,
            ..Default::default()
        });
    }
    s.set_inventory_slots(inv);
    for (id, name, quality) in [
        (7000, "Old Loop", 4),
        (7001, "Older Loop", 1),
        (7002, "New Loop", 2),
    ] {
        s.set_item_template(
            id,
            ItemTemplateView {
                name: name.into(),
                quality,
                inventory_type: 11,
                ..Default::default()
            },
        );
    }
    s.run(
        r##"
        local a = CreateFrame("Button", "Slot"); a:SetPoint("LEFT", 0, 0); a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "TT")
        CreateFrame("GameTooltip", "Shop")
        assert(select("#", TT:GetItem()) == 0, "a bare tooltip answers nothing")
        local link = "|cff1eff00|Hitem:7002:0:0:0|h[New Loop]|h|r"
        TT:SetOwner(Slot, "ANCHOR_RIGHT")
        TT:SetHyperlink(link)
        local name, shown = TT:GetItem()
        assert(name == "New Loop", tostring(name))
        assert(shown:find("item:7002"), shown)

        Shop:SetOwner(Slot, "ANCHOR_RIGHT")
        assert(Shop:SetHyperlinkCompareItem(link, 1) == 1, "the first worn ring")
        assert(ShopTextLeft1:GetText() == "[CURRENTLY_EQUIPPED]")
        assert(ShopTextLeft2:GetText() == "Old Loop")
        assert(select(1, Shop:GetItem()) == "Old Loop", "the compare shows the worn item")
        assert(Shop:SetHyperlinkCompareItem(link, 2) == 1, "the second worn ring")
        assert(ShopTextLeft2:GetText() == "Older Loop")
        assert(Shop:SetHyperlinkCompareItem(link, 3) == nil, "offset 3 is the heirloom arm")
        assert(Shop:SetHyperlinkCompareItem(link, 4) == nil, "past the worn rings")
        assert(Shop:SetHyperlinkCompareItem("|Hitem:9999|h[Gone]|h", 1) == nil, "an uncached item")
        assert(not pcall(Shop.SetHyperlinkCompareItem, Shop, nil), "a non-string link raises")
        TT:SetHyperlink(link)
        TT:SetHyperlink(link)
        TT:SetOwner(Slot, "ANCHOR_RIGHT")
        TT:SetHyperlink(link)
        assert(Shop:SetHyperlinkCompareItem(link, 1, 1, TT) == 1, "against the main tooltip")
        assert(Shop:IsEquippedItem() == nil, "a test guid of 0 is no worn object")
        TT:ClearLines()
        assert(select("#", TT:GetItem()) == 0, "a clear drops the item")
    "##,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// `SetMerchantCostItem(index, itemIndex)` (`0x62ee70`): each index has 1.0 taken off as a double,
/// then the inline cast under the chop control word keeps the qword's low dword (`0x62eee9`,
/// `0x62ef14`). So 1.9 is row 1, 0.5 is row 1 too (-0.5 chops to 0), 2^32 + 1 is row 1, 1.5 is the
/// first cost item and 2.9 the second; a non-number raises.
#[test]
fn set_merchant_cost_item_chops_both_indices_after_taking_one_off() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    for (id, name) in [(9, "Badge"), (10, "Mark")] {
        s.set_item_template(
            id,
            ItemTemplateView {
                name: name.into(),
                quality: 1,
                ..Default::default()
            },
        );
    }
    let cost = |item_id| CostItem {
        item_id,
        count: 1,
        ..Default::default()
    };
    s.set_merchant(Some(MerchantState {
        items: vec![MerchantItem {
            item_id: 9,
            extended_cost: Some(ExtendedCost {
                items: vec![cost(9), cost(10)],
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    }));
    s.run(
        r#"local a = CreateFrame("Button", "CostSlot"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
           TT = TT or CreateFrame("GameTooltip", "TT")"#,
    )
    .unwrap();
    let first = |s: &mut UiScript, args: &str| -> Option<String> {
        s.run(&format!(
            "TT:SetOwner(CostSlot, 'ANCHOR_RIGHT') TT:ClearLines() TT:SetMerchantCostItem({args})"
        ))
        .unwrap_or_else(|e| panic!("SetMerchantCostItem({args}): {e}"));
        lines_of(s).first().map(|(t, _)| t.clone())
    };
    for (args, want) in [
        ("1, 1", Some("Badge")),
        ("1, 2", Some("Mark")),
        ("1.9, 2.9", Some("Mark")),
        ("1, 1.5", Some("Badge")),
        ("0.5, 1", Some("Badge")),
        ("2 ^ 32 + 1, 2 ^ 32 + 2", Some("Mark")),
        ("0 / 0, 1", Some("Badge")),
        ("'1', '2'", Some("Mark")),
        ("2, 1", None),
        ("0, 1", None),
        ("1, 3", None),
        ("1, 0", None),
    ] {
        assert_eq!(
            first(&mut s, args).as_deref(),
            want,
            "SetMerchantCostItem({args})"
        );
    }
    for bad in ["nil, 1", "1, 'x'", "{}, 1"] {
        let err = s
            .run(&format!("TT:SetMerchantCostItem({bad})"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Invalid merchant slot in SetMerchantCostItem"),
            "{bad}: {err}"
        );
    }
}

/// The first line `TT` shows after `call`, on a cleared tooltip; `None` when it shows nothing.
fn first_line_after(s: &UiScript, call: &str) -> Option<String> {
    s.eval::<Option<String>>(&format!(
        "TT:SetOwner(CastSlot, 'ANCHOR_RIGHT') TT:ClearLines() {call} \
         if TT:NumLines() == 0 then return nil end return TTTextLeft1:GetText()"
    ))
    .unwrap_or_else(|e| panic!("{call}: {e}"))
}

fn cast_rig(s: &mut UiScript, items: &[(u32, &str)]) {
    s.set_screen_size(800.0, 600.0);
    for &(id, name) in items {
        s.set_item_template(
            id,
            ItemTemplateView {
                name: name.into(),
                quality: 1,
                ..Default::default()
            },
        );
    }
    s.run(
        r#"local a = CreateFrame("Button", "CastSlot"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
           TT = TT or CreateFrame("GameTooltip", "TT")"#,
    )
    .unwrap();
}

/// `SetGuildBankItem(tab, slot)` takes 1.0 off each as a double, then keeps the chop's low dword
/// (`0x630518`, `0x63053e`), which the slot read takes unsigned (`0x5a4c10`): 2^32 + 1 is tab 1
/// and 2^63, whose chop is 0 after the subtraction, tab 1 too, where a 64-bit truncation found
/// no tab for either. Tab 0 is 0xffff_ffff, past the six.
#[test]
fn the_guild_bank_slot_takes_12340s_chop() {
    let mut s = script();
    cast_rig(&mut s, &[(2589, "Linen Cloth")]);
    let mut slots = vec![Vec::new(); GUILD_BANK_TABS];
    slots[0] = vec![None; GUILD_BANK_TAB_SLOTS];
    slots[0][2] = Some(GuildBankSlotView {
        item_id: 2589,
        count: 7,
        name: Some("Linen Cloth".into()),
        ..Default::default()
    });
    let mut view = crate::script::live::TestView {
        guild_bank: GuildBankView {
            open: true,
            num_tabs: 1,
            slots,
            ..Default::default()
        },
        ..Default::default()
    };
    crate::script::live::lending(&mut view, || {
        for (args, shown) in [
            ("1, 3", true),
            ("1.9, 3.9", true),
            ("'1', '0x3'", true),
            ("2 ^ 32 + 1, 3", true),
            ("1, 2 ^ 32 + 3", true),
            ("-2 ^ 32 + 1, 3", true),
            ("2 ^ 63, 3", true),
            ("0 / 0, 3", true),
            ("0, 3", false),
            ("2, 3", false),
            ("1, 99", false),
        ] {
            assert_eq!(
                first_line_after(&s, &format!("TT:SetGuildBankItem({args})")).as_deref(),
                shown.then_some("Linen Cloth"),
                "SetGuildBankItem({args})"
            );
        }
        assert!(s.run("TT:SetGuildBankItem('x', 3)").is_err());
    });
}

/// `SetLootRollItem(id)` keeps the chop's low dword (`0x630120`) and matches it as a dword
/// against the rolls (`0x6fb150`), so a roll id with its top bit set is found from 2^31 + 3 and
/// from -2^31 + 3 alike, where a 64-bit truncation to a signed id matched neither.
#[test]
fn the_loot_roll_id_takes_12340s_chop() {
    let mut s = script();
    cast_rig(&mut s, &[(9, "Low Roll"), (10, "High Roll")]);
    let roll = |roll_id, item_id, name: &str| LootRollEntry {
        roll_id,
        item_id,
        name: Some(name.into()),
        quantity: 1,
        ..Default::default()
    };
    s.set_loot_rolls(LootRollsState {
        rolls: vec![roll(3, 9, "Low Roll"), roll(0x8000_0003, 10, "High Roll")],
    });
    for (id, want) in [
        ("3", Some("Low Roll")),
        ("'0x3'", Some("Low Roll")),
        ("2 ^ 32 + 3", Some("Low Roll")),
        ("2 ^ 31 + 3", Some("High Roll")),
        ("-2 ^ 31 + 3", Some("High Roll")),
        ("2 ^ 63", None),
        ("4", None),
    ] {
        assert_eq!(
            first_line_after(&s, &format!("TT:SetLootRollItem({id})")).as_deref(),
            want,
            "SetLootRollItem({id})"
        );
    }
}

/// `SetHyperlinkCompareItem`'s offset is the chop's low dword less one (`0x631c58`), an i32:
/// 2^32 + 1 is the first worn candidate and 2^32 + 3 the heirloom arm, where a 64-bit truncation
/// walked past every worn slot.
#[test]
fn the_compare_offset_takes_12340s_chop() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_unit(
        "player",
        Some(UnitState {
            exists: true,
            ..Default::default()
        }),
    );
    let mut inv: InventorySlots = Default::default();
    for (slot, id, name) in [(11, 7000, "Old Loop"), (12, 7001, "Older Loop")] {
        inv[slot] = Some(InvSlotView {
            item_id: id,
            name: Some(name.into()),
            quality: 1,
            ..Default::default()
        });
    }
    s.set_inventory_slots(inv);
    for (id, name) in [(7000, "Old Loop"), (7001, "Older Loop"), (7002, "New Loop")] {
        s.set_item_template(
            id,
            ItemTemplateView {
                name: name.into(),
                quality: 1,
                inventory_type: 11,
                ..Default::default()
            },
        );
    }
    s.run(
        r##"
        local a = CreateFrame("Button", "Slot"); a:SetPoint("LEFT", 0, 0); a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "Shop")
        local link = "|cff1eff00|Hitem:7002:0:0:0|h[New Loop]|h|r"
        local function compare(offset)
            Shop:SetOwner(Slot, "ANCHOR_RIGHT")
            Shop:ClearLines()
            if Shop:SetHyperlinkCompareItem(link, offset) == nil then return nil end
            return ShopTextLeft2:GetText()
        end
        for _, case in ipairs({
            { 1, "Old Loop" }, { "0x2", "Older Loop" }, { 2 ^ 32 + 1, "Old Loop" },
            { 2 ^ 32 + 2, "Older Loop" }, { -2 ^ 32 + 1, "Old Loop" }, { 1.9, "Old Loop" },
        }) do
            assert(compare(case[1]) == case[2], tostring(case[1]))
        end
        for _, offset in ipairs({ 2 ^ 32 + 3, 3, 0 / 0, 0, 2 ^ 63, 2 ^ 32 + 4 }) do
            assert(compare(offset) == nil, tostring(offset))
        end
    "##,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}
