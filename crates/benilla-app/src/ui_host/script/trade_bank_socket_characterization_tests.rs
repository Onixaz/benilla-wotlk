//! Characterization of the trade verbs', the guild bank verbs', the socket accept's, the purchase
//! refund's and the summon answers' timing (#1392, batch 7): each verb's packet goes out inside its call, as the
//! reference's senders run inside theirs, read off the `login_full` tap with the events the call
//! raises.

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
use benilla_session::net::ClientCommand;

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
            ClientCommand::BusyTrade => Some("busy".into()),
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
                GuildBankSend::UpdateTab { tab, name, .. } => {
                    Some(format!("bank tab info {tab} {name}"))
                }
                GuildBankSend::SetText { tab, text } => Some(format!("bank text {tab} {text}")),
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
        .resource::<benilla_session::net::GuidIndex>()
        .0
        .get(&PARTNER)
        .copied();
    let mut selection = world.resource_mut::<crate::target::Selection>();
    selection.target = entity;
    selection.guid = Some(PARTNER);
}

/// The trade window open with the partner, as the request's packet, the ladder's accept and the server's open leave it.
fn open_window(rig: &mut Rig) {
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::trade::TradeSession>()
        .begin(PARTNER);
    rig.packets(
        vec![SessionEvent::TradeStatus {
            status: TradeStatus::OpenWindow { trade_id: 1 },
        }],
        2,
    );
}

/// The guild bank open at a banker beside us, two tabs bought.
fn open_vault(rig: &mut Rig) {
    rig.packets(vec![npc_create(VAULT, 0x80_0000)], 2);
    {
        let world = rig.app.world_mut();
        let net = benilla_session::net::NetCommands(
            world
                .resource::<benilla_session::net::NetCommands>()
                .0
                .clone(),
        );
        world
            .non_send_resource_mut::<crate::windows::guild_bank::GuildBankState>()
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

/// `InitiateTrade("target")` at a named player: `CMSG_INITIATE_TRADE` goes out inside the call
/// (`0x5226e5` -> `0x703d78`) and its line shows there (`0x703dc5`); a second ask with that one
/// pending shows `ERR_ALREADY_TRADING` and sends nothing (`0x703cf3`, `0x703d08`).
#[test]
fn initiate_trade_sends_its_request_and_says_so() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN]) else {
        return;
    };
    with_partner(&mut rig);
    sent(&rx);
    rig.take();
    let seen = lua(&mut rig, r#"InitiateTrade("target")"#);
    assert_eq!(sent(&rx), ["initiate 0x777"], "sent inside the call");
    let lines: Vec<String> = pin(&seen, &["CHAT_MSG_SYSTEM"], &[])
        .into_iter()
        .filter(|l| l.contains("Grubbis"))
        .collect();
    assert_eq!(lines.len(), 1, "the request's line, in the call: {lines:?}");
    rig.run(1);
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "nothing waits for the frame"
    );
    assert_eq!(
        pin(&rig.take(), &["CHAT_MSG_SYSTEM"], &[]),
        Vec::<String>::new()
    );
    // A second request with the first pending: the already-trading line, and no packet.
    let seen = lua(&mut rig, r#"InitiateTrade("target")"#);
    assert_eq!(sent(&rx), Vec::<String>::new());
    assert_eq!(pin(&seen, &["UI_ERROR_MESSAGE"], &[]).len(), 1, "{seen:?}");
    // Ourselves: the self line, and no packet (`0x52269e`, `0x5226ab`).
    let seen = lua(&mut rig, r#"InitiateTrade("player")"#);
    assert_eq!(sent(&rx), Vec::<String>::new());
    assert_eq!(pin(&seen, &["UI_ERROR_MESSAGE"], &[]).len(), 1, "{seen:?}");
}

/// The accept verbs with a window open: `TRADE_ACCEPT_UPDATE` in the call, then each send inside
/// it (`0x58671a` -> `0x703f95`, `0x58676b` -> `0x704007`).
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
    assert_eq!(sent(&rx), ["accept 1", "unaccept"], "sent inside the call");
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// Coins, an accept, the popup's No and Yes in one call: each packet goes out inside its own verb, so in call order (`0x704463`, `0x703f95`, `0x704077`, `0x703e37`).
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
    assert_eq!(
        sent(&rx),
        ["gold 5", "accept 1", "cancel", "begin"],
        "each verb's packet inside its call, in call order"
    );
    rig.run(1);
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "nothing waits for the frame"
    );
}

/// `CloseTrade()` with a window open: `TRADE_CLOSED` (`0x5879bc`), then the cancel inside the call (`0x5879c4` -> `0x704077`).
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
    let cancels = sent(&rx);
    assert!(
        !cancels.is_empty() && cancels.iter().all(|c| c == "cancel"),
        "the cancel inside the call: {cancels:?}"
    );
    assert!(
        !rig.app
            .world()
            .resource::<crate::windows::trade::TradeSession>()
            .is_open(),
        "the session closes with it"
    );
    rig.run(1);
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "nothing waits for the frame"
    );
}

/// A held item placed on our first trade slot, then picked back up: `TRADE_PLAYER_ITEM_CHANGED` in
/// the call, with the placement (`0x70416d`) and the clear (`0x7041ea`) sent inside it.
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
    assert_eq!(sent(&rx), ["item 0 <- 255/23"], "sent inside the call");
    let seen = lua(&mut rig, "ClickTradeButton(1)");
    assert_eq!(
        pin(&seen, &["TRADE_PLAYER_ITEM_CHANGED"], &[]),
        ["TRADE_PLAYER_ITEM_CHANGED 1"]
    );
    assert_eq!(sent(&rx), ["clear 0"], "sent inside the call");
    rig.run(1);
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "nothing waits for the frame"
    );
}

/// The guild bank open at a banker: the log query, the deposit, the tab query and the withdrawal go out inside their calls (`0x5a5910`, `0x5a5b66`, `0x5a5886`, `0x5a5c06`).
#[test]
fn the_guild_bank_verbs_send() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN, PURSE])
    else {
        return;
    };
    open_vault(&mut rig);
    sent(&rx);
    lua(
        &mut rig,
        "QueryGuildBankLog(1) DepositGuildBankMoney(5) QueryGuildBankTab(2) WithdrawGuildBankMoney(7)",
    );
    assert_eq!(
        sent(&rx),
        [
            "bank log 0",
            "bank deposit 5",
            "bank tab 1",
            "bank withdraw 7"
        ],
        "sent inside the calls, in call order"
    );
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// The guild bank's tab verbs: the tab's name and icon, its text and the next tab's purchase go out inside their calls (`0x5a5ac6`, `0x5a5ca5`, `0x5a5082`).
#[test]
fn the_guild_bank_tab_verbs_send() {
    const RICH: (u16, u32) = (FIELD_PLAYER_FIELD_COINAGE, 900_000_000);
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN, RICH])
    else {
        return;
    };
    open_vault(&mut rig);
    sent(&rx);
    lua(
        &mut rig,
        r#"SetGuildBankTabInfo(1, "Gems", 1) SetGuildBankText(2, "Ask first") BuyGuildBankTab()"#,
    );
    assert_eq!(
        sent(&rx),
        [
            "bank tab info 0 Gems",
            "bank text 1 Ask first",
            "bank buy 2"
        ],
        "sent inside the calls, in call order"
    );
    rig.run(1);
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "nothing waits for the frame"
    );
}

/// Coins taken off the purse and added to our offer, then some taken back: each `CMSG_SET_TRADE_GOLD` goes out inside its call with the new offer (`0x7042d8`, `0x704382`).
#[test]
fn the_cursor_coins_send_the_offer() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN, PURSE])
    else {
        return;
    };
    with_partner(&mut rig);
    open_window(&mut rig);
    sent(&rx);
    lua(&mut rig, "PickupPlayerMoney(5) AddTradeMoney()");
    assert_eq!(sent(&rx), ["gold 5"], "the add, inside the call");
    lua(&mut rig, "PickupTradeMoney(3)");
    assert_eq!(sent(&rx), ["gold 2"], "the pickup, inside the call");
    assert_eq!(rig.live_now().verbs["pgold"], "2");
    rig.run(1);
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "nothing waits for the frame"
    );
}

/// A gem placed in a socketed item of ours: `AcceptSockets` sends `CMSG_SOCKET_GEMS` inside its call (`0x5c50ab`).
#[test]
fn accept_sockets_sends_its_gems() {
    const GEM: u64 = 0x4000_0000_0000_0602;
    const GEM_ENTRY: u32 = 40_102;
    let (mut before, pack) = cloth_in_the_pack();
    let mut armor = crate::items::test_template("Charz Chestguard");
    armor.socket_colors = [2, 0, 0];
    before[0] = SessionEvent::ItemTemplate {
        entry: CLOTH_ENTRY,
        info: Some(Box::new(armor)),
    };
    let mut gem = crate::items::test_template("Charz Gem");
    gem.gem_properties = 1;
    before.push(SessionEvent::ItemTemplate {
        entry: GEM_ENTRY,
        info: Some(Box::new(gem)),
    });
    before.push(SessionEvent::ItemCreate {
        guid: GEM,
        container: false,
        fields: ObjectFields::from_pairs(&[
            (FIELD_OBJECT_ENTRY, GEM_ENTRY),
            (FIELD_ITEM_OWNER, ME as u32),
            (FIELD_ITEM_OWNER + 1, (ME >> 32) as u32),
            (FIELD_ITEM_CONTAINED, ME as u32),
            (FIELD_ITEM_CONTAINED + 1, (ME >> 32) as u32),
            (FIELD_ITEM_STACK_COUNT, 1),
        ])
        .into_created(ObjectType::Item),
    });
    let Some((mut rig, rx)) = Rig::login_tapped(
        before,
        &[
            OBJECT_TYPE_PLAYER,
            HUMAN,
            pack[0],
            pack[1],
            (FIELD_PLAYER_PACK_SLOT_1 + 2, GEM as u32),
            (FIELD_PLAYER_PACK_SLOT_1 + 3, (GEM >> 32) as u32),
        ],
    ) else {
        return;
    };
    sent(&rx);
    lua(
        &mut rig,
        "SocketContainerItem(0, 1) PickupContainerItem(0, 2) ClickSocketButton(1)",
    );
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "a placed gem sends nothing"
    );
    lua(&mut rig, "AcceptSockets()");
    assert_eq!(
        sent(&rx),
        ["socket 0x4000000000000601 [4000000000000602, 0, 0]"],
        "sent inside the call"
    );
    rig.run(1);
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "nothing waits for the frame"
    );
}

/// `CloseTrade()` and `InitiateTrade` in one chunk: the close only sends (`0x5879c4`), so the pending guid stands and the initiate shows `ERR_ALREADY_TRADING` with no packet (`0x703cf3`, `0x703d08`), until the server's cancel runs the status tail (`0x70462e`).
#[test]
fn an_initiate_after_a_close_waits_for_the_status_tail() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN]) else {
        return;
    };
    with_partner(&mut rig);
    open_window(&mut rig);
    sent(&rx);
    rig.take();
    let seen = lua(&mut rig, r#"CloseTrade() InitiateTrade("target")"#);
    let packets = sent(&rx);
    assert!(
        !packets.is_empty() && packets.iter().all(|c| c == "cancel"),
        "the close's cancel and no initiate: {packets:?}"
    );
    assert_eq!(pin(&seen, &["UI_ERROR_MESSAGE"], &[]).len(), 1, "{seen:?}");
    rig.packets(
        vec![SessionEvent::TradeStatus {
            status: TradeStatus::Canceled,
        }],
        2,
    );
    sent(&rx);
    lua(&mut rig, r#"InitiateTrade("target")"#);
    assert_eq!(sent(&rx), ["initiate 0x777"], "the tail cleared the guid");
}

/// A player's request arriving over our own pending initiate is answered busy in its handler (`0x7044ef`, `0x7044f7`), and our initiate stands.
#[test]
fn a_request_over_our_initiate_is_answered_busy() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER, HUMAN]) else {
        return;
    };
    with_partner(&mut rig);
    lua(&mut rig, r#"InitiateTrade("target")"#);
    sent(&rx);
    rig.packets(
        vec![SessionEvent::TradeStatus {
            status: TradeStatus::BeginTrade { partner: 0x888 },
        }],
        2,
    );
    assert_eq!(sent(&rx), ["busy"]);
    rig.packets(
        vec![SessionEvent::TradeStatus {
            status: TradeStatus::OpenWindow { trade_id: 1 },
        }],
        2,
    );
    assert_eq!(
        rig.live_now().verbs["npcname"],
        "Grubbis",
        "our own trade opens"
    );
}

/// A refundable purchase at an open vendor: `ContainerRefundItemPurchase` sends inside its call (`0x5d92b3`).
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
    assert_eq!(
        sent(&rx),
        ["refund 0x4000000000000601"],
        "sent inside the call"
    );
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}

/// A summon asked of us: `CancelSummon` and `ConfirmSummon` answer inside their calls (`0x51b17a`, `0x51b0f1`).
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
    assert_eq!(
        sent(&rx),
        ["summon 0x777 false", "summon 0x777 true"],
        "sent inside the calls"
    );
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new());
}
