//! The item tooltip's spell lines (`0x62bf84`-`0x62c94b`): the cooldown a "Use:" line ends with,
//! the charges line under each spell, and a use enchant's own "Use:" line.

use std::collections::HashMap;

use super::{lines_of, script};
use crate::script::*;

const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const RED: [f32; 4] = [1.0, 32.0 / 255.0, 32.0 / 255.0, 1.0];
const GUID: u64 = 0x4000_0000_0000_0009;

/// The player's one item object and the use enchant's spell.
#[derive(Default)]
struct Held {
    charges: Option<ItemObjectCharges>,
    use_line: Option<ItemUseLine>,
    /// The charges of every carried copy together.
    carried: Option<u32>,
}

impl LiveState for Held {
    fn unit_flags(&self, _guid: u64) -> Option<u32> {
        None
    }

    fn unit_health(&self, _guid: u64) -> Option<u32> {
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

    fn item_object_charges(&self, guid: u64) -> Option<ItemObjectCharges> {
        self.charges.filter(|_| guid == GUID)
    }

    fn item_type_charges(&self, item_id: u32) -> Option<u32> {
        self.carried.filter(|_| item_id == 4000)
    }

    /// Macro 1 shows the item.
    fn macro_tooltip(&self, index: u32) -> Option<MacroTooltip> {
        (index == 1).then_some(MacroTooltip {
            show_tooltip: true,
            item: 4000,
            ..Default::default()
        })
    }

    fn item_use_line(&self, spell_id: u32, _: GlobalStrings<'_>) -> Option<ItemUseLine> {
        self.use_line.clone().filter(|_| spell_id == 54758)
    }
}

fn line(trigger: u32, index: u8, charges: i32, cooldown_ms: u32, text: &str) -> ItemSpellLine {
    ItemSpellLine {
        trigger,
        spell: 100 + u32::from(index),
        text: text.into(),
        index,
        charges,
        cooldown_ms,
    }
}

fn setup(lines: Vec<ItemSpellLine>) -> UiScript {
    let mut s = script();
    s.set_item_template(
        4000,
        ItemTemplateView {
            name: "Trinket".into(),
            quality: 3,
            spell_lines: lines,
            ..Default::default()
        },
    );
    s.run(
        r#"
        ITEM_COOLDOWN_TOTAL = "(%s Cooldown)"
        ITEM_SPELL_CHARGES_NONE = "[NO_CHARGES]"
        ENCHANT_ITEM_MIN_SKILL = "[ENCHANT_ITEM_MIN_SKILL %s %d]"
        ENCHANT_ITEM_REQ_LEVEL = "[ENCHANT_ITEM_REQ_LEVEL %d]"
        local a = CreateFrame("Button", "Slot"); a:SetPoint("CENTER", 0, 0)
        a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "TT")
    "#,
    )
    .unwrap();
    s
}

/// The bag's slot 1 holds the item object, cooling for `cooldown`.
fn bag(s: &mut UiScript, enchants: Vec<EnchantView>, cooldown: Option<(i64, u32, bool)>) {
    let slot = ContainerSlot {
        guid: GUID,
        count: 1,
        item_id: 4000,
        enchants,
        cooldown,
        ..Default::default()
    };
    s.set_container(
        0,
        Some(ContainerState {
            bag_family: 0,
            name: Some("Backpack".into()),
            num_slots: 16,
            slots: HashMap::from([(1, slot)]),
        }),
    );
}

/// The lines under the name after `hover`, the cooldown-remaining line left out.
fn hover(s: &mut UiScript, held: &mut Held, hover: &str) -> Vec<(String, [f32; 4])> {
    s.with_live(held, |s| {
        s.run(&format!("TT:SetOwner(Slot, 'ANCHOR_RIGHT'); {hover}"))
            .unwrap();
        assert!(s.errors().is_empty(), "script errors: {:?}", s.errors());
        lines_of(s)
    })
    .into_iter()
    .skip(1)
    .filter(|(t, _)| !t.starts_with("[COOLDOWN"))
    .collect()
}

const BAG: &str = "TT:SetBagItem(0, 1)";
const LINK: &str = "TT:SetHyperlink('item:4000')";
const BY_ID: &str = "SetItemByIdForTest(TT, 4000)";

fn green(t: &str) -> (String, [f32; 4]) {
    (t.into(), GREEN)
}

fn white(t: &str) -> (String, [f32; 4]) {
    (t.into(), WHITE)
}

fn object(spells: [i32; 5], left: i32) -> Held {
    Held {
        charges: Some(ItemObjectCharges {
            spells,
            left,
            first_use: Some(spells[0]),
        }),
        ..Default::default()
    }
}

#[test]
fn a_use_line_ends_with_its_cooldown() {
    let mut s = setup(vec![line(0, 0, 0, 180_000, "Zap.")]);
    assert_eq!(
        hover(&mut s, &mut Held::default(), BY_ID),
        [green("[ONUSE] Zap. (3 mn Cooldown)")]
    );
    let mut s = setup(vec![line(0, 0, 0, 0, "Zap.")]);
    assert_eq!(
        hover(&mut s, &mut Held::default(), BY_ID),
        [green("[ONUSE] Zap.")]
    );
}

/// A stacked potion: `-1` charges prints no line, and the cooldown stands.
#[test]
fn a_potion_has_a_cooldown_and_no_charges_line() {
    let mut s = setup(vec![line(0, 0, -1, 60_000, "Heals.")]);
    bag(&mut s, Vec::new(), None);
    assert_eq!(
        hover(&mut s, &mut object([-1, 0, 0, 0, 0], -1), BAG),
        [green("[ONUSE] Heals. (1 mn Cooldown)")]
    );
}

/// The template gates the line; the item object says the number, and 0 is "No charges".
#[test]
fn the_charges_line_reads_the_item_object() {
    let mut s = setup(vec![line(0, 0, -10, 0, "Zap.")]);
    bag(&mut s, Vec::new(), None);
    for (left, want) in [
        (-10, "[CHARGES 10 x]"),
        (-1, "[CHARGES 1]"),
        (0, "[NO_CHARGES]"),
    ] {
        let got = hover(&mut s, &mut object([left, 0, 0, 0, 0], left), BAG);
        assert_eq!(got, [green("[ONUSE] Zap."), white(want)], "{left}");
    }
    // With no object the template's number prints, and a link prints no line.
    assert_eq!(
        hover(&mut s, &mut Held::default(), BY_ID),
        [green("[ONUSE] Zap."), white("[CHARGES 10 x]")]
    );
    assert_eq!(
        hover(&mut s, &mut Held::default(), LINK),
        [green("[ONUSE] Zap.")]
    );
}

/// Each spell has its own line: one of two charged, and an object read by template slot.
#[test]
fn each_spells_charges_follow_its_own_line() {
    let mut s = setup(vec![
        line(0, 0, 0, 0, "First."),
        line(0, 1, 5, 0, "Second."),
        line(1, 2, -1, 0, "Third."),
    ]);
    bag(&mut s, Vec::new(), None);
    assert_eq!(
        hover(&mut s, &mut object([7, 3, 9, 0, 0], 7), BAG),
        [
            green("[ONUSE] First."),
            green("[ONUSE] Second."),
            white("[CHARGES 3 x]"),
            green("[ONEQUIP] Third."),
        ]
    );
    // While it cools the source passes a block: one number, the charges left (`0x62f659`).
    bag(&mut s, Vec::new(), Some((1, 3_600_000, true)));
    assert_eq!(
        hover(&mut s, &mut object([7, 3, 9, 0, 0], 7), BAG)[2],
        white("[CHARGES 7 x]")
    );
}

#[test]
fn triggers_3_to_5_print_their_text_alone() {
    let mut s = setup(vec![
        line(3, 0, 0, 0, "Three."),
        line(4, 1, 0, 0, "Four."),
        line(5, 2, 0, 0, "Five."),
    ]);
    assert_eq!(
        hover(&mut s, &mut Held::default(), BY_ID),
        [green("Three."), green("Four."), green("Five.")]
    );
}

fn tinker(slot: u8, charges: u32) -> EnchantView {
    EnchantView {
        slot,
        id: 3604,
        name: "Hyperspeed Accelerators".into(),
        use_spell: 54758,
        use_line: true,
        charges,
        requirement: Some(EnchantRequirementView {
            skill: 202,
            skill_rank: 400,
            skill_name: Some("Engineering".into()),
            min_level: 70,
        }),
        ..Default::default()
    }
}

/// The enchant prints no name line but its spell's "Use:" line after the template's, green or red
/// with what is short under it; of two, the later slot's is kept.
#[test]
fn a_use_enchant_prints_a_use_line_in_place_of_its_name() {
    let mut s = setup(vec![line(1, 0, 0, 0, "Worn.")]);
    let mut held = Held {
        use_line: Some(ItemUseLine {
            text: "Haste.".into(),
            cooldown_ms: 60_000,
        }),
        ..Default::default()
    };
    let mut first = tinker(0, 0);
    first.use_spell = 1;
    bag(&mut s, vec![first, tinker(1, 0)], None);

    let mut req = PlayerReqState {
        level: 80,
        ..Default::default()
    };
    req.skills.insert(202, 450);
    s.set_player_req_state(req.clone());
    assert_eq!(
        hover(&mut s, &mut held, BAG),
        [
            green("[ONEQUIP] Worn."),
            green("[ONUSE] Haste. (1 mn Cooldown)")
        ]
    );

    req.skills.insert(202, 300);
    req.level = 60;
    s.set_player_req_state(req);
    assert_eq!(
        hover(&mut s, &mut held, BAG)[1..],
        [
            ("[ONUSE] Haste. (1 mn Cooldown)".into(), RED),
            ("[ENCHANT_ITEM_MIN_SKILL Engineering 400]".into(), RED),
            ("[ENCHANT_ITEM_REQ_LEVEL 70]".into(), RED),
        ]
    );

    // Its own charges ride the line.
    bag(&mut s, vec![tinker(0, -3i32 as u32)], None);
    assert_eq!(
        hover(&mut s, &mut held, BAG)[1].0,
        "[ONUSE] Haste. (1 mn Cooldown) ([CHARGES 3 x])"
    );
}

/// A block source prints its one number, here the trade partner's slot off the wire.
#[test]
fn a_blocks_charges_print_in_place_of_the_templates() {
    let mut s = setup(vec![line(0, 0, -10, 0, "Zap.")]);
    let mut copy = [TradeTargetItem::default(); TRADE_SLOTS];
    for (charges, want) in [(-4, "[CHARGES 4 x]"), (0, "[NO_CHARGES]")] {
        copy[0] = TradeTargetItem {
            item_id: 4000,
            count: 1,
            charges,
            ..Default::default()
        };
        s.trade_updated(copy, TradeCells::default());
        let got = hover(&mut s, &mut Held::default(), "TT:SetTradeTargetItem(1)");
        assert_eq!(got, [green("[ONUSE] Zap."), white(want)]);
    }
}

/// An item slot prints the found copy's charges (`0x631269`), an item macro those of every copy
/// (`0x630e74`).
#[test]
fn an_item_macro_counts_the_charges_of_every_copy() {
    let mut s = setup(vec![line(0, 0, -10, 0, "Zap.")]);
    bag(&mut s, Vec::new(), None);
    s.set_macros(MacroState {
        account: vec![MacroView::default()],
        character: Vec::new(),
    });
    for (kind, action, want) in [(0x80, 4000, "[CHARGES 4 x]"), (0x40, 1, "[CHARGES 14 x]")] {
        s.set_action(
            1,
            Some(ActionSlot {
                kind,
                action,
                ..Default::default()
            }),
        );
        let mut held = object([-4, 0, 0, 0, 0], -4);
        held.carried = Some(14);
        let got = hover(&mut s, &mut held, "TT:SetAction(1)");
        assert_eq!(got, [green("[ONUSE] Zap."), white(want)], "{kind:#x}");
    }
}
