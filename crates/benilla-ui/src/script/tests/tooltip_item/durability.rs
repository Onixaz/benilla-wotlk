//! The durability line: only an item object, or a block with a maximum above 0, has one
//! (`0x62a9df`-`0x62aa2e`).

use super::{lines_of, script};
use crate::script::live::TestView;
use crate::script::*;

/// A chest piece of maximum 40.
const VEST: u32 = 4001;
const LINK: &str = "|cff1eff00|Hitem:4001:0:0:0:0:0:0:0:0|h[Vest]|h|r";
const RED: [f32; 4] = [1.0, 32.0 / 255.0, 32.0 / 255.0, 1.0];

fn rig() -> UiScript {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_item_template(
        VEST,
        ItemTemplateView {
            name: "Vest".into(),
            quality: 2,
            class: 4,
            inventory_type: 5,
            max_durability: 40,
            ..Default::default()
        },
    );
    s.run(
        r#"
        local a = CreateFrame("Button", "Slot"); a:SetPoint("CENTER", 0, 0); a:SetWidth(10); a:SetHeight(10)
        CreateFrame("GameTooltip", "TT")
    "#,
    )
    .unwrap();
    s
}

/// The tooltip's lines after `call` on a fresh owner.
fn hover(s: &mut UiScript, call: &str) -> Vec<(String, [f32; 4])> {
    s.run(&format!(
        "TT:Hide(); TT:SetOwner(Slot, 'ANCHOR_RIGHT'); {call}"
    ))
    .unwrap();
    assert!(s.errors().is_empty(), "script errors: {:?}", s.errors());
    let lines = lines_of(s);
    assert_eq!(lines.first().map(|l| l.0.as_str()), Some("Vest"), "{call}");
    lines
}

/// The durability line, if any.
fn durability(s: &mut UiScript, call: &str) -> Option<String> {
    hover(s, call)
        .into_iter()
        .map(|l| l.0)
        .find(|t| t.starts_with("[DURABILITY"))
}

fn held(durability: (u32, u32), flags: u32) -> ContainerSlot {
    ContainerSlot {
        count: 1,
        item_id: VEST,
        link: Some(LINK.into()),
        durability: Some(durability),
        flags,
        ..Default::default()
    }
}

fn bag(s: &mut UiScript, slot: ContainerSlot) {
    s.set_container(
        0,
        Some(ContainerState {
            num_slots: 16,
            slots: std::collections::HashMap::from([(1, slot)]),
            ..Default::default()
        }),
    );
}

/// The partner's first slot holding the vest at these numbers.
fn partner(s: &mut UiScript, slot: TradeTargetItem) {
    let mut copy = [TradeTargetItem::default(); TRADE_SLOTS];
    copy[0] = TradeTargetItem {
        item_id: VEST,
        count: 1,
        max_durability: 40,
        ..slot
    };
    s.trade_updated(copy, TradeCells::default());
}

/// A link, a vendor's row, loot, an auction row and a bare template have no item object and a
/// block with maximum 0, if any.
#[test]
fn a_source_with_no_item_object_prints_no_durability() {
    let mut s = rig();
    s.set_merchant(Some(MerchantState {
        items: vec![MerchantItem {
            item_id: VEST,
            ..Default::default()
        }],
        ..Default::default()
    }));
    s.set_loot(Some(LootState {
        rows: vec![Some(LootRow {
            item_id: VEST,
            quantity: 1,
            ..Default::default()
        })],
        ..Default::default()
    }));
    let mut auction = AuctionState::default();
    auction.lists[0].rows = vec![AuctionItemRow {
        item_id: VEST,
        ..Default::default()
    }];
    s.set_auction(Some(auction));
    for call in [
        &format!("TT:SetHyperlink('{LINK}')"),
        "TT:SetMerchantItem(1)",
        "TT:SetLootItem(1)",
        "TT:SetAuctionItem('list', 1)",
        "SetItemByIdForTest(TT, 4001)",
    ] {
        assert_eq!(durability(&mut s, call), None, "{call}");
    }
}

/// `SetInboxItem` copies the attachment's numbers into its block (`0x62fb98`-`0x62fba1`), red at 0.
#[test]
fn an_inbox_item_shows_the_servers_durability() {
    let mut s = rig();
    for (current, red) in [(12, false), (0, true)] {
        s.set_mail(MailState {
            inbox: vec![MailInboxRow {
                attachments: vec![Some(MailAttachmentView {
                    item_id: VEST,
                    count: 1,
                    link: Some(LINK.into()),
                    durability: current,
                    max_durability: 40,
                    ..Default::default()
                })],
                ..Default::default()
            }],
            total: 1,
        });
        let line = hover(&mut s, "TT:SetInboxItem(1, 1)")
            .into_iter()
            .find(|l| l.0.starts_with("[DURABILITY"))
            .expect("the line");
        assert_eq!(line.0, format!("[DURABILITY {current}/40]"));
        assert_eq!(line.1 == RED, red, "{current}");
    }
}

/// `SetTradeTargetItem` fills the block's numbers (`0x62f3ab`-`0x62f3b9`), and a wrapped item
/// shows none (`0x627955`).
#[test]
fn the_partners_item_shows_the_servers_durability() {
    let mut s = rig();
    for (current, wrapped, want) in [
        (12, false, Some("[DURABILITY 12/40]")),
        (0, false, Some("[DURABILITY 0/40]")),
        (12, true, None),
    ] {
        partner(
            &mut s,
            TradeTargetItem {
                durability: current,
                wrapped,
                ..Default::default()
            },
        );
        let got = durability(&mut s, "TT:SetTradeTargetItem(1)");
        assert_eq!(got.as_deref(), want, "{current} wrapped {wrapped}");
    }
}

/// The partner's maker prints from the block (`0x62f311`-`0x62f325`); a name in flight is asked
/// for and the tooltip runs again when it lands (`0x626650`).
#[test]
fn the_partners_crafted_item_names_its_maker() {
    let mut s = rig();
    partner(
        &mut s,
        TradeTargetItem {
            creator: 0x2a,
            durability: 40,
            ..Default::default()
        },
    );
    let mut view = TestView::default();
    let made = |s: &mut UiScript| {
        lines_of(s)
            .iter()
            .any(|l| l.0.contains("[CREATED_BY Thrall]"))
    };
    crate::script::live::lending(&mut view, || {
        s.run("TT:SetOwner(Slot, 'ANCHOR_RIGHT'); TT:SetTradeTargetItem(1)")
            .unwrap();
    });
    assert!(!made(&mut s));
    assert_eq!(view.name_asks, vec![0x2a]);
    let (guid, tooltip) = view.creator_waits[0];
    assert_eq!(guid, 0x2a);
    view.player_names.insert(0x2a, "Thrall".into());
    crate::script::live::lending(&mut view, || s.item_creator_callback(tooltip));
    assert!(made(&mut s));

    // A wrapped one names no maker (`0x62cf7d`).
    partner(
        &mut s,
        TradeTargetItem {
            creator: 0x2a,
            wrapped: true,
            ..Default::default()
        },
    );
    crate::script::live::lending(&mut view, || {
        s.run("TT:Hide(); TT:SetOwner(Slot, 'ANCHOR_RIGHT'); TT:SetTradeTargetItem(1)")
            .unwrap();
    });
    assert!(!made(&mut s));
}

/// An item object keeps its line: in a bag, worn, and the copy an action slot finds, whose
/// numbers are its own; a wrapped one has none (`0x62aa05`-`0x62aa1d`).
#[test]
fn an_item_object_keeps_its_line() {
    let mut s = rig();
    bag(&mut s, held((30, 40), 0));
    let mut inv: InventorySlots = Default::default();
    inv[5] = Some(InvSlotView {
        item_id: VEST,
        durability: Some((7, 40)),
        ..Default::default()
    });
    s.set_inventory_slots(inv);
    s.set_action(
        1,
        Some(ActionSlot {
            kind: 0x80,
            action: VEST,
            ..Default::default()
        }),
    );
    for (call, want) in [
        ("TT:SetBagItem(0, 1)", "[DURABILITY 30/40]"),
        ("TT:SetInventoryItem('player', 5)", "[DURABILITY 7/40]"),
        // The worn copy comes before the carried one.
        ("TT:SetAction(1)", "[DURABILITY 7/40]"),
    ] {
        assert_eq!(durability(&mut s, call).as_deref(), Some(want), "{call}");
    }
    s.set_inventory_slots(Default::default());
    let got = durability(&mut s, "TT:SetAction(1)");
    assert_eq!(got.as_deref(), Some("[DURABILITY 30/40]"), "carried");

    bag(&mut s, held((30, 40), 0x8));
    assert_eq!(durability(&mut s, "TT:SetBagItem(0, 1)"), None, "wrapped");
    bag(&mut s, held((0, 0), 0));
    assert_eq!(
        durability(&mut s, "TT:SetBagItem(0, 1)"),
        None,
        "no maximum"
    );
}

/// The setters that hold an item object but render its template keep the template's line.
#[test]
fn a_setter_over_an_item_object_rendered_from_its_template_keeps_the_line() {
    let mut s = rig();
    s.set_merchant(Some(MerchantState {
        buyback: vec![MerchantItem {
            item_id: VEST,
            ..Default::default()
        }],
        ..Default::default()
    }));
    let item = CursorItem {
        bag: 0,
        slot: 1,
        guid: 0,
        item_id: VEST,
        texture: None,
        link: Some(LINK.into()),
        count: None,
        quality: None,
        equip: Default::default(),
        bar_placeable: false,
    };
    {
        let mut model = s.model_mut();
        model.auction_sell_item = Some(item.clone());
        model.mail_send_items[0] = Some(item);
    }
    for call in [
        "TT:SetBuybackItem(1)",
        "TT:SetAuctionSellItem()",
        "TT:SetSendMailItem(1)",
    ] {
        let got = durability(&mut s, call);
        assert_eq!(got.as_deref(), Some("[DURABILITY 40/40]"), "{call}");
    }
}
