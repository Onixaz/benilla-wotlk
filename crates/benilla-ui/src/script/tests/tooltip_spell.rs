//! The engine spell and aura tooltips: name|rank, one cost|range line, one casttime|cooldown line,
//! the passive omission, the aura variant (white description, and the gold remaining line on
//! `SetPlayerBuff` only), and the selectors that delegate to them.

use super::common::script;
use crate::script::*;

fn fireball() -> SpellTooltipView {
    SpellTooltipView {
        name: "Fireball".into(),
        rank: Some("Rank 1".into()),
        cost: Some("30 Mana".into()),
        range: Some("30 yd range".into()),
        cast_time: Some("1.5 sec cast".into()),
        cooldown: None,
        description: "Hurls a fiery ball that causes 14 to 22 Fire damage.".into(),
        ..Default::default()
    }
}

/// The spellbook hover: no rank column, cost|range on one line, cast time, gold description.
#[test]
fn spellbook_hover_renders_the_verified_shape() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_spell_tooltip(133, fireball());
    s.set_spellbook(SpellBookState {
        tabs: Vec::new(),
        slots: vec![SpellSlotView {
            spell_id: 133,
            name: "Fireball".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    s.run(
        r#"
        local a = CreateFrame("Button", "SB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetSpell(1, "spell")
        assert(tt:IsShown(), "SetSpell shows")
        assert(tt:NumLines() == 4, "name + cost|range + casttime + description, got " .. tt:NumLines())
        assert(TTTextLeft1:GetText() == "Fireball")
        -- Byte-verified: SetSpell passes showRank=0 — the spellbook hover shows NO rank column
        -- (only SetAction shows it).
        assert(not TTTextRight1:IsShown(), "no rank column from SetSpell")
        assert(TTTextLeft2:GetText() == "30 Mana")
        assert(TTTextRight2:GetText() == "30 yd range", "cost|range is ONE line")
        assert(TTTextLeft3:GetText() == "1.5 sec cast")
        assert(TTTextLeft4:GetText() ~= nil)
    "#,
    )
    .unwrap();
    s.resolve();
    let quads = s.extract();
    let gold = quads.iter().any(|q| {
        matches!(&q.content, QuadContent::Text { text: Some(t), color: Some(c), .. }
            if t.starts_with("Hurls") && (c[1] - 210.0/255.0).abs() < 1e-6)
    });
    assert!(gold, "spell description is gold");
    assert!(s.take_errors().is_empty());
}

/// `SetSpell`'s `bookType` picks the book, forking to the pet's slots or the player's; both books
/// hold a different spell at slot 1.
#[test]
fn a_pet_book_hover_reads_the_pets_book_not_the_players() {
    crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
        let mut s = script();
        s.set_screen_size(800.0, 600.0);
        s.set_spell_tooltip(133, fireball());
        // The pet book's flag is the builder's unit selector, so its hover reads the pet's view.
        s.set_pet_spell_tooltip(
            3110,
            SpellTooltipView {
                name: "Firebolt".into(),
                description: "Hurls a fiery ball.".into(),
                ..Default::default()
            },
        );
        s.set_spellbook(SpellBookState {
            tabs: Vec::new(),
            slots: vec![SpellSlotView {
                spell_id: 133,
                name: "Fireball".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let _book = s.set_pet_book(PetBookState {
            unlisted: Vec::new(),
            token: Some("DEMON".into()),
            slots: vec![SpellSlotView {
                spell_id: 3110,
                name: "Firebolt".into(),
                ..Default::default()
            }],
        });
        s.run(
        r#"
        local a = CreateFrame("Button", "SB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetSpell(1, "pet")
        assert(TTTextLeft1:GetText() == "Firebolt", "pet slot 1, got " .. TTTextLeft1:GetText())
        -- The same slot id in the other book is the OTHER spell.
        tt:SetSpell(1, "spell")
        assert(TTTextLeft1:GetText() == "Fireball", "player slot 1, got " .. TTTextLeft1:GetText())
        -- The compare is case-insensitive against "pet" ALONE, so every
        -- other string is the player's book — including a mis-cased one being the pet's.
        tt:SetSpell(1, "PeT")
        assert(TTTextLeft1:GetText() == "Firebolt", "case-insensitive pet")
        tt:SetSpell(1, "book")
        assert(TTTextLeft1:GetText() == "Fireball", "any other string is the player's book")
        -- A non-string third argument is not "the player's book": the reference bails outright at
        -- its string test, leaving whatever was shown.
        tt:SetSpell(1, 7)
        assert(TTTextLeft1:GetText() == "Fireball", "a non-string arg shows nothing new")
    "#,
    )
    .unwrap();
        assert!(s.take_errors().is_empty());
    });
}

/// `SetSpellByID` (`0x625b90`), the totem bar's hover: a known spell's tooltip, the rank column on
/// its fourth argument, nothing for an unknown spell, and a raise on a negative or missing id.
#[test]
fn set_spell_by_id_shows_a_known_spell_only() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_spell_tooltip(133, fireball());
    s.set_spellbook(SpellBookState {
        tabs: Vec::new(),
        slots: vec![SpellSlotView {
            spell_id: 133,
            name: "Fireball".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    s.run(
        r#"
        local a = CreateFrame("Button", "SB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetSpellByID(133)
        assert(tt:IsShown(), "a known spell shows")
        assert(TTTextLeft1:GetText() == "Fireball")
        assert(not TTTextRight1:IsShown(), "no rank column by default")
        tt:SetSpellByID(133, false, true)
        assert(TTTextRight1:GetText() == "Rank 1", "showRank shows the rank column")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetSpellByID(3599)
        assert(tt:NumLines() == 0, "an unknown spell adds nothing")
        tt:SetSpellByID(133, true)
        assert(tt:NumLines() == 0, "not in the pet's book")
        assert(not pcall(tt.SetSpellByID, tt, -1), "a negative id raises")
        assert(not pcall(tt.SetSpellByID, tt), "a missing id raises")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// `SetTracking` with a tracking spell active, the aura tooltip (`0x625940` → `SetBuff`): a gold
/// name over the white aura description, with no cost, cast time or remaining line.
#[test]
fn tracking_hover_renders_gold_name_over_white_description() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_tracking_spells(vec![find_minerals()], 1);
    s.set_tracking_spell(2580);
    s.set_spell_tooltip(
        2580,
        SpellTooltipView {
            name: "Find Minerals".into(),
            cost: Some("a cost cell that must NOT render".into()),
            cast_time: Some("nor this".into()),
            description: "Finding Minerals.".into(),
            aura_description: "Finding Minerals.".into(),
            ..Default::default()
        },
    );
    s.run(
        r#"
        local f = CreateFrame("Frame", "TRK"); f:SetPoint("CENTER", 0, 0); f:SetWidth(10); f:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(f, "ANCHOR_BOTTOMLEFT")
        tt:SetTracking()
        assert(tt:IsShown(), "SetTracking shows")
        assert(tt:NumLines() == 2, "name + description only, got " .. tt:NumLines())
        assert(TTTextLeft1:GetText() == "Find Minerals")
        assert(TTTextLeft2:GetText() == "Finding Minerals.")
    "#,
    )
    .unwrap();
    s.resolve();
    let quads = s.extract();
    let gold_name = quads.iter().any(|q| {
        matches!(&q.content, QuadContent::Text { text: Some(t), color: Some(c), .. }
            if t == "Find Minerals" && (c[1] - 210.0/255.0).abs() < 1e-6)
    });
    let white_desc = quads.iter().any(|q| {
        matches!(&q.content, QuadContent::Text { text: Some(t), color: Some(c), .. }
            if t == "Finding Minerals." && (c[1] - 1.0).abs() < 1e-6 && (c[2] - 1.0).abs() < 1e-6)
    });
    assert!(gold_name, "the tracking name line is GOLD");
    assert!(white_desc, "the description is the aura-variant white");
    assert!(s.take_errors().is_empty());
}

/// A passive spell omits the casttime|cooldown line whole, with no "Passive" text line.
#[test]
fn passive_omits_the_casttime_line() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_spell_tooltip(
        1461,
        SpellTooltipView {
            name: "Frost Warding".into(),
            rank: None,
            cost: None,
            range: None,
            cast_time: None, // passive
            cooldown: Some("never shows without a casttime".into()),
            description: "Increases your frost ward.".into(),
            ..Default::default()
        },
    );
    s.set_spellbook(SpellBookState {
        tabs: Vec::new(),
        slots: vec![SpellSlotView {
            spell_id: 1461,
            name: "Frost Warding".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    s.run(
        r#"
        local a = CreateFrame("Button", "SB2"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetSpell(1, "spell")
        assert(tt:NumLines() == 2, "name + description only, got " .. tt:NumLines())
        local all = ""
        for i = 1, tt:NumLines() do all = all .. (getglobal("TTTextLeft" .. i):GetText() or "") end
        assert(not string.find(all, "Passive"), "no Passive text line")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// The reference spell builder's line order: cast|cooldown, requires-item, requires-form, reagents,
/// description, each requirement red while unmet.
#[test]
fn requirement_and_reagent_lines_render_in_law_order() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_spell_tooltip(
        5019,
        SpellTooltipView {
            name: "Shoot".into(),
            range: Some("30 yd range".into()),
            cast_time: Some("Instant".into()),
            requires_item: Some("Requires Wands".into()),
            item_met: false,
            reagents: Some("Reagents: |cffff2020Light Feather|r".into()),
            description: "Attack with an equipped wand.".into(),
            ..Default::default()
        },
    );
    s.set_spellbook(SpellBookState {
        tabs: Vec::new(),
        slots: vec![SpellSlotView {
            spell_id: 5019,
            name: "Shoot".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    s.run(
        r#"
        local a = CreateFrame("Button", "SB2"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetSpell(1, "spell")
        assert(tt:NumLines() == 6, "name + range + cast + requires + reagents + desc, got " .. tt:NumLines())
        assert(TTTextLeft1:GetText() == "Shoot")
        assert(TTTextLeft2:GetText() == "30 yd range", "cost absent: range moves left")
        assert(TTTextLeft3:GetText() == "Instant")
        assert(TTTextLeft4:GetText() == "Requires Wands", "the requirement sits above the reagents")
        assert(string.find(TTTextLeft5:GetText(), "Light Feather") ~= nil, "the reagents line")
        assert(TTTextLeft6:GetText() == "Attack with an equipped wand.", "description last")
    "#,
    )
    .unwrap();
    s.resolve();
    let quads = s.extract();
    let red = quads.iter().any(|q| {
        matches!(&q.content, QuadContent::Text { text: Some(t), color: Some(c), .. }
            if t == "Requires Wands" && *c == [1.0, 32.0 / 255.0, 32.0 / 255.0, 1.0])
    });
    assert!(red, "an unmet equipped-item requirement is red");
    // The reagent's `|cffff2020` escape reaches the region verbatim over a white base colour; the
    // text layer (`crate::text::markup`) turns it into colour runs.
    let verbatim = quads.iter().any(|q| {
        matches!(&q.content, QuadContent::Text { text: Some(t), color: Some(c), .. }
            if t == "Reagents: |cffff2020Light Feather|r" && *c == [1.0, 1.0, 1.0, 1.0])
    });
    assert!(
        verbatim,
        "the reagents line reaches the region escape-intact, base white"
    );
    assert!(s.take_errors().is_empty());
}

/// `SetUnitBuff`/`SetUnitDebuff` render the aura variant from the unit's sign-filtered list, with
/// no remaining line for an untimed aura (`0x62600a`); a miss leaves the plate as it was
/// (`0x625fbe`).
#[test]
fn unit_buff_and_debuff_hover_render_the_aura_variant_without_remaining() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_spell_tooltip(
        589,
        SpellTooltipView {
            name: "Shadow Word: Pain".into(),
            aura_description: "Suffering 12 Shadow damage every 3 sec.".into(),
            ..Default::default()
        },
    );
    s.set_spell_tooltip(
        1126,
        SpellTooltipView {
            name: "Mark of the Wild".into(),
            aura_description: "Armor increased by 25.".into(),
            ..Default::default()
        },
    );
    // The target, guid 7, through the resolver.
    s.set_unit_guids(&crate::script::UnitGuids {
        target: 7,
        ..Default::default()
    });
    s.set_unit_auras(
        7,
        Some(vec![
            AuraState {
                spell_id: 1126,
                name: Some("Mark of the Wild".into()),
                helpful: true,
                ..Default::default()
            },
            AuraState {
                spell_id: 589,
                name: Some("Shadow Word: Pain".into()),
                helpful: false,
                ..Default::default()
            },
        ]),
    );
    s.run(
        r#"
        local a = CreateFrame("Button", "TF1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_BOTTOMRIGHT", 15, -25)
        tt:SetUnitDebuff("target", 1)
        assert(tt:NumLines() == 2, "name + description, NO remaining line, got " .. tt:NumLines())
        assert(TTTextLeft1:GetText() == "Shadow Word: Pain", "the sign filter picks the debuff")
        assert(TTTextLeft2:GetText() == "Suffering 12 Shadow damage every 3 sec.")
        tt:SetOwner(a, "ANCHOR_BOTTOMRIGHT", 15, -25)
        tt:SetUnitBuff("target", 1)
        assert(TTTextLeft1:GetText() == "Mark of the Wild", "the sign filter picks the buff")
        tt:SetOwner(a, "ANCHOR_BOTTOMRIGHT", 15, -25)
        tt:SetUnitDebuff("target", 2)
        assert(tt:NumLines() == 0, "SetOwner cleared it, and a miss adds nothing")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// `SetAction` delegates by payload kind: a spell slot renders the spell view, and a spell the
/// store lacks shows no plate and records the ask.
#[test]
fn action_hover_delegates_by_kind() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_spell_tooltip(133, fireball());
    s.set_action(
        24,
        Some(ActionSlot {
            kind: 0x00, // SPELL
            action: 133,
            ..Default::default()
        }),
    );
    s.set_action(
        25,
        Some(ActionSlot {
            kind: 0x00,
            action: 5143, // no view: a total miss
            ..Default::default()
        }),
    );
    s.run(
        r#"
        local a = CreateFrame("Button", "AB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetAction(24)
        assert(TTTextLeft1:GetText() == "Fireball", "spell slot renders the spell view")
        assert(TTTextRight1:GetText() == "Rank 1", "SetAction shows the rank column")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetAction(25)
        assert(tt:NumLines() == 0 and not tt:IsShown(), "a total miss shows no empty plate")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// `UberTooltips` off makes the action hover brief (`0x6312fd` into `0x6238a0`): the name and
/// rank alone, no cost, range, cast time or description, a met requirement dropped and an unmet
/// one kept; on, the full tooltip.
#[test]
fn action_hover_is_brief_without_uber_tooltips() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_cvars([("UberTooltips", "1")]);
    s.set_spell_tooltip(
        133,
        SpellTooltipView {
            reagents: Some("Reagents: Rune of Portals".into()),
            reagents_met: true,
            requires_form: Some("Requires Moonkin Form".into()),
            form_met: false,
            ..fireball()
        },
    );
    s.set_action(
        24,
        Some(ActionSlot {
            kind: 0x00,
            action: 133,
            ..Default::default()
        }),
    );
    let hover = |s: &mut UiScript| {
        s.run(
            r#"
            local a = AB1 or CreateFrame("Button", "AB1"); a:SetPoint("CENTER", 0, 0)
            local tt = TT or CreateFrame("GameTooltip", "TT")
            tt:SetOwner(a, "ANCHOR_RIGHT")
            tt:SetAction(24)
        "#,
        )
        .unwrap();
        left_lines(s)
    };
    let full = hover(&mut s);
    assert!(full.iter().any(|l| l == "30 Mana"), "{full:?}");
    assert!(full.iter().any(|l| l.starts_with("Hurls")), "{full:?}");
    s.run("SetCVar('UberTooltips', '0')").unwrap();
    assert_eq!(
        hover(&mut s),
        ["Fireball", "Requires Moonkin Form"],
        "brief: the name and the unmet requirement"
    );
    assert!(s.take_errors().is_empty());
}

/// The hover of a macro slot without `#showtooltip`: one line, the macro's name in the normal
/// colour (the reference's normal colour is `0xffffffff`, white); a slot whose macro is gone shows no plate.
#[test]
fn action_hover_on_a_macro_slot_shows_its_name_in_white() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_macros(MacroState {
        account: vec![MacroView {
            name: "spawn".into(),
            texture: Some("Interface\\Icons\\Ability_Racial_Cannibalize".into()),
            body: ".spawn 16032".into(),
        }],
        character: Vec::new(),
    });
    s.set_action(
        24,
        Some(ActionSlot {
            kind: 0x40, // MACRO
            action: 1,  // macro index 1
            ..Default::default()
        }),
    );
    s.set_action(
        25,
        Some(ActionSlot {
            kind: 0x40,
            action: 7, // no such macro
            ..Default::default()
        }),
    );
    s.run(
        r#"
        local a = CreateFrame("Button", "AB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetAction(24)
        assert(tt:IsShown(), "a macro slot shows a plate")
        assert(tt:NumLines() == 1, "exactly one line, got " .. tt:NumLines())
        assert(TTTextLeft1:GetText() == "spawn", "the macro's name")
        local r, g, b = TTTextLeft1:GetTextColor()
        assert(r == 1 and g == 1 and b == 1, "white — the normal line colour, not the spell title gold")
        assert(not TTTextRight1:IsShown(), "no right column")
        tt:SetOwner(a, "ANCHOR_RIGHT")
        tt:SetAction(25)
        assert(tt:NumLines() == 0 and not tt:IsShown(), "a missing macro shows no plate")
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty(), "{:?}", s.take_errors());
}

/// A macro slot's hover by its record (`0x630d20`), as 12340 answers it live: without
/// `#showtooltip` the name whatever the macro casts, with it the bound spell as a spell slot shows
/// it, brief by `UberTooltips` and with the running cooldown, the bound item, the name for a macro
/// that casts nothing, and no plate for a spell that is not known. A cooldown line or a dynamic
/// macro answers 1, and the name nil.
#[test]
fn action_hover_on_a_macro_slot_shows_what_a_showtooltip_macro_casts() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_cvars([("UberTooltips", "1")]);
    s.run("ITEM_COOLDOWN_TIME_SEC = 'Cooldown remaining: %d sec'")
        .unwrap();
    s.set_spell_tooltip(133, fireball());
    s.set_item_template(
        6948,
        ItemTemplateView {
            name: "Hearthstone".into(),
            ..Default::default()
        },
    );
    let shows = |item, spell| MacroTooltip {
        show_tooltip: true,
        dynamic: false,
        item,
        spell,
    };
    let records = [
        MacroTooltip {
            show_tooltip: false,
            ..shows(0, 133)
        },
        shows(0, 133),
        shows(6948, 0),
        shows(0, 0),
        shows(0, -1),
        MacroTooltip {
            dynamic: true,
            ..shows(0, 133)
        },
        MacroTooltip {
            dynamic: true,
            ..shows(0, 0)
        },
    ];
    s.set_macros(MacroState {
        account: (1..=records.len())
            .map(|i| MacroView {
                name: format!("macro{i}"),
                ..Default::default()
            })
            .collect(),
        character: Vec::new(),
    });
    let mut view = crate::script::live::TestView::default();
    for (index, record) in (1u32..).zip(records) {
        view.macro_tooltips.insert(index, record);
        s.set_action(
            index,
            Some(ActionSlot {
                kind: 0x40,
                action: index,
                ..Default::default()
            }),
        );
    }
    let mut hover = |s: &mut UiScript, slot: u32| {
        crate::script::live::lending(&mut view, || {
            s.run(&format!(
                r#"
                local tt = TT or CreateFrame("GameTooltip", "TT")
                tt:SetOwner(UIParent or CreateFrame("Frame", "UIParent"), "ANCHOR_CENTER")
                ANSWER = tt:SetAction({slot})
            "#
            ))
            .unwrap();
        });
        let shown: bool = s.eval("return TT:IsShown() and true or false").unwrap();
        let lines = left_lines(s);
        assert_eq!(shown, !lines.is_empty());
        (lines, s.eval::<Option<i64>>("return ANSWER").unwrap())
    };
    let name = |i: u32| (vec![format!("macro{i}")], None);

    assert_eq!(hover(&mut s, 1), name(1));
    let (full, answer) = hover(&mut s, 2);
    assert_eq!((full[0].as_str(), answer), ("Fireball", None));
    assert!(full.iter().any(|l| l == "30 Mana"), "{full:?}");
    assert_eq!(
        s.eval::<String>("return TTTextRight1:GetText()").unwrap(),
        "Rank 1"
    );
    let (item, answer) = hover(&mut s, 3);
    assert_eq!((item[0].as_str(), answer), ("Hearthstone", None));
    assert_eq!(hover(&mut s, 4), name(4));
    assert_eq!(hover(&mut s, 5), (vec![], None));
    assert_eq!(hover(&mut s, 6).1, Some(1));
    assert_eq!(hover(&mut s, 7), name(7));

    // The cooldown line sits above the description, and stays in the brief tooltip.
    let now: f64 = s.eval("return GetTime()").unwrap();
    s.set_action_state(
        2,
        Some(ActionState {
            cooldown: Some(((now * 1000.0) as i64 - 10_000, 60_000, true)),
            ..Default::default()
        }),
    );
    let (full, answer) = hover(&mut s, 2);
    assert_eq!(answer, Some(1));
    assert!(
        full[full.len() - 2].starts_with("Cooldown remaining: "),
        "{full:?}"
    );
    assert!(full[full.len() - 1].starts_with("Hurls"), "{full:?}");
    s.run("SetCVar('UberTooltips', '0')").unwrap();
    let (brief, answer) = hover(&mut s, 2);
    assert_eq!((brief.len(), answer), (2, Some(1)), "{brief:?}");
    assert_eq!(brief[0], "Fireball");
    assert!(brief[1].starts_with("Cooldown remaining: "), "{brief:?}");
    assert!(s.take_errors().is_empty(), "{:?}", s.take_errors());
}

/// The tooltip's left-column texts in order.
fn left_lines(s: &mut UiScript) -> Vec<String> {
    let n: i64 = s.eval("return TT:NumLines()").unwrap();
    (1..=n)
        .map(|i| {
            s.eval::<String>(&format!(
                "return getglobal('TTTextLeft{i}'):GetText() or ''"
            ))
            .unwrap()
        })
        .collect()
}

/// One trainer service fixture with an explicit tooltip subject.
fn trainer_service(spell_id: u32, name: &str, tooltip: TrainerTooltip) -> TrainerService {
    TrainerService {
        spell_id,
        tooltip,
        name: Some(name.into()),
        texture: Some("Interface\\Icons\\Temp".into()),
        category: TrainerServiceCategory::Available,
        group_key: 26,
        group_name: "Arms".into(),
        ..Default::default()
    }
}

/// `SetTrainerService` renders no line of its own: it routes to the item or spell builder the app
/// picked (`altCaster` drops the reagents), and its index is a record, so row 1 is a header.
#[test]
fn set_trainer_service_selects_the_builder_and_never_renders_its_own_line() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_item_template(
        2847,
        ItemTemplateView {
            name: "Copper Shortsword".into(),
            quality: 1,
            class: 2,
            subclass: 7,
            // The app resolves the type cell's word from ItemSubClass.dbc; a view without one
            // prints no type cell.
            sub_class_display: Some("Sword".into()),
            ..Default::default()
        },
    );
    let heroic_strike = SpellTooltipView {
        name: "Heroic Strike".into(),
        cost: Some("15 Rage".into()),
        reagents: Some("Reagents: Linen Cloth".into()),
        description: "A strong attack.".into(),
        ..Default::default()
    };
    s.set_spell_tooltip(200, heroic_strike.clone());
    // altCaster is the builder's unit selector, which reads the pet's view.
    s.set_pet_spell_tooltip(200, heroic_strike);
    s.set_trainer(Some(TrainerState {
        services: vec![
            trainer_service(2756, "Copper Shortsword", TrainerTooltip::Item(2847)),
            trainer_service(
                100,
                "Heroic Strike",
                TrainerTooltip::Spell {
                    spell_id: 200,
                    alt_caster: false,
                },
            ),
            trainer_service(
                101,
                "Train Growl",
                TrainerTooltip::Spell {
                    spell_id: 200,
                    alt_caster: true,
                },
            ),
        ],
        ..Default::default()
    }));

    s.run(
        r#"
        local a = CreateFrame("Button", "AB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "TT")

        -- Row 1 is the "Arms" header: it raises (`0x62e900`), not a shifted hit onto a service.
        TT:SetOwner(a, "ANCHOR_RIGHT")
        local ok, err = pcall(TT.SetTrainerService, TT, 1)
        assert(not ok and string.find(tostring(err), "Invalid trainer service", 1, true), tostring(err))
        assert(TT:NumLines() == 0, "a header row renders nothing")

        -- Row 2: the recipe -> the ITEM builder, full item tooltip (not the spell's name).
        TT:SetOwner(a, "ANCHOR_RIGHT")
        TT:SetTrainerService(2)
        assert(TTTextLeft1:GetText() == "Copper Shortsword", "the item arm renders the item")
        assert(TT:NumLines() > 1, "the ITEM builder, not a one-line stub")
    "#,
    )
    .unwrap();

    // Row 3: the class-trainer service goes to the spell builder on the taught spell.
    s.run(
        r#"
        TT:SetOwner(AB1, "ANCHOR_RIGHT")
        TT:SetTrainerService(3)
    "#,
    )
    .unwrap();
    let texts = left_lines(&mut s);
    assert_eq!(
        texts[0], "Heroic Strike",
        "the spell arm hops to the taught"
    );
    assert!(
        texts.iter().any(|t| t == "Reagents: Linen Cloth"),
        "altCaster clear -> the reagents block renders: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "A strong attack."),
        "the gold description is part of the shared builder's law: {texts:?}"
    );

    // Row 4: the same view with altCaster set loses only the reagents block.
    s.run(
        r#"
        TT:SetOwner(AB1, "ANCHOR_RIGHT")
        TT:SetTrainerService(4)
    "#,
    )
    .unwrap();
    let texts = left_lines(&mut s);
    assert!(
        !texts.iter().any(|t| t == "Reagents: Linen Cloth"),
        "altCaster gates the reagents block: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "A strong attack."),
        "and gates ONLY that block: {texts:?}"
    );
    assert!(s.take_errors().is_empty());
}

/// `SetTrainerService`'s index passes `lua_isnumber` (`0x62e935`), so a numeric string is its
/// number, as Lua converts it, then `_ftol2` (`0x62e94d`) less one against the records; a string
/// used to raise as no number.
#[test]
fn the_trainer_service_index_takes_12340s_read() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_item_template(
        2847,
        ItemTemplateView {
            name: "Copper Shortsword".into(),
            quality: 1,
            ..Default::default()
        },
    );
    s.set_trainer(Some(TrainerState {
        services: vec![trainer_service(
            2756,
            "Copper Shortsword",
            TrainerTooltip::Item(2847),
        )],
        ..Default::default()
    }));
    s.run(
        r#"
        local a = CreateFrame("Button", "AB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "TT")
        for _, index in ipairs({ 2, 2.9, "2", "0x2", " 2 " }) do
            TT:SetOwner(a, "ANCHOR_RIGHT")
            TT:SetTrainerService(index)
            assert(TTTextLeft1:GetText() == "Copper Shortsword", tostring(index))
        end
        for _, index in ipairs({ 2 ^ 32 + 2, 0 / 0, "x", {} }) do
            TT:SetOwner(a, "ANCHOR_RIGHT")
            local ok, err = pcall(TT.SetTrainerService, TT, index)
            assert(not ok and string.find(tostring(err), "Invalid trainer service", 1, true), tostring(index))
        end
    "#,
    )
    .unwrap();
    assert!(s.take_errors().is_empty());
}

/// `SetTradeSkillItem` is a selector like `SetTrainerService` (`0x62eae0`): an enchant hovers its
/// own spell, a rod recipe the rod's item.
#[test]
fn set_trade_skill_item_selects_the_spell_or_the_product() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_item_template(
        6218,
        ItemTemplateView {
            name: "Runed Copper Rod".into(),
            quality: 1,
            ..Default::default()
        },
    );
    s.set_spell_tooltip(
        7420,
        SpellTooltipView {
            name: "Enchant Bracer - Minor Health".into(),
            cast_time: Some("Instant cast".into()),
            description: "Permanently enchant bracers.".into(),
            ..Default::default()
        },
    );
    let mut book = enchant_book(&[(7420, "Enchant Bracer - Minor Health")]);
    let mut rod = book.recipes[0].clone();
    rod.spell_id = 7421;
    rod.name = "Runed Copper Rod".into();
    rod.creates_item = true;
    rod.product_item = 6218;
    rod.group = Some(TradeSkillGroup::SubClass {
        class: 7,
        subclass: 12,
        name: Some("Enchanting".into()),
    });
    book.recipes.push(rod);
    book.recipes[0].description = Some("the row's own description".into());
    s.set_trade_skill(Some(book));

    // [1] the verb header, [2] the enchant, [3] the rod's header, [4] the rod.
    s.run(
        r#"
        local a = CreateFrame("Button", "AB2"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "TT")
        TT:SetOwner(a, "ANCHOR_RIGHT")
        TT:SetTradeSkillItem(2)
    "#,
    )
    .unwrap();
    let texts = left_lines(&mut s);
    assert_eq!(texts[0], "Enchant Bracer - Minor Health");
    assert!(
        texts.iter().any(|t| t == "Instant cast"),
        "the shared spell builder: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t == "the row's own description"),
        "the spell's tooltip, not the row's description: {texts:?}"
    );

    s.run(
        r#"
        TT:SetOwner(AB2, "ANCHOR_RIGHT")
        TT:SetTradeSkillItem(4)
    "#,
    )
    .unwrap();
    let texts = left_lines(&mut s);
    assert_eq!(
        texts[0], "Runed Copper Rod",
        "a CREATE_ITEM recipe hovers the item"
    );
    assert!(s.take_errors().is_empty());
}

/// `GetRewardSpell()` (`0x58d670`) and `GetQuestLogRewardSpell()` (`0x5e4d10`) answer `texture,
/// name, isTradeskillSpell, isSpellLearned`, four nils when the quest teaches nothing, the link
/// verbs a spell link or nil, and `SetQuestRewardSpell()` and `SetQuestLogRewardSpell()` render
/// that spell.
#[test]
fn quest_reward_spell_getters_and_hovers() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_spell_tooltip(133, fireball());
    s.run(
        r#"
        local a = CreateFrame("Button", "Q1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = CreateFrame("GameTooltip", "TT")
        "#,
    )
    .unwrap();

    s.set_quest(Some(QuestState::default()));
    assert_eq!(
        s.arity("GetRewardSpell()").unwrap(),
        4,
        "four values on the empty path"
    );
    assert!(s
        .eval::<bool>(
            "local t, n, ts, l = GetRewardSpell() \
             return t == nil and n == nil and ts == nil and l == nil and GetQuestSpellLink() == nil"
        )
        .unwrap());
    s.run(r#"TT:SetOwner(Q1, "ANCHOR_RIGHT"); TT:SetQuestRewardSpell()"#)
        .unwrap();
    assert_eq!(s.eval::<i64>("return TT:NumLines()").unwrap(), 0);

    let reward = QuestRewardSpell {
        spell_id: 133,
        name: Some("Fireball".into()),
        texture: Some("Interface\\Icons\\Spell_Fire_FlameBolt".into()),
        tradeskill: false,
        learned: true,
    };
    s.set_quest(Some(QuestState {
        panel: QuestPanel::Reward,
        reward_spell: Some(reward.clone()),
        ..QuestState::default()
    }));
    assert_eq!(
        s.eval::<(String, String, Option<i64>, Option<i64>)>("return GetRewardSpell()")
            .unwrap(),
        (
            "Interface\\Icons\\Spell_Fire_FlameBolt".to_string(),
            "Fireball".to_string(),
            None,
            Some(1)
        )
    );
    assert_eq!(
        s.eval::<String>("return GetQuestSpellLink()").unwrap(),
        "|cff71d5ff|Hspell:133|h[Fireball]|h|r"
    );
    s.run(r#"TT:SetOwner(Q1, "ANCHOR_RIGHT"); TT:SetQuestRewardSpell()"#)
        .unwrap();
    s.resolve();
    assert_eq!(
        s.eval::<String>("return TTTextLeft1:GetText()").unwrap(),
        "Fireball"
    );

    s.seed_quest_log(QuestLogState {
        entries: vec![QuestLogEntryView {
            quest_id: 7,
            detail: Some(QuestLogDetail {
                reward_spell: Some(reward),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    });
    // The detail hangs on the row, so both readers go through the selection.
    s.run("SelectQuestLogEntry(1)").unwrap();
    assert_eq!(
        s.eval::<(String, String, Option<i64>, Option<i64>)>("return GetQuestLogRewardSpell()")
            .unwrap()
            .1,
        "Fireball"
    );
    assert_eq!(
        s.eval::<String>("return GetQuestLogSpellLink()").unwrap(),
        "|cff71d5ff|Hspell:133|h[Fireball]|h|r"
    );
    s.run(r#"TT:SetOwner(Q1, "ANCHOR_RIGHT"); TT:SetQuestLogRewardSpell()"#)
        .unwrap();
    s.resolve();
    assert_eq!(
        s.eval::<String>("return TTTextLeft1:GetText()").unwrap(),
        "Fireball"
    );
    assert!(s.errors().is_empty(), "script errors: {:?}", s.errors());
}

/// An enchanting book of enchants, each hovering its own spell; the first is display row 2.
fn enchant_book(recipes: &[(u32, &str)]) -> TradeSkillState {
    TradeSkillState {
        line: 333,
        line_name: "Enchanting".into(),
        alt_verb: "Enchant".into(),
        rank: 1,
        max_rank: 75,
        list_link: None,
        recipes: recipes
            .iter()
            .map(|&(spell_id, name)| TradeSkillRecipe {
                spell_id,
                name: name.into(),
                difficulty: TradeSkillDifficulty::Optimal,
                num_available: 1,
                trivial_high: 0,
                group: Some(TradeSkillGroup::Verb),
                item_level: 0,
                inv_slots: 1,
                creates_item: false,
                product_item: 0,
                required_level: None,
                icon: None,
                min_made: 1,
                max_made: 1,
                cooldown_end: None,
                cooldown_on_hold: false,
                description: None,
                search_text: Vec::new(),
                reagents: vec![],
                tools: vec![],
            })
            .collect(),
    }
}

/// Firebolt (3110) on a pet-bar slot.
fn firebolt_slot() -> PetActionView {
    PetActionView {
        name: Some("Firebolt".into()),
        spell_id: Some(3110),
        ..Default::default()
    }
}

fn firebolt() -> SpellTooltipView {
    SpellTooltipView {
        name: "Firebolt".into(),
        rank: Some("Rank 1".into()),
        cost: Some("10 Mana".into()),
        range: Some("30 yd range".into()),
        cast_time: Some("1 sec cast".into()),
        description: "Deals 7 to 10 Fire damage to a target.".into(),
        ..Default::default()
    }
}

/// The builder's unit selector picks the view built against the pet: `SetPetAction` passes it,
/// `SetAction` on a pet-action slot, `SetSpell` on the pet book and a pet-learn
/// `SetTrainerService`; the player's book, a class service and a recipe pass 0.
#[test]
fn the_unit_selector_setters_read_the_pet_view() {
    crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
        let mut s = script();
        s.set_screen_size(800.0, 600.0);
        let view = |description: &str| SpellTooltipView {
            name: "Sacrifice".into(),
            description: description.into(),
            ..Default::default()
        };
        s.set_spell_tooltip(7812, view("absorb 305 damage"));
        s.set_pet_spell_tooltip(7812, view("absorb 318 damage"));
        let mut pets_v = crate::script::live::lend_pets(
            true,
            true,
            true,
            vec![
                PetActionView {
                    name: Some("Sacrifice".into()),
                    spell_id: Some(7812),
                    ..Default::default()
                },
                PetActionView {
                    name: Some("PET_MODE_PASSIVE".into()),
                    is_token: true,
                    ..Default::default()
                },
            ],
        );
        crate::script::live::lending(&mut pets_v, || {
            let slot = SpellSlotView {
                spell_id: 7812,
                name: "Sacrifice".into(),
                ..Default::default()
            };
            let _book = s.set_pet_book(PetBookState {
                unlisted: Vec::new(),
                token: Some("DEMON".into()),
                slots: vec![slot.clone()],
            });
            s.set_spellbook(SpellBookState {
                tabs: Vec::new(),
                slots: vec![slot],
                ..Default::default()
            });
            let service = |alt_caster| {
                trainer_service(
                    100,
                    "Sacrifice",
                    TrainerTooltip::Spell {
                        spell_id: 7812,
                        alt_caster,
                    },
                )
            };
            s.set_trainer(Some(TrainerState {
                services: vec![service(true), service(false)],
                ..Default::default()
            }));
            s.set_trade_skill(Some(enchant_book(&[(7812, "Sacrifice")])));
            // The pet bar paged onto the main bar: slot 121 holds the pet bar's first action.
            s.set_action(
                121,
                Some(ActionSlot {
                    kind: 0x10,
                    action: 0,
                    pet_spell: Some(7812),
                    ..Default::default()
                }),
            );
            s.set_action(
                122,
                Some(ActionSlot {
                    kind: 0x10,
                    action: 1,
                    ..Default::default()
                }),
            );
            s.run(
        r#"
        local a = CreateFrame("Button", "PB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "TT")
        local function desc(set)
            TT:SetOwner(PB1, "ANCHOR_RIGHT"); set(); return TTTextLeft2:GetText()
        end
        PET_BAR = desc(function() TT:SetPetAction(1) end)
        PET_SLOT = desc(function() TT:SetAction(121) end)
        PET_MODE_PASSIVE = "Passive"
        TT:SetOwner(PB1, "ANCHOR_RIGHT"); TT:SetAction(122)
        MODE_SLOT = TTTextLeft1:GetText() .. "/" .. TT:NumLines()
        PET_BOOK = desc(function() TT:SetSpell(1, "pet") end)
        BOOK = desc(function() TT:SetSpell(1, "spell") end)
        -- Row 1 is the group header.
        PET_SERVICE = desc(function() TT:SetTrainerService(2) end)
        SERVICE = desc(function() TT:SetTrainerService(3) end)
        CRAFT = desc(function() TT:SetTradeSkillItem(2) end)
    "#,
    )
    .unwrap();
            let got = |name: &str| s.eval::<String>(&format!("return {name}")).unwrap();
            assert_eq!(got("PET_BAR"), "absorb 318 damage");
            assert_eq!(got("PET_SLOT"), "absorb 318 damage");
            assert_eq!(
                got("MODE_SLOT"),
                "Passive/1",
                "a mode slot shows its text alone"
            );
            assert_eq!(got("PET_BOOK"), "absorb 318 damage");
            assert_eq!(got("PET_SERVICE"), "absorb 318 damage");
            assert_eq!(got("BOOK"), "absorb 305 damage");
            assert_eq!(got("SERVICE"), "absorb 305 damage");
            assert_eq!(got("CRAFT"), "absorb 305 damage");
            assert!(s.take_errors().is_empty());
        });
    });
}

/// The unit selector reads the pet's view alone: with only the player's view of the id, the pet
/// bar's hover is the slot's name.
#[test]
fn the_pet_selector_never_reads_the_players_view() {
    crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
        let mut s = script();
        s.set_screen_size(800.0, 600.0);
        let mut pets_v = crate::script::live::lend_pets(true, true, true, vec![firebolt_slot()]);
        crate::script::live::lending(&mut pets_v, || {
            s.set_spell_tooltip(3110, firebolt());
            let hover = r#"
        local a = PB1 or CreateFrame("Button", "PB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local tt = TT or CreateFrame("GameTooltip", "TT")
        TT:SetOwner(PB1, "ANCHOR_RIGHT")
        TT:SetPetAction(1)
    "#;
            s.run(hover).unwrap();
            assert_eq!(left_lines(&mut s), vec!["Firebolt"]);
            s.set_pet_spell_tooltip(3110, firebolt());
            s.run(hover).unwrap();
            assert_eq!(
                left_lines(&mut s),
                vec![
                    "Firebolt",
                    "10 Mana",
                    "1 sec cast",
                    "Deals 7 to 10 Fire damage to a target."
                ]
            );
            assert!(s.take_errors().is_empty());
        });
    });
}

/// A recipe's spell hover has no fallback name, so its miss is a hidden plate; with the views
/// there, the same hovers show them.
#[test]
fn a_hidden_miss_shows_nothing_and_a_view_fills_the_next_hover() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_trade_skill(Some(enchant_book(&[(17253, "Bite")])));
    let hover = r#"
        local a = CI or CreateFrame("Button", "CI"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        local _ = TT or CreateFrame("GameTooltip", "TT")
        local _ = REF or CreateFrame("GameTooltip", "REF")
        TT:SetOwner(CI, "ANCHOR_RIGHT")
        TT:SetTradeSkillItem(2)
        REF:SetOwner(CI, "ANCHOR_PRESERVE")
        REF:SetHyperlink("|cffffd000|Henchant:20034|h[Enchant Weapon - Crusader]|h|r")
    "#;
    s.run(hover).unwrap();
    assert_eq!(s.eval::<i64>("return TT:NumLines()").unwrap(), 0);
    assert!(!s.eval::<bool>("return TT:IsShown() == 1").unwrap());
    assert_eq!(
        s.eval::<String>("return REFTextLeft1:GetText()").unwrap(),
        "Enchant Weapon - Crusader"
    );
    assert_eq!(s.eval::<i64>("return REF:NumLines()").unwrap(), 1);

    s.set_spell_tooltip(
        17253,
        SpellTooltipView {
            name: "Bite".into(),
            description: "Bite the enemy.".into(),
            ..Default::default()
        },
    );
    s.set_spell_tooltip(
        20034,
        SpellTooltipView {
            name: "Enchant Weapon - Crusader".into(),
            cast_time: Some("5 sec cast".into()),
            description: "Permanently enchant a melee weapon.".into(),
            ..Default::default()
        },
    );
    s.run(hover).unwrap();
    assert!(s.eval::<bool>("return TT:IsShown() == 1").unwrap());
    assert_eq!(
        s.eval::<(String, String)>("return TTTextLeft1:GetText(), TTTextLeft2:GetText()")
            .unwrap(),
        ("Bite".to_string(), "Bite the enemy.".to_string())
    );
    assert_eq!(
        s.eval::<(i64, String)>("return REF:NumLines(), REFTextLeft3:GetText()")
            .unwrap(),
        (3, "Permanently enchant a melee weapon.".to_string())
    );
    assert!(s.take_errors().is_empty());
}

/// What Lua wrote after the miss is kept: a line rewritten in place, by `AppendText` or a cell's
/// `SetTextColor`, or new content that reads the same as the miss's line.
#[test]
fn a_line_rewritten_in_place_ends_the_wait() {
    crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
        let mut s = script();
        s.set_screen_size(800.0, 600.0);
        let mut pets_v = crate::script::live::lend_pets(true, true, true, vec![firebolt_slot()]);
        crate::script::live::lending(&mut pets_v, || {
            s.run(
        r#"
        local a = CreateFrame("Button", "PB1"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "APP")
        CreateFrame("GameTooltip", "COL")
        APP:SetOwner(PB1, "ANCHOR_RIGHT")
        APP:SetPetAction(1)
        APP:AppendText(" (Pet)")
        COL:SetOwner(PB1, "ANCHOR_RIGHT")
        COL:SetPetAction(1)
        COLTextLeft1:SetTextColor(1, 0, 0)
        CreateFrame("GameTooltip", "SAM")
        SAM:SetOwner(PB1, "ANCHOR_RIGHT")
        SAM:SetPetAction(1)
        SAM:SetOwner(PB1, "ANCHOR_RIGHT")
        SAM:SetText("Firebolt", 1, 1, 1)
    "#,
    )
    .unwrap();
            s.set_pet_spell_tooltip(3110, firebolt());
            assert_eq!(
                s.eval::<(i64, String)>("return APP:NumLines(), APPTextLeft1:GetText()")
                    .unwrap(),
                (1, "Firebolt (Pet)".to_string())
            );
            assert_eq!(
                s.eval::<(i64, f32, f32)>(
                    "local r, g = COLTextLeft1:GetTextColor(); return COL:NumLines(), r, g"
                )
                .unwrap(),
                (1, 1.0, 0.0)
            );
            assert_eq!(s.eval::<i64>("return SAM:NumLines()").unwrap(), 1);
            assert!(s.take_errors().is_empty());
        });
    });
}

/// Find Minerals as the book feeds it.
fn find_minerals() -> TrackingSpell {
    TrackingSpell {
        spell_id: 2580,
        name: "Find Minerals".into(),
        icon: Some(r"Interface\Icons\Spell_Nature_Earthquake".into()),
        active_icon: None,
    }
}

/// Each line of `TT` as `left|right|colour`, red or white.
fn cells(s: &mut UiScript) -> Vec<String> {
    let text: String = s
        .eval(
            r#"local out = {}
            for i = 1, TT:NumLines() do
                local l = getglobal("TTTextLeft" .. i)
                local r = getglobal("TTTextRight" .. i)
                local _, g = l:GetTextColor()
                out[i] = l:GetText() .. "|" .. (r:IsShown() and r:GetText() or "")
                    .. "|" .. (g < 0.5 and "red" or "white")
            end
            return table.concat(out, "\n")"#,
        )
        .unwrap();
    text.lines().map(str::to_string).collect()
}

/// The totem, item, form, reputation, level and reagent lines in the builder's order and colours
/// (`0x624646`-`0x624feb`): a pet view drops the totems and reagents, and the brief tooltip every
/// met requirement and the level.
#[test]
fn totem_reputation_and_level_lines_render_in_law_order() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_cvars([("UberTooltips", "1")]);
    let view = SpellTooltipView {
        name: "Totem".into(),
        cast_time: Some("Instant".into()),
        totems: Some("Tools: Fire Totem".into()),
        totems_met: true,
        requires_item: Some("Requires Staves".into()),
        item_met: true,
        requires_form: Some("Requires Bear Form".into()),
        form_met: true,
        reputation: Some("Requires Orgrimmar - Honored".into()),
        reputation_met: false,
        min_level: Some("Requires Level 40".into()),
        reagents: Some("Reagents: Ankh".into()),
        reagents_met: true,
        ..Default::default()
    };
    s.set_spell_tooltip(3599, view.clone());
    s.set_pet_spell_tooltip(3599, view);
    s.set_action(
        24,
        Some(ActionSlot {
            kind: 0x00,
            action: 3599,
            ..Default::default()
        }),
    );
    let service = |alt_caster| TrainerTooltip::Spell {
        spell_id: 3599,
        alt_caster,
    };
    s.set_trainer(Some(TrainerState {
        services: vec![
            trainer_service(100, "Totem", service(false)),
            trainer_service(101, "Totem", service(true)),
        ],
        ..Default::default()
    }));
    let mut hover = |setter: &str| {
        s.run(&format!(
            "local a = AB or CreateFrame('Button', 'AB') a:SetPoint('CENTER', 0, 0)
             local tt = TT or CreateFrame('GameTooltip', 'TT')
             tt:SetOwner(a, 'ANCHOR_RIGHT') tt:{setter}"
        ))
        .unwrap();
        cells(&mut s)
    };
    assert_eq!(
        hover("SetAction(24)")[1..],
        [
            "Instant||white",
            "Tools: Fire Totem||white",
            "Requires Staves||white",
            "Requires Bear Form||white",
            "Requires Orgrimmar - Honored||red",
            "Requires Level 40||red",
            "Reagents: Ankh||white",
        ]
    );
    // Row 1 is the header; row 3 the pet-learn service.
    assert_eq!(
        hover("SetTrainerService(3)")[1..],
        [
            "Instant||white",
            "Requires Staves||white",
            "Requires Bear Form||white",
            "Requires Orgrimmar - Honored||red",
            "Requires Level 40||red",
        ]
    );
    s.run("SetCVar('UberTooltips', '0')").unwrap();
    let mut hover = |setter: &str| {
        s.run(&format!("TT:SetOwner(AB, 'ANCHOR_RIGHT') TT:{setter}"))
            .unwrap();
        cells(&mut s)
    };
    assert_eq!(
        hover("SetAction(24)"),
        ["Totem||white", "Requires Orgrimmar - Honored||red"],
        "brief: the met tools and reagents go, and the level"
    );
    assert!(s.take_errors().is_empty());
}

/// A dual range takes two lines (`0x6241ec`-`0x6243cf`): beside a cost the first has a space on
/// the left and the friendly line the cost; with no cost the enemy text stands on both.
#[test]
fn a_dual_range_takes_two_lines() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    let view = |cost: Option<&str>, enemy: Option<&str>, friend: Option<&str>| SpellTooltipView {
        name: "Shock".into(),
        cost: cost.map(Into::into),
        range: enemy.map(Into::into),
        friendly_range: friend.map(Into::into),
        dual_range: true,
        ..Default::default()
    };
    let cases = [
        view(Some("9 Mana"), Some("Enemy: 20"), Some("Friendly: 40")),
        view(None, Some("Enemy: 20"), Some("Friendly: 40")),
        view(Some("9 Mana"), None, Some("Friendly: 40")),
        view(None, None, Some("Friendly: 40")),
    ];
    for (id, v) in (1..).zip(cases) {
        s.set_spell_tooltip(id, v);
    }
    let want: [&[&str]; 4] = [
        &[" |Enemy: 20|white", "9 Mana|Friendly: 40|white"],
        &["Enemy: 20||white", "Enemy: 20|Friendly: 40|white"],
        &[" ||white", "9 Mana|Friendly: 40|white"],
        &["Friendly: 40||white"],
    ];
    for (id, want) in (1..).zip(want) {
        s.run(&format!(
            "local a = AB or CreateFrame('Button', 'AB') a:SetPoint('CENTER', 0, 0)
             local tt = TT or CreateFrame('GameTooltip', 'TT')
             tt:SetOwner(a, 'ANCHOR_RIGHT') tt:SetHyperlink('spell:{id}')"
        ))
        .unwrap();
        assert_eq!(cells(&mut s)[1..], *want, "case {id}");
    }
    assert!(s.take_errors().is_empty());
}

/// The item requirement wraps (`0x624ad4`); the form, reputation and tools lines do not.
#[test]
fn only_the_item_requirement_wraps() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_spell_tooltip(
        1,
        SpellTooltipView {
            name: "Strike".into(),
            totems: Some("tools".into()),
            requires_item: Some("item".into()),
            requires_form: Some("form".into()),
            reputation: Some("reputation".into()),
            ..Default::default()
        },
    );
    s.run(
        "local a = CreateFrame('Button', 'AB') a:SetPoint('CENTER', 0, 0)
         TT = CreateFrame('GameTooltip', 'TT') TT:SetOwner(a, 'ANCHOR_RIGHT')
         TT:SetHyperlink('spell:1')",
    )
    .unwrap();
    let wrapped: Vec<String> = s
        .fontstrings_needing_measure()
        .into_iter()
        .filter(|r| r.wrap_width.is_some())
        .map(|r| r.text.to_string())
        .collect();
    assert_eq!(wrapped, ["item"]);
}
