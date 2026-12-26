//! The item builder's remaining-cooldown line (`0x62ce24`-`0x62ce82`) through the four setters that
//! hand it one: the action bar's item and item macro, a bag slot and a worn item.

use std::collections::HashMap;

use super::{lines_of, script};
use crate::script::live::TestView;
use crate::script::*;

const HEARTHSTONE: u32 = 6948;
const HEARTHSTONE_SPELL: u32 = 8690;
const TRINKET: u32 = 19341;
const TRINKET_SPELL: u32 = 23725;
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

/// 12 minutes 34.9 seconds into a 30-minute cooldown at `GetTime` 1000: 17 minutes 25.1 left.
const RUNNING: Option<(i64, u32, bool)> = Some((245_100, 1_800_000, true));
const LINE: &str = "[COOLDOWN 17 mn 25 sc]";

/// A VM at `GetTime` 1000 on a held clock, with both items' templates.
fn rig() -> UiScript {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_now(1000.0);
    for (id, name, inventory_type, spell) in [
        (HEARTHSTONE, "Hearthstone", 0, HEARTHSTONE_SPELL),
        (TRINKET, "Lifegiving Gem", 12, TRINKET_SPELL),
    ] {
        s.set_item_template(
            id,
            ItemTemplateView {
                name: name.into(),
                quality: 1,
                inventory_type,
                description: "Flavor.".into(),
                item_spells: vec![ItemSpellView {
                    spell,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
    }
    s.run(
        r#"
        CreateFrame("Frame", "Owner"); CreateFrame("GameTooltip", "TT")
        TT:SetOwner(Owner, "ANCHOR_NONE")
    "#,
    )
    .unwrap();
    s
}

/// Backpack slot 1 holds `item_id` with this cooldown.
fn carry(s: &mut UiScript, item_id: u32, cooldown: Option<(i64, u32, bool)>) {
    let slot = ContainerSlot {
        item_id,
        count: 1,
        cooldown,
        ..Default::default()
    };
    s.set_container(
        0,
        Some(ContainerState {
            num_slots: 16,
            slots: HashMap::from([(1, slot)]),
            ..Default::default()
        }),
    );
}

/// Doll slot 13 holds the trinket at this durability.
fn wear(s: &mut UiScript, durability: Option<(u32, u32)>) {
    let mut inv: InventorySlots = Default::default();
    inv[13] = Some(InvSlotView {
        item_id: TRINKET,
        name: Some("Lifegiving Gem".into()),
        durability,
        ..Default::default()
    });
    s.set_inventory_slots(inv);
}

/// Action slot 1 holds `action` of `kind` with this cooldown.
fn bar(s: &mut UiScript, kind: u8, action: u32, cooldown: Option<(i64, u32, bool)>) {
    s.set_action(
        1,
        Some(ActionSlot {
            kind,
            action,
            ..Default::default()
        }),
    );
    s.set_action_state(
        1,
        Some(ActionState {
            cooldown,
            ..Default::default()
        }),
    );
}

/// `call`'s answers, nil as `None`, and the tooltip's lines.
fn hover(s: &mut UiScript, view: &mut TestView, call: &str) -> (Vec<Option<i64>>, Vec<String>) {
    crate::script::live::lending(view, || {
        s.run(&format!("A, B, C = TT:{call}")).unwrap();
    });
    let answers = ["A", "B", "C"].map(|v| s.eval(&format!("return {v}")).unwrap());
    let lines = lines_of(s);
    for (text, color) in &lines {
        assert!(!text.starts_with("[COOLDOWN") || *color == WHITE, "{text}");
    }
    assert!(s.take_errors().is_empty());
    (answers.into(), lines.into_iter().map(|(t, _)| t).collect())
}

fn texts(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|t| t.to_string()).collect()
}

/// An item slot (`0x63122b`-`0x631256`): the line above the flavor text and the answer 1 while the
/// cooldown runs, the remainder counting down between two calls, and neither once it is over or
/// while it is on hold.
#[test]
fn an_action_item_shows_its_cooldown_and_answers_one() {
    let mut s = rig();
    let mut view = TestView::default();
    carry(&mut s, HEARTHSTONE, None);
    bar(&mut s, 0x80, HEARTHSTONE, RUNNING);
    let with = |line| texts(&["Hearthstone", line, "\"Flavor.\""]);
    let without = (vec![None; 3], texts(&["Hearthstone", "\"Flavor.\""]));

    let (answers, lines) = hover(&mut s, &mut view, "SetAction(1)");
    assert_eq!((answers[0], lines), (Some(1), with(LINE)));
    s.set_now(1010.0);
    let (answers, lines) = hover(&mut s, &mut view, "SetAction(1)");
    assert_eq!(
        (answers[0], lines),
        (Some(1), with("[COOLDOWN 17 mn 15 sc]"))
    );
    s.set_now(2045.1);
    assert_eq!(hover(&mut s, &mut view, "SetAction(1)"), without);

    s.set_now(1000.0);
    for cooldown in [None, Some((245_100, 1_800_000, false))] {
        bar(&mut s, 0x80, HEARTHSTONE, cooldown);
        assert_eq!(hover(&mut s, &mut view, "SetAction(1)"), without);
    }
}

/// An item found nowhere on the player builds from its template, with no cooldown (`0x6312ba`),
/// through an item slot and an item macro alike (`0x630ecc`).
#[test]
fn an_item_the_player_does_not_hold_shows_no_cooldown() {
    let mut s = rig();
    let mut view = TestView::default();
    s.set_macros(MacroState {
        account: vec![MacroView::default()],
        character: Vec::new(),
    });
    view.macro_tooltips.insert(
        1,
        MacroTooltip {
            show_tooltip: true,
            item: HEARTHSTONE,
            ..Default::default()
        },
    );
    for (kind, action) in [(0x80, HEARTHSTONE), (0x40, 1)] {
        bar(&mut s, kind, action, RUNNING);
        assert_eq!(
            hover(&mut s, &mut view, "SetAction(1)"),
            (vec![None; 3], texts(&["Hearthstone", "\"Flavor.\""])),
            "kind {kind:#x}"
        );
    }
}

/// A `#showtooltip` macro bound to an item (`0x630d7c`-`0x630e35`): the line and the 1 of an item
/// slot, the answer 1 without a cooldown too when the macro is dynamic (`0x630ebd`).
#[test]
fn an_item_macro_shows_its_items_cooldown_and_answers_one() {
    let mut s = rig();
    carry(&mut s, HEARTHSTONE, None);
    s.set_macros(MacroState {
        account: vec![MacroView::default()],
        character: Vec::new(),
    });
    for (cooldown, dynamic, answer) in [
        (RUNNING, false, Some(1)),
        (RUNNING, true, Some(1)),
        (None, false, None),
        (None, true, Some(1)),
    ] {
        let mut view = TestView::default();
        view.macro_tooltips.insert(
            1,
            MacroTooltip {
                show_tooltip: true,
                dynamic,
                item: HEARTHSTONE,
                spell: 0,
            },
        );
        bar(&mut s, 0x40, 1, cooldown);
        let (answers, lines) = hover(&mut s, &mut view, "SetAction(1)");
        assert_eq!(answers[0], answer, "{cooldown:?} dynamic {dynamic}");
        assert_eq!(lines.contains(&LINE.to_string()), cooldown.is_some());
    }
}

/// A broken trinket is still found by the item slot, whose last search reads broken items
/// (`0x631206`), and not by the macro, whose search does not (`0x630df3`).
#[test]
fn a_broken_trinket_shows_its_cooldown_on_an_item_slot_alone() {
    let mut s = rig();
    let mut view = TestView::default();
    s.set_macros(MacroState {
        account: vec![MacroView::default()],
        character: Vec::new(),
    });
    view.macro_tooltips.insert(
        1,
        MacroTooltip {
            show_tooltip: true,
            item: TRINKET,
            ..Default::default()
        },
    );
    for (durability, by_macro) in [((0, 30), None), ((1, 30), Some(1))] {
        wear(&mut s, Some(durability));
        bar(&mut s, 0x80, TRINKET, RUNNING);
        assert_eq!(
            hover(&mut s, &mut view, "SetAction(1)").0[0],
            Some(1),
            "{durability:?}"
        );
        bar(&mut s, 0x40, 1, RUNNING);
        assert_eq!(
            hover(&mut s, &mut view, "SetAction(1)").0[0],
            by_macro,
            "{durability:?}"
        );
    }
}

/// A bag slot (`0x62f597`-`0x62f5f1`): the line and `hasCooldown` while it runs. A cooldown the
/// login brought starts before this process's clock.
#[test]
fn a_bag_item_shows_its_cooldown() {
    let mut s = rig();
    let mut view = TestView::default();
    for (cooldown, line) in [
        (RUNNING, Some(LINE)),
        (Some((-500_000, 3_600_000, true)), Some("[COOLDOWN 35 mn]")),
        (None, None),
        (Some((100_000, 900_000, true)), None),
        (Some((245_100, 1_800_000, false)), None),
    ] {
        carry(&mut s, HEARTHSTONE, cooldown);
        let (answers, lines) = hover(&mut s, &mut view, "SetBagItem(0, 1)");
        assert_eq!(answers[0], line.map(|_| 1), "{cooldown:?}");
        let want: Vec<&str> = ["Hearthstone"]
            .into_iter()
            .chain(line)
            .chain(["\"Flavor.\""])
            .collect();
        assert_eq!(lines, texts(&want), "{cooldown:?}");
    }
}

/// A worn item (`0x62e294`-`0x62e2ce`): the line and `hasCooldown` while it runs, name-only mode
/// included (`0x62ce8c` cuts below it). A compare tooltip passes no cooldown (`0x6319bf`).
#[test]
fn a_worn_item_shows_its_cooldown_but_not_in_a_compare_tooltip() {
    let mut s = rig();
    wear(&mut s, None);
    let mut idle = TestView::default();
    let mut view = TestView::default();
    view.cooldowns.insert(TRINKET_SPELL, RUNNING.unwrap());

    let (answers, lines) = hover(&mut s, &mut view, "SetInventoryItem('player', 13)");
    assert_eq!(answers, [Some(1), Some(1), Some(0)]);
    assert!(lines.contains(&LINE.to_string()), "{lines:?}");
    let (answers, lines) = hover(&mut s, &mut view, "SetInventoryItem('player', 13, 1)");
    assert_eq!(answers[1], Some(1));
    assert_eq!(lines.last().map(String::as_str), Some(LINE));

    let (answers, lines) = hover(&mut s, &mut idle, "SetInventoryItem('player', 13)");
    assert_eq!(answers, [Some(1), None, Some(0)]);
    assert!(!lines.iter().any(|l| l.starts_with("[COOLDOWN")));

    s.set_unit(
        "player",
        Some(UnitState {
            exists: true,
            ..Default::default()
        }),
    );
    let call = format!("SetHyperlinkCompareItem('item:{TRINKET}')");
    let (answers, lines) = hover(&mut s, &mut view, &call);
    assert_eq!(answers[0], Some(1));
    assert_eq!(lines[0], "[CURRENTLY_EQUIPPED]");
    assert!(!lines.iter().any(|l| l.starts_with("[COOLDOWN")));
}
