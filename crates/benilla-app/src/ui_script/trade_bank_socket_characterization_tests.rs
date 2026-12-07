//! Characterization of the trade verbs', the guild bank verbs', the purchase refund's and the
//! summon answers' timing (#1392, batch 7): in which frame each verb's packet goes out, read off
//! the `login_full` tap, and the events its call raises.

use benilla_protocol::field::{
    FIELD_ITEM_CONTAINED, FIELD_ITEM_OWNER, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
    FIELD_PLAYER_FIELD_COINAGE, FIELD_PLAYER_PACK_SLOT_1, FIELD_UNIT_FACTIONTEMPLATE,
};
use benilla_protocol::messages::{
    GuildBankList, GuildBankSend, GuildBankTab, ObjectType, PurchaseCost, RefundRecord, TradeStatus,
};
use benilla_protocol::{ObjectFields, SessionEvent};
use crossbeam_channel::Receiver;

use super::characterization_tests::{
    name_answer, npc_create, pin, player_create_with, Rig, Seen, ME, OBJECT_TYPE_PLAYER,
};
use crate::net::ClientCommand;

/// The player we trade with, a human like us.
const PARTNER: u64 = 0x0000_0000_0000_0777;
const HUMAN: (u16, u32) = (FIELD_UNIT_FACTIONTEMPLATE, 1);
/// Our purse.
const PURSE: (u16, u32) = (FIELD_PLAYER_FIELD_COINAGE, 1_000);
/// A plain item in our first backpack slot.
const CLOTH: u64 = 0x4000_0000_0000_0601;
const CLOTH_ENTRY: u32 = 40_101;
/// A guild banker beside us.
const VAULT: u64 = 0xF130_0000_0200_000A;
/// A vendor beside us.
const VENDOR: u64 = 0xF130_0000_0200_000B;

/// Run `chunk` with the `World` lent, as a script call between frames runs, and what the observer
/// saw inside it.
fn lua(rig: &mut Rig, chunk: &str) -> Vec<Seen> {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(chunk)?;
        s.eval::<Vec<String>>("local t = CHARZ_LOG or {}; CHARZ_LOG = {}; return t")
    })
    .expect("a VM")
    .expect("the chunk runs")
    .iter()
    .map(|l| Seen::parse(l))
    .collect()
}

/// A short name for each command this file's verbs send, in the order sent; the rest are dropped.
fn sent(rx: &Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::InitiateTrade { target } => Some(format!("initiate {target:#x}")),
            ClientCommand::BeginTrade => Some("begin".into()),
            ClientCommand::CancelTrade => Some("cancel".into()),
            ClientCommand::AcceptTrade { their_state } => Some(format!("accept {their_state}")),
            ClientCommand::UnacceptTrade => Some("unaccept".into()),
            ClientCommand::SetTradeGold { copper } => Some(format!("gold {copper}")),
            ClientCommand::SetTradeItem {
                trade_slot,
                bag,
                slot,
            } => Some(format!("item {trade_slot} <- {bag}/{slot}")),
            ClientCommand::ClearTradeItem { trade_slot } => Some(format!("clear {trade_slot}")),
            ClientCommand::GuildBank(send) => match send {
                GuildBankSend::QueryTab { tab, .. } => Some(format!("bank tab {tab}")),
                GuildBankSend::QueryLog { tab } => Some(format!("bank log {tab}")),
                GuildBankSend::DepositMoney { copper, .. } => {
                    Some(format!("bank deposit {copper}"))
                }
                GuildBankSend::WithdrawMoney { copper, .. } => {
                    Some(format!("bank withdraw {copper}"))
                }
                GuildBankSend::BuyTab { tab, .. } => Some(format!("bank buy {tab}")),
                _ => None,
            },
            ClientCommand::SocketGems { item, gems } => Some(format!("socket {item:#x} {gems:x?}")),
            ClientCommand::ItemRefund { item } => Some(format!("refund {item:#x}")),
            ClientCommand::SummonResponse { summoner, agree } => {
                Some(format!("summon {summoner:#x} {agree}"))
            }
            _ => None,
        })
        .collect()
}

/// The partner held beside us and named, and selected.
fn with_partner(rig: &mut Rig) {
    rig.packets(
        vec![
            player_create_with(PARTNER, &[HUMAN]),
            name_answer(PARTNER, "Grubbis"),
        ],
        2,
    );
    let world = rig.app.world_mut();
    let entity = world
        .resource::<crate::net::GuidIndex>()
        .0
        .get(&PARTNER)
        .copied();
    let mut selection = world.resource_mut::<crate::target::Selection>();
    selection.target = entity;
    selection.guid = Some(PARTNER);
}

/// The trade window open with the partner, as the ladder's accept and the server's open leave it.
fn open_window(rig: &mut Rig) {
    rig.app
        .world_mut()
        .resource_mut::<crate::ui_trade::TradeSession>()
        .begin(PARTNER);
    rig.packets(
        vec![SessionEvent::TradeStatus {
            status: TradeStatus::OpenWindow { trade_id: 1 },
        }],
        2,
    );
}

/// An item of ours in the first backpack slot, with its template.
fn cloth_in_the_pack() -> (Vec<SessionEvent>, [(u16, u32); 2]) {
    let template = SessionEvent::ItemTemplate {
        entry: CLOTH_ENTRY,
        info: Some(Box::new(crate::items::test_template("Charz Cloth"))),
    };
    let item = SessionEvent::ItemCreate {
        guid: CLOTH,
        container: false,
        fields: ObjectFields::from_pairs(&[
            (FIELD_OBJECT_ENTRY, CLOTH_ENTRY),
            (FIELD_ITEM_OWNER, ME as u32),
            (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
            (FIELD_ITEM_CONTAINED, ME as u32),
            (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
            (FIELD_ITEM_STACK_COUNT, 1),
        ])
        .into_created(ObjectType::Item),
    };
    (
        vec![template, item],
        [
            (FIELD_PLAYER_PACK_SLOT_1, CLOTH as u32),
            (FIELD_PLAYER_PACK_SLOT_1 + 1, (CLOTH >> 32) as u32),
        ],
    )
}

/// `InitiateTrade("target")` at a named player: when `CMSG_INITIATE_TRADE` goes out and when its
/// line shows.
#[test]
fn initiate_trade_sends_its_request_and_says_so() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN]) else {
        return;
    };
    with_partner(&mut rig);
    sent(&rx);
    rig.take();
    let seen = lua(&mut rig, r#"InitiateTrade("target")"#);
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    assert_eq!(pin(&seen, &["CHAT_MSG_SYSTEM"], &[]), Vec::<String>::new());
    rig.run(1);
    assert_eq!(sent(&rx), ["initiate 0x777"], "sent by the frame's drain");
    let lines: Vec<String> = pin(&rig.take(), &["CHAT_MSG_SYSTEM"], &[])
        .into_iter()
        .filter(|l| l.contains("Grubbis"))
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "the request's line, from the drain: {lines:?}"
    );
    // A second request a frame later goes out again and names the partner again.
    lua(&mut rig, r#"InitiateTrade("target")"#);
    rig.run(1);
    assert_eq!(sent(&rx), ["initiate 0x777"]);
}

/// The accept verbs with a window open: `TRADE_ACCEPT_UPDATE` in the call, and when the sends go
/// out.
#[test]
fn the_accept_verbs_signal_in_the_call_and_send() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN]) else {
        return;
    };
    with_partner(&mut rig);
    open_window(&mut rig);
    sent(&rx);
    let seen = lua(&mut rig, "AcceptTrade() CancelTradeAccept()");
    assert_eq!(
        pin(&seen, &["TRADE_ACCEPT_UPDATE"], &[]),
        ["TRADE_ACCEPT_UPDATE 1 0", "TRADE_ACCEPT_UPDATE 0 0"]
    );
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["accept 1", "unaccept"]);
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// Coins, an accept, the popup's No and Yes in one call: the order their packets reach the wire.
#[test]
fn one_calls_trade_verbs_reach_the_wire_in_an_order() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN, PURSE])
    else {
        return;
    };
    with_partner(&mut rig);
    open_window(&mut rig);
    sent(&rx);
    lua(
        &mut rig,
        "SetTradeMoney(5) AcceptTrade() CancelTrade() BeginTrade()",
    );
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(
        sent(&rx),
        ["accept 1", "gold 5", "begin", "cancel"],
        "the drain sends by kind: accepts, coins, the begin, the cancel"
    );
}

/// `CloseTrade()` with a window open: `TRADE_CLOSED` in the call, and when the cancel goes out.
#[test]
fn close_trade_closes_in_the_call_and_sends_its_cancel() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN]) else {
        return;
    };
    with_partner(&mut rig);
    open_window(&mut rig);
    sent(&rx);
    let seen = lua(&mut rig, "CloseTrade()");
    assert_eq!(pin(&seen, &["TRADE_CLOSED"], &[]), ["TRADE_CLOSED"]);
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    assert!(
        rig.app
            .world()
            .resource::<crate::ui_trade::TradeSession>()
            .is_open(),
        "the session stays open until the drain"
    );
    rig.run(1);
    let cancels = sent(&rx);
    assert!(
        !cancels.is_empty() && cancels.iter().all(|c| c == "cancel"),
        "the drain's cancel: {cancels:?}"
    );
    assert!(!rig
        .app
        .world()
        .resource::<crate::ui_trade::TradeSession>()
        .is_open());
}

/// A held item placed on our first trade slot, then picked back up: `TRADE_PLAYER_ITEM_CHANGED` in
/// the call, and when the placement and the clear go out.
#[test]
fn a_trade_slots_placement_and_clear_send() {
    let (before, pack) = cloth_in_the_pack();
    let Some((mut rig, rx)) =
        Rig::login_tapped(before, &[OBJECT_TYPE_PLAYER, HUMAN, pack[0], pack[1]])
    else {
        return;
    };
    with_partner(&mut rig);
    open_window(&mut rig);
    sent(&rx);
    let seen = lua(&mut rig, "PickupContainerItem(0, 1) ClickTradeButton(1)");
    assert_eq!(
        pin(&seen, &["TRADE_PLAYER_ITEM_CHANGED"], &[]),
        ["TRADE_PLAYER_ITEM_CHANGED 1"]
    );
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["item 0 <- 255/23"]);
    let seen = lua(&mut rig, "ClickTradeButton(1)");
    assert_eq!(
        pin(&seen, &["TRADE_PLAYER_ITEM_CHANGED"], &[]),
        ["TRADE_PLAYER_ITEM_CHANGED 1"]
    );
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["clear 0"]);
}

/// The guild bank open at a banker: when the tab query, the log query and the deposit go out.
#[test]
fn the_guild_bank_verbs_send() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN, PURSE])
    else {
        return;
    };
    rig.packets(vec![npc_create(VAULT, 0x80_0000)], 2);
    {
        let world = rig.app.world_mut();
        let net = crate::net::NetCommands(world.resource::<crate::net::NetCommands>().0.clone());
        world
            .non_send_resource_mut::<crate::ui_guild_bank::GuildBankState>()
            .talk(VAULT, &net);
    }
    let tab = |name: &str| GuildBankTab {
        name: name.into(),
        icon: "INV_Misc_Bag_10".into(),
    };
    rig.packets(
        vec![SessionEvent::GuildBankList(GuildBankList {
            money: 1234,
            tab: 0,
            withdrawals_remaining: 5,
            tabs: Some(vec![tab("Mats"), tab("Ore")]),
            slots: Vec::new(),
        })],
        2,
    );
    sent(&rx);
    lua(
        &mut rig,
        "QueryGuildBankLog(1) DepositGuildBankMoney(5) QueryGuildBankTab(2) WithdrawGuildBankMoney(7)",
    );
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(
        sent(&rx),
        [
            "bank log 0",
            "bank deposit 5",
            "bank tab 1",
            "bank withdraw 7"
        ],
        "sent by the frame's drain, in call order"
    );
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// A refundable purchase at an open vendor: when `ContainerRefundItemPurchase` sends.
#[test]
fn a_purchase_refund_sends() {
    let (mut before, pack) = cloth_in_the_pack();
    let mut template = crate::items::test_template("Charz Cloth");
    template.flags = 0x1000;
    before[0] = SessionEvent::ItemTemplate {
        entry: CLOTH_ENTRY,
        info: Some(Box::new(template)),
    };
    let Some((mut rig, rx)) =
        Rig::login_tapped(before, &[OBJECT_TYPE_PLAYER, HUMAN, pack[0], pack[1]])
    else {
        return;
    };
    rig.packets(vec![npc_create(VENDOR, 0x80)], 2);
    rig.packets(
        vec![
            SessionEvent::VendorInventory {
                vendor: VENDOR,
                items: Vec::new(),
                error: Some(0),
            },
            SessionEvent::ItemRefundInfo {
                item: CLOTH,
                record: RefundRecord {
                    cost: PurchaseCost {
                        honor: 2000,
                        ..Default::default()
                    },
                    played_at_purchase: 100,
                },
            },
        ],
        2,
    );
    assert_eq!(rig.live_now().verbs["refund01"], "2000");
    sent(&rx);
    lua(&mut rig, "ContainerRefundItemPurchase(0, 1)");
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["refund 0x4000000000000601"]);
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// A summon asked of us: when `ConfirmSummon` and `CancelSummon` answer.
#[test]
fn the_summon_answers_send() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN]) else {
        return;
    };
    rig.packets(
        vec![SessionEvent::SummonRequest {
            summoner: PARTNER,
            zone: 12,
            delay_ms: 120_000,
        }],
        2,
    );
    sent(&rx);
    lua(&mut rig, "CancelSummon() ConfirmSummon()");
    assert_eq!(sent(&rx), Vec::<String>::new(), "queued by the call");
    rig.run(1);
    assert_eq!(sent(&rx), ["summon 0x777 false", "summon 0x777 true"]);
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}
